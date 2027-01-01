# Plan: Blinkies (Clipping Warnings) & Focus Peaking (ON HOLD)

Status: **Deferred / on hold** until core fixes ship. All decisions below are locked so we can pick this up cleanly later.

## Gating & Shortcuts
- Gated behind a Labs setting in **Settings → Labs** (e.g. `labs_focus_exposure_overlays`, separate from `labs_rgb_histogram`).
- **Blinkies (Clipping Warnings):** `B` (free everywhere; avoids conflicting with vim-down `j` in Gallery / Quick Preview).
- **Focus Peaking:** `P` (free as a plain key; `Ctrl+P` stays Command Palette).
- Both added as standard rebindable `KeyAction` entries when implemented.

## Decided Behavior

### 1. Blinkies (Clipping Warnings)
Use the **4-color single-channel + full-channel scheme** (more accurate & informative than `any()`-only or `all()`-only):

| Condition | Threshold (`[0.0, 1.0]`) | Color | Meaning |
|---|---|---|---|
| All channels blown | `r >= 0.996 && g >= 0.996 && b >= 0.996` | **Red** | Pure white blown highlight (`255, 255, 255`) |
| Partial channel blown | `any(rgb >= 0.996)` (not all) | **Yellow** | Single/dual-channel highlight clip (e.g. red flower / skin tone) |
| All channels crushed | `r <= 0.004 && g <= 0.004 && b <= 0.004` | **Blue** | Pure black crushed shadow (`0, 0, 0`) |
| Partial channel crushed | `any(rgb <= 0.004)` (not all) | **Cyan** | Single/dual-channel shadow clip |

- Priority: check full-channel clipping before partial-channel clipping (so `(255, 255, 255)` paints Red, not Yellow).
- Overlay should be toggleable on top of the active image in Pillarbox, Fullscreen, and Compare Mode.

### 2. Focus Peaking
- **Operator:** 3×3 **Sobel** edge magnitude on Rec.709 luminance (`0.2126*R + 0.7152*G + 0.0722*B`). Preferred over Laplacian because Sobel's `1-2-1` weights suppress high-ISO noise.
- **Highlight color:** Bright green (e.g. `(0, 255, 102)` blended at ~80% opacity).
- **Sensitivity control:** 3-step toggle (**Low / Med / High**, starting around `0.50 / 0.30 / 0.15` — tune on real Fuji X-T20 / Nikon D5300 / Xiaomi 15 shots), optionally nudged with `[` / `]`.
- **Known gotchas to watch when tuning:**
  1. **High-ISO noise false positives:** If ISO 6400+ shots look like confetti, try wider sampling radius (`step = 2` / `texel * 1.5`) or a cheap 3×3 box blur before Sobel.
  2. **Fit-to-screen downscaling:** On heavily downscaled 24–32 MP shots, run Sobel on the decoded display frame (or mip 0 if moving to a GPU shader) rather than a tiny thumbnail so soft photos don't falsely light up everywhere.

## Rendering Architecture Options

Lumen builds `rune` (`ed8d5b0e`) with `default-features = false` (no runtime `wgsl-compiler`), so there is no drop-in runtime WGSL uniform on `rune::image(...)`.

### Option A (Recommended First Step): Cached CPU Overlay `Pixels`
- Compute a transparent RGBA overlay `Pixels` buffer once per `(media_key, rotation_deg, mode, sensitivity)` on a worker thread from the already-decoded `DISPLAY_MAX_EDGE` frame.
- Draw it as a layered `rune::image(overlay)` aligned identically on top of the photo.
- **Pros:** Zero Rune/shader changes, keeps lean `.deb` tiny, no SPIR-V regeneration trap (unlike `wgsl_gen.rs.inc`), zero frame drops while panning/zooming, works identically in Pillarbox, Fullscreen, and Compare Mode.
- **Cost:** ~1–2 ms for Blinkies, ~4–8 ms for Sobel peaking **once per photo** (cached thereafter).

### Option B (Later Upgrade if Needed): Custom GPU Shader via `el().effect()` + Precompiled SPIR-V
- Only worth doing if we ever want instant sub-millisecond threshold dragging or native-res mip-0 peaking while zoomed to 100%+.
- Requires adding a precompiled SPIR-V entry and keeping its BLAKE3 sentinel in sync (matching the `surface_vulkan.spv` / `spv_tests` pattern).
