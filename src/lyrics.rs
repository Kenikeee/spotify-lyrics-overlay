//! Receives track + playback messages from the Spicetify extension over a tiny
//! localhost HTTP endpoint, and fills in synced lyrics from LRCLIB when Spotify has none.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::time::Duration;

use serde_json::Value;

use crate::Msg;

pub const PORT: u16 = 47821;

#[derive(Clone, Debug, Default)]
pub struct Line {
    pub t: u32,
    pub text: String,
}

#[derive(Clone, Debug, Default)]
pub struct Track {
    pub uri: String,
    pub title: String,
    pub artist: String,
    pub lines: Vec<Line>,
    /// Lookup finished and found no synced lyrics.
    pub missing: bool,
}

/// True when systemd started us through spotify-lyrics-overlay.socket and
/// passed the listening socket (fd 3, socket activation protocol).
pub fn socket_activated() -> bool {
    let var = |k: &str| std::env::var(k).ok().and_then(|v| v.parse::<u32>().ok());
    var("LISTEN_PID") == Some(std::process::id()) && var("LISTEN_FDS").is_some_and(|n| n >= 1)
}

pub fn serve(tx: impl Fn(Msg) + Clone + Send + 'static) {
    let bound = if socket_activated() {
        use std::os::fd::FromRawFd;
        // SAFETY: systemd hands us fd 3 as a listening TCP socket.
        Ok(unsafe { TcpListener::from_raw_fd(3) })
    } else {
        TcpListener::bind(("127.0.0.1", PORT))
    };
    let listener = match bound {
        Ok(l) => l,
        Err(e) => {
            eprintln!("cannot listen on 127.0.0.1:{PORT}: {e} (already running?)");
            std::process::exit(1);
        }
    };
    let mut known_uri = String::new();
    for stream in listener.incoming().flatten() {
        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
        let reply = match read_body(&stream) {
            Some(body) => handle(&body, &mut known_uri, &tx),
            None => "ok",
        };
        respond(stream, reply);
    }
}

fn read_body(stream: &TcpStream) -> Option<String> {
    let mut r = BufReader::new(stream);
    let mut first = String::new();
    r.read_line(&mut first).ok()?;
    let mut len = 0usize;
    loop {
        let mut h = String::new();
        r.read_line(&mut h).ok()?;
        let h = h.trim_end();
        if h.is_empty() {
            break;
        }
        if let Some((k, v)) = h.split_once(':') {
            if k.eq_ignore_ascii_case("content-length") {
                len = v.trim().parse().unwrap_or(0);
            }
        }
    }
    if !first.starts_with("POST") || len == 0 || len > 4 << 20 {
        return None; // OPTIONS preflight or junk: just answer with CORS headers
    }
    let mut body = vec![0; len];
    r.read_exact(&mut body).ok()?;
    String::from_utf8(body).ok()
}

fn respond(mut s: TcpStream, body: &str) {
    let _ = write!(
        s,
        "HTTP/1.1 200 OK\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Allow-Headers: *\r\n\
         Access-Control-Allow-Private-Network: true\r\nContent-Type: text/plain\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
}

fn handle(body: &str, known_uri: &mut String, tx: &(impl Fn(Msg) + Clone + Send + 'static)) -> &'static str {
    let Ok(v) = serde_json::from_str::<Value>(body) else { return "ok" };
    let s = |k: &str| v[k].as_str().unwrap_or_default().to_owned();
    match v["type"].as_str() {
        Some("state") => {
            let uri = s("uri");
            let enabled = v["enabled"].as_bool().unwrap_or(true);
            tx(Msg::State { uri: uri.clone(), playing: v["playing"].as_bool().unwrap_or(false), pos: v["pos"].as_f64().unwrap_or(0.0) as u32, enabled });
            // Don't ask for the song when switched off: sending it would start us again.
            if enabled && uri != *known_uri { "track?" } else { "ok" }
        }
        Some("track") => {
            *known_uri = s("uri");
            let mut track = Track { uri: s("uri"), title: s("title"), artist: s("artist"), lines: vec![], missing: false };
            match v["lines"].as_array() {
                Some(lines) => {
                    track.lines = lines
                        .iter()
                        .map(|l| Line { t: l["t"].as_f64().unwrap_or(0.0) as u32, text: l["text"].as_str().unwrap_or("").trim().to_owned() })
                        .collect();
                    tx(Msg::Track(track));
                }
                None => {
                    // Show the title right away, look up lyrics in the background.
                    tx(Msg::Track(track.clone()));
                    let (album, dur) = (s("album"), v["duration"].as_f64().unwrap_or(0.0));
                    let tx = tx.clone();
                    std::thread::spawn(move || {
                        match lrclib(&track.title, &track.artist, &album, dur / 1000.0) {
                            Some(lines) => tx(Msg::Track(Track { lines, ..track })),
                            None => {
                                eprintln!("no synced lyrics for {} - {}", track.artist, track.title);
                                tx(Msg::Track(Track { missing: true, ..track }));
                            }
                        }
                    });
                }
            }
            "ok"
        }
        _ => "ok",
    }
}

fn lrclib(title: &str, artist: &str, album: &str, secs: f64) -> Option<Vec<Line>> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(10)))
        .http_status_as_error(false)
        .user_agent("spotify-lyrics-overlay/0.1")
        .build()
        .into();
    let get = |path: &str, q: &[(&str, String)]| -> Option<Value> {
        let mut req = agent.get(format!("https://lrclib.net/api/{path}"));
        for (k, v) in q {
            req = req.query(*k, v);
        }
        let mut r = req.call().ok()?;
        if r.status() != 200 {
            return None;
        }
        serde_json::from_str(&r.body_mut().read_to_string().ok()?).ok()
    };
    let exact = get(
        "get",
        &[
            ("track_name", title.into()),
            ("artist_name", artist.into()),
            ("album_name", album.into()),
            ("duration", format!("{}", secs.round() as u64)),
        ],
    );
    let synced = exact
        .as_ref()
        .and_then(|v| v["syncedLyrics"].as_str().map(str::to_owned))
        .or_else(|| {
            let hits = get("search", &[("track_name", title.into()), ("artist_name", artist.into())])?;
            hits.as_array()?.iter().find_map(|h| h["syncedLyrics"].as_str().map(str::to_owned))
        })
        .or_else(|| {
            // "Song - Remastered 2011" / "Song (feat. X)": search the bare title, but only
            // accept a recording of the same length, so remixes don't get mistimed lyrics.
            let bare = clean_title(title);
            if bare == title {
                return None;
            }
            let hits = get("search", &[("track_name", bare), ("artist_name", artist.into())])?;
            hits.as_array()?.iter().find_map(|h| {
                let d = h["duration"].as_f64()?;
                if (d - secs).abs() > 4.0 { return None; }
                h["syncedLyrics"].as_str().map(str::to_owned)
            })
        })?;
    let lines = parse_lrc(&synced);
    (!lines.is_empty()).then_some(lines)
}

fn clean_title(t: &str) -> String {
    let cut = [" - ", " (", " ["].iter().filter_map(|sep| t.find(sep)).min().unwrap_or(t.len());
    t[..cut].trim().to_owned()
}

/// "[01:23.45] text" (several stamps per line allowed) -> sorted lines.
fn parse_lrc(s: &str) -> Vec<Line> {
    let mut out = vec![];
    for raw in s.lines() {
        let mut rest = raw.trim();
        let mut stamps = vec![];
        while let Some(r) = rest.strip_prefix('[') {
            let Some((stamp, after)) = r.split_once(']') else { break };
            let Some((m, sec)) = stamp.split_once(':') else { break };
            let (Ok(m), Ok(sec)) = (m.parse::<u32>(), sec.parse::<f64>()) else { break };
            stamps.push(m * 60_000 + (sec * 1000.0) as u32);
            rest = after;
        }
        for t in stamps {
            out.push(Line { t, text: rest.trim().to_owned() });
        }
    }
    out.sort_by_key(|l| l.t);
    out
}
