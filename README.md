# Lumen

A fast, keyboard-first, non-destructive photo and video viewer for Linux (Ubuntu 26.04 LTS, Wayland and X11).

Lumen opens large camera folders quickly, never modifies or deletes your originals, and lets you cull, rate, compare, rotate, and export selections without waiting on a slow library import.

![Lumen viewer showing a photo with filmstrip and inspector](docs/screenshots/pillarbox.png)

## Standout Features

- **Never touches your originals** — Ratings, favorites, rejects, rotations, and refocus marks live in a local SQLite database. Export selections as `.txt`, `.csv`, or `.xmp` sidecars whenever you're ready.
- **Built for travel folders** — Shows local capture time alongside your home timezone, reverse-geocodes GPS coordinates offline (`City, Country`), and groups your gallery by day, week, month, year, or a pure continuous grid.
- **Fast culling & comparison** — Navigate with arrow keys or `h j k l`, rate `1–5`, flag favorites (`Shift+F`), reject (`X`), mark out-of-focus shots for later refocusing (`U`), hold `Z` for a 1:1 focus loupe, and compare 2 to 4 photos side by side with synced zoom and pan (`C`).
- **Hardware-accelerated HDR video** — Plays 4K 10-bit HEVC / HLG / Dolby Vision clips directly via GStreamer + VA-API DMA-BUF zero-copy on Linux, with accurate HDR-to-SDR tone-mapping and clean scrubbing.
- **Stays quiet on laptops** — Event-driven rendering (no idle redraw loop), low-priority background thumbnailing, and instant folder reopen from persistent cache.
- **Smart Export** — Filter by keepers, favorites, rejects, rating, rotated shots, refocus marks, or date range, then export paths (`.txt`), a spreadsheet (`.csv`), or Lightroom-compatible `.xmp` sidecars.
- **Experimental Labs tools** — Optional toggles in Settings → Labs (including subdividing days by location and a debounced RGB overlay histogram at the bottom of the inspector).

## Modes & Screenshots

### Timeline Gallery & Pure Grid
Group by day/week/month/year with location pills and a right-edge date scrubber, or switch to a continuous aspect-ratio grid.

![Gallery timeline view grouped by day](docs/screenshots/gallery.png)

![Continuous aspect-ratio grid view](docs/screenshots/gallery-grid.png)

### Photo Viewer & Non-Destructive Rotation
Full-height image with filmstrip and inspector. Rotating turns smoothly and splits into a compact degree + reset pill so you can always revert in one click.

![Viewer showing rotated photo with split 180 degree and reset button](docs/screenshots/pillarbox-rotated.png)

### Video Playback
Auto-collapsing chrome with play/pause, scrubbing, and mute controls.

![Video viewer with playback controls and scrub bar](docs/screenshots/pillarbox-video.png)

### Side-by-Side Compare (2-up & 2×2)
Compare 2 to 4 still images with parallel full-resolution decoding and synced zoom, pan, and loupe.

![2-up side-by-side compare mode](docs/screenshots/compare-2up.png)

![2x2 grid compare mode](docs/screenshots/compare-2x2.png)

### Export, Settings & Shortcuts

![Smart Export dialog](docs/screenshots/export.png)

![Settings dialog](docs/screenshots/settings.png)

![Keyboard shortcuts overlay](docs/screenshots/shortcuts.png)

## Install & Run

### Option 1: Install the Ubuntu 26.04 `.deb`
Download the latest `.deb` from GitHub Releases or Actions (or build it yourself below), then install:

```bash
sudo apt install ./lumen_<version>-1_amd64.deb
lumen /path/to/your/photos
```

### Option 2: Build from source
Install system dependencies on Ubuntu 26.04 / 24.04 LTS:

```bash
./scripts/install-deps-ubuntu.sh
```

Build and run:

```bash
cargo build --release -p viewer-ui
./target/release/lumen /path/to/your/photos
```

To build a `.deb` package:

```bash
./scripts/build-deb-ubuntu2604.sh   # outputs dist/lumen_<version>-1_amd64.deb
```

## Keyboard Shortcuts

| Key | Action |
| --- | --- |
| `Enter` / Click | Open photo or video (or confirm Compare selection) |
| `h j k l` / Arrows | Move through gallery / step previous & next |
| `g` / `Home`, `G` / `End` | Jump to start / end |
| `f` | Toggle fullscreen |
| `i` | Toggle filmstrip & inspector |
| `c` | Compare mode (select 2–4 in gallery, or current + next in viewer) |
| `1`–`5` / `0` | Set / clear star rating |
| `Shift+F` | Toggle Favorite |
| `x` | Toggle Reject |
| `u` | Mark out of focus (Refocus) |
| `r` / `Shift+R` | Rotate 90° CW / CCW (non-destructive) |
| Hold `z` | 1:1 focus loupe at cursor |
| Scroll wheel / Double-click | Zoom / reset to fit |
| `Space` / `m` / `Shift+←/→` | Video play/pause / mute / seek ±5 s (`Space` selects in gallery) |
| `Ctrl+Z` / `Ctrl+Y` | Undo / redo culling change |
| `e` | Smart Export |
| `Ctrl+,` | Settings |
| `?` | Searchable shortcuts overlay |
| `Esc` / `q` | Dismiss modal / step back (`Ctrl+Q` quits) |

All main shortcuts can be rebound in **Settings**.

## Where Data Lives

Lumen stores nothing inside your photo folders (unless you explicitly ask Smart Export to write `.xmp` sidecars alongside originals):

- Database: `~/.local/share/lumen/library.sqlite`
- Thumbnail cache: `~/.cache/lumen/thumbs/`
- Settings: `~/.config/lumen/settings.json`
- Window state & logs: `~/.local/state/lumen/`

## Development & Roadmap

- Contributor playbook, build profiles, and UI snapshot commands: [`AGENTS.md`](AGENTS.md)
- Planned focus/exposure overlays (Blinkies & Focus Peaking): [`docs/plan-blinkies-focus-peaking.md`](docs/plan-blinkies-focus-peaking.md)

## License

MIT
