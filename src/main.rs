//! spotify-lyrics-overlay: synced Spotify lyrics in a screen corner, shown only
//! while a fullscreen app is focused (KDE Plasma, Wayland). Lyrics and playback
//! position come from the bundled Spicetify extension.

mod kwin;
mod lyrics;
mod render;

use std::time::{Duration, Instant};

use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState, Region},
    delegate_registry,
    output::{OutputHandler, OutputState},
    reexports::{
        calloop::{
            EventLoop, LoopHandle, RegistrationToken, channel,
            timer::{TimeoutAction, Timer},
        },
        calloop_wayland_source::WaylandSource,
        client::{
            Connection, QueueHandle,
            globals::registry_queue_init,
            protocol::{wl_output, wl_shm, wl_surface},
        },
    },
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    shell::{
        WaylandSurface,
        wlr_layer::{
            Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface,
            LayerSurfaceConfigure,
        },
    },
    shm::{Shm, ShmHandler, slot::SlotPool},
};
use tiny_skia::Pixmap;

use lyrics::{Line, Track};

pub enum Msg {
    Track(Track),
    State { uri: String, playing: bool, pos: u32, enabled: bool },
    Fullscreen(bool, String),
}

const NOTICE: Duration = Duration::from_secs(6);
/// When started on demand: quit after this long without a message from Spotify.
/// It sends one at least every 4 s while playing, so this means closed or paused.
const IDLE: Duration = Duration::from_secs(15);

const HELP: &str = "\
spotify-lyrics-overlay - synced Spotify lyrics, shown only over fullscreen apps

USAGE: spotify-lyrics-overlay [OPTIONS]

  --corner <tl|tr|bl|br>  screen corner (default: tr)
  --margin <px>           distance from the screen edges (default: 24)
  --always                show even when no fullscreen app is focused
  --demo                  fake song, no Spotify needed (for testing the look)
  --snapshot <file.png>   render a demo frame to a PNG and exit
  -h, --help              this text

Needs the Spicetify extension lyrics-overlay.js (see README).
";

struct Opts {
    anchor: Anchor,
    margin: i32,
    always: bool,
    demo: bool,
    snapshot: Option<String>,
}

fn die(msg: &str) -> ! {
    eprintln!("{msg}");
    std::process::exit(2)
}

fn parse_args() -> Opts {
    let mut o = Opts { anchor: Anchor::TOP | Anchor::RIGHT, margin: 24, always: false, demo: false, snapshot: None };
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--corner" => {
                o.anchor = match args.next().as_deref() {
                    Some("tl") => Anchor::TOP | Anchor::LEFT,
                    Some("tr") => Anchor::TOP | Anchor::RIGHT,
                    Some("bl") => Anchor::BOTTOM | Anchor::LEFT,
                    Some("br") => Anchor::BOTTOM | Anchor::RIGHT,
                    _ => die("--corner takes tl, tr, bl or br"),
                }
            }
            "--margin" => o.margin = args.next().and_then(|v| v.parse().ok()).unwrap_or_else(|| die("--margin takes a number")),
            "--always" => o.always = true,
            "--demo" => o.demo = true,
            "--snapshot" => o.snapshot = Some(args.next().unwrap_or_else(|| die("--snapshot takes a file"))),
            "-h" | "--help" => {
                print!("{HELP}");
                std::process::exit(0)
            }
            _ => die(&format!("unknown option {a}\n\n{HELP}")),
        }
    }
    o
}

fn demo_track() -> Track {
    let words = [
        "",
        "Neon rain is falling on the city tonight",
        "Every window hums a different song",
        "I keep the radio low and the headlights bright",
        "Driving till the morning comes along, along, along, until the very last light fades away",
        "",
        "Oh, the night is ours",
    ];
    Track {
        uri: "demo".into(),
        title: "Midnight Drive".into(),
        artist: "The Placeholders".into(),
        lines: words.iter().enumerate().map(|(i, w)| Line { t: i as u32 * 2500, text: (*w).into() }).collect(),
        missing: false,
    }
}

struct Overlay {
    surface: LayerSurface,
    output: String,
    configured: bool,
    size: (u32, u32),
    scale: i32,
}

struct App {
    registry_state: RegistryState,
    output_state: OutputState,
    compositor: CompositorState,
    layer_shell: LayerShell,
    shm: Shm,
    pool: SlotPool,
    overlay: Option<Overlay>,
    fullscreen: bool,
    fs_output: String,
    track: Option<Track>,
    state_uri: String,
    playing: bool,
    /// The on/off switch in Spotify's player bar.
    enabled: bool,
    pos: u32,
    pos_at: Instant,
    timer: Option<RegistrationToken>,
    /// Until when to show "no synced lyrics" for the current song.
    notice_until: Instant,
    handle: LoopHandle<'static, App>,
    renderer: render::Renderer,
    opts: Opts,
    qh: QueueHandle<App>,
    /// Started by systemd when Spotify sent something: quit when switched off
    /// in Spotify, or when Spotify goes quiet (closed or paused).
    on_demand: bool,
    last_msg: Instant,
    bus: Option<zbus::blocking::Connection>,
}

impl App {
    fn quit(&self, why: &str) -> ! {
        eprintln!("quitting: {why}");
        if let Some(b) = &self.bus {
            kwin::stop(b);
        }
        std::process::exit(0)
    }

    fn now_ms(&self) -> u32 {
        if self.playing { self.pos + self.pos_at.elapsed().as_millis() as u32 } else { self.pos }
    }

    /// The track to show, if its lyrics are known and it is the one playing.
    fn current(&self) -> Option<&Track> {
        let notice = Instant::now() < self.notice_until;
        self.track.as_ref().filter(|t| t.uri == self.state_uri && (!t.lines.is_empty() || (t.missing && notice)))
    }

    fn handle(&mut self, msg: Msg) {
        match msg {
            Msg::Track(t) => {
                self.last_msg = Instant::now();
                eprintln!("track: {} - {} ({} synced lines)", t.artist, t.title, t.lines.len());
                self.renderer.prepare(&track_text(&t));
                // A late LRCLIB result for an older song is ignored.
                if t.uri == self.state_uri || self.track.as_ref().is_none_or(|old| old.uri == t.uri) {
                    if t.missing {
                        self.notice_until = Instant::now() + NOTICE;
                    }
                    self.track = Some(t);
                }
            }
            Msg::State { uri, playing, pos, enabled } => {
                self.last_msg = Instant::now();
                if !enabled && self.on_demand {
                    self.quit("switched off in Spotify");
                }
                if enabled != self.enabled {
                    eprintln!("overlay switched {} in Spotify", if enabled { "on" } else { "off" });
                }
                self.enabled = enabled;
                self.state_uri = uri;
                self.playing = playing;
                self.pos = pos;
                self.pos_at = Instant::now();
            }
            Msg::Fullscreen(fs, out) => {
                eprintln!("fullscreen app focused: {}", if fs { format!("yes ({out})") } else { "no".into() });
                if fs && !self.fullscreen {
                    self.notice_until = Instant::now() + NOTICE; // remind once per switch into a game
                }
                self.fullscreen = fs;
                self.fs_output = out;
            }
        }
        self.update();
    }

    fn rows(&self) -> Option<Vec<render::Row>> {
        let t = self.current()?;
        let now = self.now_ms();
        let i = t.lines.partition_point(|l| l.t <= now); // lines[..i] have started
        let line = |k: usize| t.lines.get(k).map(|l| l.text.as_str());
        let header = format!("{} · {}", t.title, t.artist);
        if t.lines.is_empty() {
            return Some(self.renderer.notice(&header, "No synced lyrics for this song"));
        }
        Some(match i {
            0 => self.renderer.rows(&header, None, "", line(0)),
            _ => self.renderer.rows(&header, if i >= 2 { line(i - 2) } else { None }, line(i - 1).unwrap(), line(i)),
        })
    }

    /// Wake up exactly when the next lyric line starts.
    fn schedule(&mut self) {
        if let Some(tok) = self.timer.take() {
            self.handle.remove(tok);
        }
        if !self.playing {
            return;
        }
        let Some(t) = self.current() else { return };
        let delay = if t.lines.is_empty() {
            self.notice_until.saturating_duration_since(Instant::now()) + Duration::from_millis(5)
        } else {
            let now = self.now_ms();
            let Some(next) = t.lines.iter().find(|l| l.t > now) else { return };
            Duration::from_millis((next.t - now) as u64 + 5)
        };
        self.timer = self
            .handle
            .insert_source(Timer::from_duration(delay), |_, _, app: &mut App| {
                app.timer = None;
                app.update();
                TimeoutAction::Drop
            })
            .ok();
    }

    fn update(&mut self) {
        let visible = self.enabled && (self.fullscreen || self.opts.always) && self.playing;
        let rows = if visible { self.rows() } else { None };
        let want_output = if self.fullscreen { self.fs_output.clone() } else { String::new() };
        if rows.is_none() || self.overlay.as_ref().is_some_and(|o| o.output != want_output) {
            self.overlay = None;
        }
        self.schedule();
        let Some(rows) = rows else { return };
        let size = self.renderer.measure(&rows);
        match &mut self.overlay {
            None => {
                let (wl_out, scale) = self
                    .output_state
                    .outputs()
                    .find_map(|o| {
                        let info = self.output_state.info(&o)?;
                        (info.name.as_deref() == Some(want_output.as_str())).then_some((o, info.scale_factor))
                    })
                    .map_or((None, 1), |(o, s)| (Some(o), s));
                let wl = self.compositor.create_surface(&self.qh);
                let surface = self.layer_shell.create_layer_surface(
                    &self.qh,
                    wl,
                    Layer::Overlay,
                    Some("spotify-lyrics-overlay"),
                    wl_out.as_ref(),
                );
                surface.set_anchor(self.opts.anchor);
                let m = self.opts.margin;
                surface.set_margin(m, m, m, m);
                surface.set_exclusive_zone(-1);
                surface.set_keyboard_interactivity(KeyboardInteractivity::None);
                if let Ok(r) = Region::new(&self.compositor) {
                    surface.set_input_region(Some(r.wl_region())); // click-through
                }
                surface.set_size(size.0, size.1);
                surface.commit();
                self.overlay = Some(Overlay { surface, output: want_output, configured: false, size, scale });
            }
            Some(o) if o.size != size => {
                o.size = size;
                o.surface.set_size(size.0, size.1);
                o.surface.commit(); // drawn on the following configure
            }
            Some(_) => self.draw(),
        }
    }

    fn draw(&mut self) {
        let Some(rows) = self.rows() else { return };
        let Some(o) = &self.overlay else { return };
        if !o.configured {
            return;
        }
        let s = o.scale.max(1);
        let (w, h) = (o.size.0 as i32 * s, o.size.1 as i32 * s);
        let Some(mut pm) = Pixmap::new(w as u32, h as u32) else { return };
        self.renderer.draw(&mut pm, &rows, s as f32);
        let Ok((buffer, canvas)) = self.pool.create_buffer(w, h, w * 4, wl_shm::Format::Argb8888) else { return };
        for (d, p) in canvas.chunks_exact_mut(4).zip(pm.data().chunks_exact(4)) {
            d.copy_from_slice(&[p[2], p[1], p[0], p[3]]); // RGBA -> little-endian ARGB
        }
        let wl = o.surface.wl_surface();
        let _ = o.surface.set_buffer_scale(s as u32);
        wl.damage_buffer(0, 0, w, h);
        if buffer.attach_to(wl).is_ok() {
            o.surface.commit();
        }
    }
}

impl CompositorHandler for App {
    fn scale_factor_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, f: i32) {
        if let Some(o) = &mut self.overlay {
            if o.scale != f {
                o.scale = f;
                self.draw();
            }
        }
    }
    fn transform_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: wl_output::Transform) {}
    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: u32) {}
    fn surface_enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
    fn surface_leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
}

impl OutputHandler for App {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl LayerShellHandler for App {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &LayerSurface) {
        self.overlay = None;
    }
    fn configure(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &LayerSurface, c: LayerSurfaceConfigure, _: u32) {
        if let Some(o) = &mut self.overlay {
            o.configured = true;
            if c.new_size.0 > 0 && c.new_size.1 > 0 {
                o.size = c.new_size;
            }
        }
        self.draw();
    }
}

impl ShmHandler for App {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

delegate_registry!(App);
impl ProvidesRegistryState for App {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }
    registry_handlers![OutputState];
}
smithay_client_toolkit::delegate_dispatch2!(App);

/// Everything of a song that may be drawn, for loading the fonts it needs.
fn track_text(t: &Track) -> String {
    let mut s = format!("{} {} ", t.title, t.artist);
    for l in &t.lines {
        s.push_str(if l.text.trim().is_empty() { "♪" } else { &l.text });
        s.push(' ');
    }
    s
}

fn snapshot(path: &str) {
    let mut r = render::Renderer::new();
    let t = demo_track();
    r.prepare(&track_text(&t));
    let l = |i: usize| t.lines[i].text.as_str();
    let rows = r.rows(&format!("{} · {}", t.title, t.artist), Some(l(2)), l(3), Some(l(4)));
    let (w, h) = r.measure(&rows);
    let mut pm = Pixmap::new(w, h).unwrap();
    r.draw(&mut pm, &rows, 1.0);
    pm.save_png(path).expect("write png");
    println!("wrote {path} ({w}x{h})");
}

fn main() {
    let opts = parse_args();
    if let Some(p) = &opts.snapshot {
        return snapshot(p);
    }

    let conn = Connection::connect_to_env().unwrap_or_else(|e| die(&format!("no Wayland session: {e}")));
    let (globals, queue) = registry_queue_init(&conn).expect("wayland registry");
    let qh = queue.handle();
    let compositor = CompositorState::bind(&globals, &qh).expect("wl_compositor missing");
    let layer_shell = LayerShell::bind(&globals, &qh).unwrap_or_else(|_| die("compositor lacks wlr-layer-shell"));
    let shm = Shm::bind(&globals, &qh).expect("wl_shm missing");
    let pool = SlotPool::new(256 * 1024, &shm).expect("shm pool");

    let mut event_loop: EventLoop<'static, App> = EventLoop::try_new().expect("event loop");
    let lh = event_loop.handle();
    WaylandSource::new(conn.clone(), queue).insert(lh.clone()).expect("wayland source");

    let (tx, rx) = channel::channel::<Msg>();
    lh.insert_source(rx, |ev, _, app: &mut App| {
        if let channel::Event::Msg(m) = ev {
            app.handle(m);
        }
    })
    .expect("channel source");

    let bus = match kwin::start(tx.clone()) {
        Ok(c) => Some(c),
        Err(e) => {
            eprintln!("fullscreen detection unavailable ({e}); use --always");
            None
        }
    };
    {
        let bus = bus.clone();
        let mut sigs = signal_hook::iterator::Signals::new([signal_hook::consts::SIGINT, signal_hook::consts::SIGTERM])
            .expect("signals");
        std::thread::spawn(move || {
            if sigs.forever().next().is_some() {
                if let Some(b) = &bus {
                    kwin::stop(b);
                }
                std::process::exit(0);
            }
        });
    }

    let on_demand = lyrics::socket_activated();
    if on_demand {
        eprintln!("started on demand by systemd");
        // Check every few seconds whether Spotify has gone quiet.
        lh.insert_source(Timer::from_duration(Duration::from_secs(5)), |_, _, app: &mut App| {
            if app.last_msg.elapsed() > IDLE {
                app.quit(&format!("nothing from Spotify for {} s", IDLE.as_secs()));
            }
            TimeoutAction::ToDuration(Duration::from_secs(5))
        })
        .expect("idle timer");
    }
    if opts.demo {
        let _ = tx.send(Msg::Track(demo_track()));
        let _ = tx.send(Msg::State { uri: "demo".into(), playing: true, pos: 0, enabled: true });
    } else {
        let tx = tx.clone();
        std::thread::spawn(move || lyrics::serve(move |m| { let _ = tx.send(m); }));
    }

    let mut app = App {
        registry_state: RegistryState::new(&globals),
        output_state: OutputState::new(&globals, &qh),
        compositor,
        layer_shell,
        shm,
        pool,
        overlay: None,
        fullscreen: false,
        fs_output: String::new(),
        track: None,
        state_uri: String::new(),
        playing: false,
        enabled: true,
        pos: 0,
        pos_at: Instant::now(),
        timer: None,
        notice_until: Instant::now(),
        handle: lh,
        renderer: render::Renderer::new(),
        opts,
        qh,
        on_demand,
        last_msg: Instant::now(),
        bus,
    };
    loop {
        event_loop.dispatch(None, &mut app).expect("event loop");
    }
}
