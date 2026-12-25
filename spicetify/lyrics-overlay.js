// NAME: Lyrics Overlay bridge
// DESCRIPTION: Sends the current track's lyrics and playback position to spotify-lyrics-overlay (127.0.0.1:47821).
// The overlay is started on demand by a systemd socket on that port and quits
// when switched off or when this goes quiet, so nothing is sent while the
// switch is off or playback is paused.

(function lyricsOverlay() {
    if (!window.Spicetify?.Player?.data || !Spicetify.CosmosAsync || !Spicetify.Playbar) {
        setTimeout(lyricsOverlay, 300);
        return;
    }
    const URL = "http://127.0.0.1:47821/";
    const P = Spicetify.Player;
    let track = null;          // last track message, re-sent whenever the overlay asks
    let last = { at: 0, pos: 0, playing: false };
    const KEY = "lyrics-overlay:enabled";
    let enabled = localStorage.getItem(KEY) !== "false";
    let lastPost = 0;          // when we last talked to the overlay

    async function post(msg) {
        lastPost = Date.now();
        try {
            const r = await fetch(URL, { method: "POST", headers: { "Content-Type": "text/plain" }, body: JSON.stringify(msg) });
            if ((await r.text()) === "track?" && track && enabled) post(track);
        } catch (_) { /* overlay not running */ }
    }

    // Probably running: we talked to it less than its 15 s idle timeout ago.
    const overlayUp = () => Date.now() - lastPost < 15000;

    function sendState() {
        if (!enabled) return;
        const pos = P.getProgress();
        const playing = P.isPlaying();
        // A pause only matters to a running overlay; don't start one for it.
        if (!playing && !overlayUp()) { last = { at: Date.now(), pos, playing }; return; }
        last = { at: Date.now(), pos, playing };
        post({ type: "state", uri: P.data?.item?.uri ?? "", playing, pos, enabled });
    }

    async function spotifyLyrics(uri) {
        if (!uri.startsWith("spotify:track:")) return null;
        try {
            const id = uri.split(":")[2];
            const body = await Spicetify.CosmosAsync.get(
                `https://spclient.wg.spotify.com/color-lyrics/v2/track/${id}?format=json&vocalRemoval=false&market=from_token`);
            const l = body?.lyrics;
            if (!l || l.syncType !== "LINE_SYNCED") return null;
            return l.lines.map((x) => ({ t: Number(x.startTimeMs), text: x.words }));
        } catch (_) {
            return null; // no lyrics on Spotify for this track
        }
    }

    async function onSong() {
        const item = P.data?.item;
        if (!item || !enabled) return;
        const uri = item.uri;
        const m = item.metadata ?? {};
        const base = {
            type: "track",
            uri,
            title: m.title ?? item.name ?? "",
            artist: m.artist_name ?? item.artists?.[0]?.name ?? "",
            album: m.album_title ?? item.album?.name ?? "",
            duration: Number(m.duration ?? item.duration?.milliseconds ?? 0),
        };
        sendState();
        const lines = await spotifyLyrics(uri);
        if (P.data?.item?.uri !== uri || !enabled) return; // song changed or switched off meanwhile
        track = { ...base, lines };
        if (P.isPlaying() || overlayUp()) post(track); // else sent when playback starts
    }

    // On/off switch in the player bar, right next to Spotify's lyrics button.
    const ICON = `<svg height="16" width="16" viewBox="0 0 16 16" fill="currentColor">
        <path d="M1.5 2A1.5 1.5 0 0 0 0 3.5v9A1.5 1.5 0 0 0 1.5 14h13a1.5 1.5 0 0 0 1.5-1.5v-9A1.5 1.5 0 0 0 14.5 2h-13zm0 1.5h13v9h-13v-9z"/>
        <rect x="8" y="4.5" width="5.5" height="1.5" rx=".75"/><rect x="9.5" y="7" width="4" height="1.5" rx=".75"/>
        <rect x="8.5" y="9.5" width="5" height="1.5" rx=".75"/></svg>`;
    const label = () => (enabled ? "Lyrics overlay: on" : "Lyrics overlay: off");
    const button = new Spicetify.Playbar.Button(label(), ICON, (self) => {
        enabled = !enabled;
        localStorage.setItem(KEY, String(enabled));
        self.active = enabled;
        self.label = label();
        Spicetify.showNotification(label());
        if (enabled) {
            onSong(); // starts the overlay and sends this song
        } else if (overlayUp()) {
            // Tell a running overlay to quit; if it already quit, don't start it.
            post({ type: "state", uri: P.data?.item?.uri ?? "", playing: P.isPlaying(), pos: P.getProgress(), enabled: false });
        }
    }, false, enabled);
    function placeButton() {
        const lyrics = document.querySelector('.main-nowPlayingBar-right [data-testid="lyrics-button"]');
        if (lyrics && lyrics.nextElementSibling !== button.element) lyrics.after(button.element);
    }
    // Watch only the player bar's right side, in case Spotify re-renders it.
    (function watchBar() {
        const bar = document.querySelector(".main-nowPlayingBar-right");
        if (!bar) return setTimeout(watchBar, 500);
        new MutationObserver(placeButton).observe(bar, { childList: true, subtree: true });
        placeButton();
    })();

    P.addEventListener("songchange", onSong);
    P.addEventListener("onplaypause", sendState);
    // While playing: re-sync on seeks (position jumps) and every 4 s, which
    // also tells the overlay Spotify is still there. Quiet while paused.
    P.addEventListener("onprogress", () => {
        const now = Date.now();
        const playing = P.isPlaying();
        const predicted = last.pos + (last.playing ? now - last.at : 0);
        if (playing !== last.playing || (playing && (Math.abs(P.getProgress() - predicted) > 700 || now - last.at > 4000))) sendState();
    });
    onSong();
})();
