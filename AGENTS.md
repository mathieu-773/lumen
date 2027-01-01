# Lumen — Agent & Contributor Playbook

Keep commands quiet and reuse cached builds so iterations stay fast and low-token.

## Quick Commands
- **Tests (quiet):** `cargo test --workspace -q`.
  - Note: `patches/rune-media-surface` is not a workspace member, so `cargo test -p rune-media-surface` from root won't run its `spv_tests`.
- **UI Visual Snapshot:** Enable the optional `tooling` feature (never shipped in release `.deb`):
  ```bash
  cargo run -q -p viewer-ui --features tooling -- --scene gallery-grid --size 1440x900 --scale 1 --settle --snap /tmp/out.png
  ```
  Available scenes: `gallery`, `gallery-grid`, `pillarbox`, `pillarbox-rotated`, `pillarbox-wide`, `pillarbox-video`, `compare-2up`, `compare-2x2`, `fullscreen`, `settings`, `shortcuts`, `export`, `empty-filter`.
  Add `--tree /tmp/tree.json` to inspect layout bounds without guessing.
- **Ubuntu 26.04 `.deb`:**
  - **Docker (clean, cached builder):** `./scripts/build-deb-ubuntu2604.sh` (`--no-smoke` skips clean apt install + `ldd` check; `--profile release` uses `opt-level=s`). Logs go to `dist/build-deb.log`.
  - **Native on Ubuntu 26.04 (no Docker):** build `cargo build --profile dist -p viewer-ui` (outputs `target/dist/lumen`), then package with `dpkg-shlibdeps` and `dpkg-deb -Zxz -z9 --root-owner-group` matching `scripts/build-deb-ubuntu2604.sh`.
  - **CI:** Trigger `.github/workflows/build-deb.yml` via `workflow_dispatch` or push a `v*` tag.

## Build Profiles & Local Dev Tooling
- **Source of truth:** See root `Cargo.toml` for exact Rune features (`default-features = false`, pinned rev `ed8d5b0e`), dynamic SQLite linking (no `bundled`), and `[profile.*]` settings. Keep the exact same git URL and `rev` across all Rune dependencies.
- **Dev vs final builds:** On local dev machines, optional `+nightly` + Cranelift can be used for fast iteration (with dependencies kept on LLVM). Keep benchmarks, tests, and shipped `.deb` builds on `stable` + LLVM. Avoid switching `stable ↔ +nightly` inside the same `target/` directory (invalidates incremental cache); use `CARGO_TARGET_DIR` if comparing both.
- **Disk cleanup:** `cargo-clean-all` cleans old `target/` directories.

## Gotchas
- **Video shader sentinel:** When editing `patches/rune-media-surface/src/native_surface/video.wgsl`, regenerate `surface_vulkan.spv` / `spv_table.rs` **and** update the lean BLAKE3 sentinel in `patches/rune-media-surface/src/native_surface/wgsl_gen.rs.inc` (otherwise lean builds miss the shader at runtime and render a blank video background).
- **Isolated manual runs:** Pass temporary `XDG_DATA_HOME`, `XDG_CACHE_HOME`, and `XDG_STATE_HOME` when launching test instances so you don't overwrite the user's `last_folder` or library DB. Note that Lumen's scanner skips symlinks.
- **Desktop elevation:** On interactive desktops where `sudo` needs a terminal password, `pkexec` can be used for `apt` / `dpkg -i`.

## Rune Gotchas (Pinned rev `ed8d5b0e`)
- `Color::srgb` / `Color::srgba_u8` are non-`const`; keep helpers in `crates/viewer-ui/src/theme.rs`.
- Use `TextStyle::new(size, weight)`.
- Wrap `virtual_grid`, `virtual_grid_sections`, and `virtual_rows` inside a parent container with `.scroll(ScrollSpec::default())`.
- On flat `virtual_grid`, use `.h_fit()` inside a `col().justify_start()` scroll wrapper so sparse rows pack tightly at the top instead of stretching.
- `viewer-core` must remain strictly zero-UI-dependency and non-destructive (never modify/move/delete user media).
