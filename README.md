# Lumen

Fast, keyboard-first, non-destructive photo and video viewer for Linux (targeting **Ubuntu 26.04 LTS**, Wayland primary / X11 fallback).

Built in Rust with **Rune** (`anomalyco/rune`, `wgpu`/Vulkan), SQLite (WAL mode), `libheif`, `ffmpeg` (VA-API), `libplacebo`, `lcms2`, `tzf-rs`, and an embedded GeoNames `cities5000` reverse-geocoding index.

## Core Principles

- **Native & Snappy:** Compiled Rust binary, GPU rendering, directional frame prefetch (`-2 / +5` forward, `-5 / +2` backward), and instant folder reopen via persistent caching.
- **Laptop-Friendly:** Event-driven rendering (0 idle frames/sec), VA-API hardware video decoding, and low-priority background workers (`min(2, cores/4)`, Linux `SCHED_IDLE` / `nice +15`).
- **Strictly Non-Destructive:** Original media files are never modified, moved, or deleted. Ratings, rejects, favorites, and rotations live in SQLite and export on demand (`.txt`, `.csv`, `.xmp`).
- **Travel-First Metadata:** Local capture time paired with home time, Xiaomi 15 HEIC shifted-offset TIFF magic-byte EXIF fallback, filename/`mtime` timestamp fallbacks, and offline `City, CC` reverse geocoding.

## Architecture

The workspace is split cleanly into two crates so UI API churn in pre-1.0 Rune never destabilizes the core engine:

- **`crates/viewer-core`** (pure Rust, zero UI dependencies):
  - `ingest`: Recursive scanner and content-addressed `MediaKey` (`file_size + BLAKE3(first 64 KiB || last 64 KiB)`).
  - `metadata`: Xiaomi-resilient HEIF EXIF parser, QuickTime/ISO-BMFF video prober (HDR10/HLG/Dolby Vision), filename timestamp parser, `tzf-rs` DST-aware timezone resolver, and bundled `cities5000` KD-tree geocoder.
  - `decode`: `libheif-rs` (HEIC/AVIF), `zune-jpeg`, `webp`, `image` (PNG/TIFF), `lcms2` Display P3 → sRGB transform, EXIF orientation, and two-stage `fast_image_resize` Catmull-Rom WebP thumbnailing.
  - `video`: `ffmpeg-next` (VA-API first with structured WARN software fallback), `libplacebo` Vulkan HDR-to-SDR tone-mapping shim (`placebo_shim.c`) with perceptual CPU PQ/HLG fallback, and `cpal` audio sink.
  - `cache`: Disk LRU thumbnail cache (`$XDG_CACHE_HOME/lumen/thumbs/`) and directional RAM LRU decoded-frame cache with explicit eviction.
  - `store`: SQLite WAL database (`$XDG_DATA_HOME/lumen/library.sqlite`), 100-entry undo/redo ring buffer, atomic JSON settings/window-state persistence, and Smart Export engine.
  - `logging`: Rolling JSONL structured logs (`$XDG_STATE_HOME/lumen/logs/lumen.jsonl`, 10 MB / daily, 5 retained) with required `event_code`, `file_path`, and `reason` fields.
- **`crates/viewer-ui`** (`lumen` binary, pinned to `anomalyco/rune` rev `ed8d5b0e8735fcee7791ce223667159d1264e7cc`):
  - Gallery View (pure continuous `Grid` or sectioned `Day`/`Week`/`Month`/`Year` grouping, quick filters, date range filter, selection & Compare Selection Mode, right-edge date scrubber).
  - Pillarbox Viewer (full-height photo with zero bottom navigation bar, filmstrip, inspector, smart auto-collapse for aspect > `1.65` or video, temporary `i` overlay, direct wheel zoom/drag-pan, hold-`z` 1:1 loupe, video scrub bar).
  - True Fullscreen (`f`) & Side-by-Side Compare Mode (`c`, 2-up / 2×2 for stills with synced zoom/pan/loupe).
  - Modals: Settings (`Ctrl+,`), Keyboard Shortcuts (`?`), Smart Export (`e`), Date Filter (`Alt+d`).

## Ubuntu 26.04 LTS / 24.04 LTS Setup

```bash
./scripts/install-deps-ubuntu.sh
```

To rebuild the embedded GeoNames `cities5000` index (already committed at `crates/viewer-core/assets/cities5000.bin.gz`):

```bash
./scripts/build_geonames.py
```

## Build & Run

```bash
cargo build --release
./target/release/lumen /path/to/your/photos
```

To build a native **Ubuntu 26.04 LTS** `.deb` package (using an official `ubuntu:26.04` Docker container so shared library SONAMEs match 26.04):

```bash
./scripts/build-deb-ubuntu2604.sh
sudo apt install ./dist/lumen_0.1.0-1_ubuntu26.04_amd64.deb
```

Optional CLI flags:
- `--log-level debug|info|warn|error` (also respects `RUST_LOG`).

## Key Shortcuts

| Key | Action |
|---|---|
| `Enter` / Click | Open in Pillarbox Viewer (or confirm Compare selection) |
| `h j k l` / Arrows | Navigate grid / step prev & next |
| `g` / `Home`, `G` / `End` | Jump to start / end of timeline |
| `f` | Toggle True Fullscreen (returns to entry view) |
| `Esc` | Dismiss modal → clear selection/compare → step back |
| `q` | Step back (no-op in Gallery View) |
| `Ctrl+Q` | Quit |
| `i` | Toggle Filmstrip & Inspector (temporary overlay on wide/video/Compare) |
| `Tab` / `Shift+Tab` | Cycle UI focus regions / Compare panes |
| `c` | Gallery: Compare Select Mode · Viewer: Compare current + next still |
| `1`–`5` / `0` | Set / clear star rating |
| `x` / `Shift+F` | Toggle Reject / Favorite (auto-advances in viewer under `Hide Rejected`) |
| `r` / `Shift+R` | Non-destructive rotate 90° CW / CCW (DB-only) |
| Hold `z` | 1:1 Focus Loupe at cursor (ignores repeats & `Ctrl+Z`) |
| Scroll wheel / Double-click | Zoom directly over canvas / reset to fit |
| `Space` / `m` / `Shift+←/→` | Video play/pause / mute / seek ±5 s (Gallery `Space`: toggle select) |
| `Ctrl+Z` / `Ctrl+Y` | Undo / Redo culling mutation |
| `Alt+0`, `Alt+1`–`5`, `Alt+x`, `Alt+f`, `Alt+d`, `Alt+g` | Clear filters, min rating, cycle reject filter, favorites, date range, toggle pure Grid / timeline grouping |
| `e` / `Ctrl+,` / `?` | Smart Export / Settings / Shortcuts overlay |

## Testing & Headless Verification

```bash
# Run core & Rune Runtime UI tests
cargo test --workspace

# Render headless PNG snapshots & inspect element trees (no display server needed)
for scene in gallery gallery-grid pillarbox pillarbox-wide pillarbox-video compare-2up compare-2x2 fullscreen settings shortcuts export empty-filter; do
  cargo run -p viewer-ui -- --scene "$scene" --size 1440x900 --scale 1 --settle \
    --snap "test_output/${scene}.png" --tree "test_output/${scene}.json"
done
```

## XDG Paths

- Database: `$XDG_DATA_HOME/lumen/library.sqlite`
- Thumbnails: `$XDG_CACHE_HOME/lumen/thumbs/<prefix>/<media_key>.webp`
- Rolling JSONL logs: `$XDG_STATE_HOME/lumen/logs/lumen.jsonl`
- Window state: `$XDG_STATE_HOME/lumen/window_state.json`
- Settings: `$XDG_CONFIG_HOME/lumen/settings.json`
