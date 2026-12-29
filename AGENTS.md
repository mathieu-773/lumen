# Lumen — Agent & Contributor Playbook

Keep commands quiet and reuse cached builds so iterations stay fast and low-token.

## Quick Commands
- **Tests (quiet):** `cargo test --workspace -q` (runs 10 `viewer-core` + 8 `viewer-ui` tests).
- **UI Visual Snapshot:** Enable the optional `tooling` feature (never shipped in release `.deb`):
  ```bash
  cargo run -q -p viewer-ui --features tooling -- --scene gallery-grid --size 1440x900 --scale 1 --settle --snap /tmp/out.png
  ```
  Available scenes: `gallery`, `gallery-grid`, `pillarbox`, `pillarbox-wide`, `pillarbox-video`, `compare-2up`, `compare-2x2`, `fullscreen`, `settings`, `shortcuts`, `export`, `empty-filter`.
  Add `--tree /tmp/tree.json` to inspect layout bounds without guessing.
- **Ubuntu 26.04 `.deb` (quiet, cached builder):**
  ```bash
  ./scripts/build-deb-ubuntu2604.sh            # profile=dist (opt-level=z, thin LTO, xz -9)
  ./scripts/build-deb-ubuntu2604.sh --no-smoke # skip clean apt install + ldd check when iterating
  ./scripts/build-deb-ubuntu2604.sh --profile release  # opt-level=s local build
  ```
  Never run raw `docker run ubuntu:26.04 bash -c 'apt-get install ...'` loops; the script caches `lumen-builder:ubuntu26.04-<hash>`, logs verbose output to `dist/build-deb.log`, and prints only an ~8-line summary.
- **Zero-token CI `.deb`:** Trigger `.github/workflows/build-deb.yml` via `workflow_dispatch` or push a `v*` tag.

## Build Profiles & Features
- **Rune (`ed8d5b0e`):** `default-features = false` in root `Cargo.toml` — only required Linux runtime features are enabled (`full-runtime`, `direct-vulkan`, `uber-shaders`, `text-full`, `embedded-sans`, `virtual-list`, `retained-paint`, `partial-damage`, `native-file-dialog`, `x11`, `cpu-boot`). Keep the exact same git URL and `rev` across all Rune dependencies.
- **SQLite:** Dynamically linked to system `libsqlite3.so.0` (no `bundled` feature).
- **Profiles:**
  - `dev`: `debug = "line-tables-only"`, only small hot media crates (`fast_image_resize`, `zune-jpeg`, `blake3`, `flate2`) at `opt-level = 2`.
  - `release`: `opt-level = "s"`, thin LTO, `panic = "abort"`, `strip = true`.
  - `dist`: `opt-level = "z"`, parallel thin LTO, `codegen-units = 16`, `panic = "abort"`, `strip = true`, with hot media crates (`viewer-core`, `fast_image_resize`, `zune-jpeg`, `blake3`) kept at `opt-level = 3`.

## Rune Gotchas (Pinned rev `ed8d5b0e`)
- `Color::srgb` / `Color::srgba_u8` are non-`const`; keep helpers in `crates/viewer-ui/src/theme.rs`.
- Use `TextStyle::new(size, weight)`.
- Wrap `virtual_grid`, `virtual_grid_sections`, and `virtual_rows` inside a parent container with `.scroll(ScrollSpec::default())`.
- On flat `virtual_grid`, use `.h_fit()` inside a `col().justify_start()` scroll wrapper so sparse rows pack tightly at the top instead of stretching.
- `viewer-core` must remain strictly zero-UI-dependency and non-destructive (never modify/move/delete user media).
