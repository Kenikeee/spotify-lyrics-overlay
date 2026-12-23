// NAME: Lyrics Overlay bridge
// DESCRIPTION: Sends the current track's lyrics and playback position to spotify-lyrics-overlay (127.0.0.1:47821).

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

    async function post(msg) {
        try {
            const r = await fetch(URL, { method: "POST", headers: { "Content-Type": "text/plain" }, body: JSON.stringify(msg) });
            if ((await r.text()) === "track?" && track) post(track);
        } catch (_) { /* overlay not running */ }
    }

    function sendState() {
        const pos = P.getProgress();
        const playing = P.isPlaying();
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
        if (!item) return;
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
        if (P.data?.item?.uri !== uri) return; // song changed meanwhile
        track = { ...base, lines };
        post(track);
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
        sendState();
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
    // Re-sync on seeks (position jumps) and every few seconds against drift.
    P.addEventListener("onprogress", () => {
        const now = Date.now();
        const predicted = last.pos + (last.playing ? now - last.at : 0);
        if (Math.abs(P.getProgress() - predicted) > 700 || now - last.at > 4000 || P.isPlaying() !== last.playing) sendState();
    });
    onSong();
})();
