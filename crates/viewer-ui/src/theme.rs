//! GTK4 / Adwaita Dark neutral grey palette, high-contrast selection blue, typography,
//! functional micro-feedback helpers, and OpenCode-style keycap badge formatters.

use rune::{Anim, Color, Cursor, Curve, Easing, El, Family, TextStyle, el, row, text};

// Neutral charcoal / Adwaita Dark greys (zero blue tint so color-managed photos read faithfully).
#[inline]
pub fn bg_canvas() -> Color {
    Color::srgb(0x121214)
}
#[inline]
pub fn bg_surface() -> Color {
    Color::srgb(0x1E1E20)
}
#[inline]
pub fn bg_elevated() -> Color {
    Color::srgb(0x2B2B2E)
}
#[inline]
pub fn bg_hover() -> Color {
    Color::srgb(0x353539)
}
#[inline]
pub fn bg_pressed() -> Color {
    Color::srgb(0x232326)
}
#[inline]
pub fn bg_active() -> Color {
    Color::srgb(0x3C3C41)
}
#[inline]
pub fn bg_scrim() -> Color {
    Color::srgba_u8(10, 10, 12, 196)
}
#[inline]
pub fn bg_hud_pill() -> Color {
    Color::srgba_u8(20, 20, 23, 218)
}
#[inline]
pub fn bg_skeleton() -> Color {
    Color::srgb(0x242427)
}

#[inline]
pub fn border_subtle() -> Color {
    Color::srgba_u8(255, 255, 255, 22)
}
#[inline]
pub fn border_strong() -> Color {
    Color::srgba_u8(255, 255, 255, 48)
}
#[inline]
pub fn border_focus_alpha(alpha: f32) -> Color {
    let a = (alpha.clamp(0.0, 1.0) * 255.0).round() as u8;
    Color::srgba_u8(59, 130, 246, a)
}

#[inline]
pub fn text_primary() -> Color {
    Color::srgb(0xF2F2F4)
}
#[inline]
pub fn text_secondary() -> Color {
    Color::srgb(0xA6A6AC)
}
#[inline]
pub fn text_muted() -> Color {
    Color::srgb(0x76767D)
}

// Slightly darker, higher-contrast selection blue.
#[inline]
pub fn accent() -> Color {
    Color::srgb(0x2563EB)
}
#[inline]
pub fn accent_bright() -> Color {
    Color::srgb(0x3B82F6)
}
#[inline]
pub fn accent_hover() -> Color {
    Color::srgb(0x1D4ED8)
}
#[inline]
pub fn accent_halo() -> Color {
    Color::srgba_u8(37, 99, 235, 96)
}
#[inline]
pub fn accent_soft() -> Color {
    Color::srgba_u8(37, 99, 235, 56)
}

#[inline]
pub fn keycap_bg() -> Color {
    Color::srgb(0x2E2E32)
}
#[inline]
pub fn keycap_border() -> Color {
    Color::srgba_u8(255, 255, 255, 38)
}

#[inline]
pub fn star_gold() -> Color {
    Color::srgb(0xF5C542)
}
#[inline]
pub fn star_empty() -> Color {
    Color::srgba_u8(255, 255, 255, 48)
}
#[inline]
pub fn heart_coral() -> Color {
    Color::srgb(0xF25C78)
}
#[inline]
pub fn reject_red() -> Color {
    Color::srgb(0xE5484D)
}
#[inline]
pub fn reject_soft() -> Color {
    Color::srgba_u8(229, 72, 77, 48)
}
#[inline]
pub fn success_green() -> Color {
    Color::srgb(0x3DD68C)
}
#[inline]
pub fn warn_amber() -> Color {
    Color::srgb(0xF5A524)
}

pub const fn title_style() -> TextStyle {
    TextStyle::new(15.0, 600.0)
}
pub const fn folder_title_style() -> TextStyle {
    TextStyle::new(13.5, 600.0)
}
pub const fn folder_path_style() -> TextStyle {
    TextStyle::new(10.5, 400.0)
}
pub const fn section_style() -> TextStyle {
    TextStyle::new(14.0, 600.0)
}
pub const fn body_style() -> TextStyle {
    TextStyle::new(13.0, 400.0)
}
pub const fn body_medium_style() -> TextStyle {
    TextStyle::new(13.0, 500.0)
}
pub const fn small_style() -> TextStyle {
    TextStyle::new(11.5, 500.0)
}
pub const fn micro_style() -> TextStyle {
    TextStyle::new(10.5, 600.0)
}
pub const fn mono_keycap_style() -> TextStyle {
    TextStyle::new(10.5, 600.0).family(Family::SystemMono)
}
pub const fn mono_inline_style() -> TextStyle {
    TextStyle::new(10.0, 600.0).family(Family::SystemMono)
}
pub const fn time_primary_style() -> TextStyle {
    TextStyle::new(14.5, 600.0)
}

/// Apply functional, non-bouncy micro-feedback (110–120 ms ease-out hover/press + reduced motion).
pub fn interactive_surface(target: El, hover_bg: Color, press_bg: Color) -> El {
    target
        .cursor(Cursor::Pointer)
        .hover_fill(hover_bg)
        .hover_border(border_strong())
        .press_fill(press_bg)
        .press_scale(0.98)
        .press_scale_snap_reduced_motion(true)
        .hover_motion(
            Anim::new(Curve::tween(0.11, Easing::EASE_OUT)),
            Anim::new(Curve::tween(0.12, Easing::EASE_OUT)),
        )
        .press_motion(
            Anim::new(Curve::tween(0.08, Easing::EASE_OUT)),
            Anim::new(Curve::tween(0.12, Easing::EASE_OUT)),
        )
}

/// Subtle hover affordance for text/icon rows without scale bounce.
pub fn interactive_subtle(target: El) -> El {
    target
        .cursor(Cursor::Pointer)
        .hover_fill(Color::srgba_u8(255, 255, 255, 14))
        .press_fill(Color::srgba_u8(255, 255, 255, 22))
        .hover_motion(
            Anim::new(Curve::tween(0.10, Easing::EASE_OUT)),
            Anim::new(Curve::tween(0.11, Easing::EASE_OUT)),
        )
}

/// OpenCode-style single monospace keycap badge (`[X]`, `[CTRL]`, `[ALT]`, `[SHIFT]`).
pub fn keycap_box(label: impl Into<String>) -> El {
    el().px(6.0)
        .py(2.0)
        .radius(4.0)
        .fill(keycap_bg())
        .border(1.0, keycap_border())
        .child(
            text(label.into())
                .font(mono_keycap_style())
                .color(text_primary()),
        )
}

/// Compact inline keycap badge for toolbar/inspector buttons.
pub fn keycap_inline(label: impl Into<String>) -> El {
    el().px(4.5)
        .py(1.0)
        .radius(3.5)
        .fill(keycap_bg())
        .border(1.0, keycap_border())
        .child(
            text(label.into())
                .font(mono_inline_style())
                .color(text_secondary()),
        )
}

/// Render a chord of keycaps joined by plain non-code `+` separators (`[SHIFT] + [F]`).
pub fn keycap_chord(parts: &[String]) -> El {
    let mut r = row().gap(3.0).items_center();
    for (i, p) in parts.iter().enumerate() {
        if i > 0 {
            r = r.child(
                text("+")
                    .font(small_style())
                    .color(text_muted()),
            );
        }
        r = r.child(keycap_box(p.as_str()));
    }
    r
}

/// Render alternative shortcuts joined by plain non-code `/` separators (`[G] / [SHIFT] + [G]`).
pub fn keycap_alternatives(chords: &[&[&str]]) -> El {
    let mut r = row().gap(5.0).items_center();
    for (ci, chord) in chords.iter().enumerate() {
        if ci > 0 {
            r = r.child(
                text("/")
                    .font(small_style())
                    .color(text_muted()),
            );
        }
        let owned: Vec<String> = chord.iter().map(|s| (*s).to_string()).collect();
        r = r.child(keycap_chord(&owned));
    }
    r
}

/// Render raw sequence of keycaps (no separators, e.g., `[H] [J] [K] [L]`).
pub fn keycap_sequence(keys: &[&str]) -> El {
    let mut r = row().gap(3.0).items_center();
    for k in keys {
        r = r.child(keycap_box(*k));
    }
    r
}

/// Format an integer with comma thousands separators (`11087` -> `"11,087"`).
pub fn format_thousands(n: usize) -> String {
    let s = n.to_string();
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, &b) in bytes.iter().enumerate() {
        if i > 0 && (bytes.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(b as char);
    }
    out
}
