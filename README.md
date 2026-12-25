# spotify-lyrics-overlay

Synced Spotify lyrics in a screen corner (top right by default) for KDE Plasma (Wayland). It shows the previous line, the current line (large) and the next line. It only appears while a fullscreen app is focused and music is playing. Clicks pass through it.

## On/off switch

The extension adds a button to Spotify's player bar, right next to the lyrics button. It's highlighted while the overlay is on, and the setting is remembered between restarts.

## Runs only when needed

With the systemd units below, nothing runs until Spotify plays music with the switch on. A systemd socket holds the port; the first message from the extension starts the overlay, and systemd hands it the connection. The overlay quits by itself when you switch it off in Spotify, or after 15 s without a message, which covers Spotify being closed or paused. While the switch is off, or playback is paused, the extension sends nothing, so nothing starts it.

Extra fonts (CJK, ♪, ...) are loaded only when a song contains characters the main font lacks, so the overlay takes about 25-45 MB while running (it took ~250 MB when it loaded CJK fonts up front). Run by hand without systemd, it stays running as before.

## How it works

- **Spicetify extension** (`spicetify/lyrics-overlay.js`): runs inside Spotify. On every song change it fetches synced lyrics from Spotify's own lyrics API. It sends those lyrics, plus play, pause, seek and position updates, to `http://127.0.0.1:47821`.
- **Overlay** (Rust): receives those messages on a localhost-only port. When Spotify has no synced lyrics it looks them up on [LRCLIB](https://lrclib.net). It redraws exactly when the next line starts, using a timer rather than polling.
- **Fullscreen detection**: the same KWin script approach as discord-fs-overlay, under its own name, so both overlays run side by side.

## Install

```
cargo build --release
install -m 755 target/release/spotify-lyrics-overlay ~/.local/bin/
cp systemd/spotify-lyrics-overlay.{socket,service} ~/.config/systemd/user/
systemctl --user daemon-reload
systemctl --user enable --now spotify-lyrics-overlay.socket
cp spicetify/lyrics-overlay.js ~/.config/spicetify/Extensions/
spicetify config extensions lyrics-overlay.js
spicetify apply
```

Its log: `journalctl --user -u spotify-lyrics-overlay`.

After a Spotify update, run `spicetify backup apply` again as usual.

The extension does not appear under Marketplace → Installed: that tab only lists what Marketplace itself installed. `spicetify config extensions` shows it.

Options: `--corner tl|tr|bl|br`, `--margin <px>`, `--always`, `--demo`, `--snapshot <file.png>`.
