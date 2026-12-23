# spotify-lyrics-overlay

Synced Spotify lyrics in a screen corner (top right by default) for KDE Plasma (Wayland). It shows the previous line, the current line (large) and the next line. It only appears while a fullscreen app is focused and music is playing. Clicks pass through it.

## On/off switch

The extension adds a button to Spotify's player bar, right next to the lyrics button. It's highlighted while the overlay is on, and the setting is remembered between restarts.

## How it works

- **Spicetify extension** (`spicetify/lyrics-overlay.js`): runs inside Spotify. On every song change it fetches synced lyrics from Spotify's own lyrics API. It sends those lyrics, plus play, pause, seek and position updates, to `http://127.0.0.1:47821`.
- **Overlay** (Rust): receives those messages on a localhost-only port. When Spotify has no synced lyrics it looks them up on [LRCLIB](https://lrclib.net). It redraws exactly when the next line starts, using a timer rather than polling.
- **Fullscreen detection**: the same KWin script approach as discord-fs-overlay, under its own name, so both overlays run side by side.

## Install

```
cargo build --release
install -m 755 target/release/spotify-lyrics-overlay ~/.local/bin/
cp spicetify/lyrics-overlay.js ~/.config/spicetify/Extensions/
spicetify config extensions lyrics-overlay.js
spicetify apply
```

After a Spotify update, run `spicetify backup apply` again as usual.

The extension does not appear under Marketplace → Installed: that tab only lists what Marketplace itself installed. `spicetify config extensions` shows it.

Options: `--corner tl|tr|bl|br`, `--margin <px>`, `--always`, `--demo`, `--snapshot <file.png>`.
