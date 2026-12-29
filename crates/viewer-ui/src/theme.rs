//! Dark photography-first palette and typography helpers for Lumen.
//! Neutral charcoal surfaces ensure photos and color-managed Display P3 images read accurately.

use rune::{Color, TextStyle};

#[inline]
pub fn bg_canvas() -> Color {
    Color::srgb(0x0E0F12)
}
#[inline]
pub fn bg_surface() -> Color {
    Color::srgb(0x15171C)
}
#[inline]
pub fn bg_elevated() -> Color {
    Color::srgb(0x1C1F26)
}
#[inline]
pub fn bg_active() -> Color {
    Color::srgb(0x2B3342)
}
#[inline]
pub fn bg_scrim() -> Color {
    Color::srgba_u8(8, 9, 12, 185)
}
#[inline]
pub fn bg_hud_pill() -> Color {
    Color::srgba_u8(16, 18, 22, 210)
}
#[inline]
pub fn bg_skeleton() -> Color {
    Color::srgb(0x1A1D24)
}

#[inline]
pub fn border_subtle() -> Color {
    Color::srgba_u8(255, 255, 255, 20)
}
#[inline]
pub fn border_strong() -> Color {
    Color::srgba_u8(255, 255, 255, 42)
}
#[inline]
pub fn border_focus() -> Color {
    Color::srgb(0x5B9BFF)
}

#[inline]
pub fn text_primary() -> Color {
    Color::srgb(0xF0F2F5)
}
#[inline]
pub fn text_secondary() -> Color {
    Color::srgb(0x9BA3B4)
}
#[inline]
pub fn text_muted() -> Color {
    Color::srgb(0x6E7788)
}

#[inline]
pub fn accent() -> Color {
    Color::srgb(0x4C8DFF)
}
#[inline]
pub fn accent_soft() -> Color {
    Color::srgba_u8(76, 141, 255, 42)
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

pub const fn time_primary_style() -> TextStyle {
    TextStyle::new(15.0, 600.0)
}
