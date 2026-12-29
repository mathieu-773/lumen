//! Pillarbox Viewer (full-height center media with zero bottom navigation bar),
//! Left Filmstrip, Right Inspector, smart auto-collapse for wide/video items,
//! direct wheel zoom / drag-pan / hold-`z` loupe, video hover scrub bar, and True Fullscreen view.

use std::borrow::Cow;

use rune::{El, Phase, SurfaceFit, col, el, row, text};
use viewer_core::metadata::timestamp::format_dual_time;
use viewer_core::model::{CullingField, MediaItem, MediaType, format_file_size};

use crate::state::{AppState, Modal, PillarboxFocusRegion};
use crate::theme;

const FILMSTRIP_W: f32 = 128.0;
const INSPECTOR_W: f32 = 280.0;
const FILM_ROW_H: f32 = 96.0;

pub fn build_pillarbox(s: &AppState) -> El {
    let Some(item) = s.current_item() else {
        return build_viewer_empty(s);
    };

    let (show_left, show_right) = s.pillarbox_sidebars_visible();
    let auto_collapsed = s.should_auto_collapse(item);

    // If sidebars are overlaid via `i` on an auto-collapsed wide/video item, render full-width
    // canvas underneath and float left/right sidebars cleanly over the edges.
    if auto_collapsed {
        let mut layer = el()
            .key("pillarbox-wide-root")
            .w_full()
            .h_full()
            .min_h(0.0)
            .fill(theme::bg_canvas())
            .child(build_canvas(s, item, true));

        if show_left || show_right {
            layer = layer.child(
                row()
                    .key("pillarbox-wide-overlay")
                    .w_full()
                    .h_full()
                    .absolute(0.0, 0.0)
                    .child(if show_left {
                        build_filmstrip(s)
                    } else {
                        el()
                    })
                    .child(el().grow(1.0))
                    .child(if show_right {
                        build_inspector(s, item)
                    } else {
                        el()
                    }),
            );
        }
        return layer;
    }

    // Standard 4:3 / 3:2 / portrait Pillarbox layout: full vertical height, NO bottom nav bar.
    let mut layout = row()
        .key("pillarbox-root")
        .w_full()
        .h_full()
        .min_h(0.0)
        .fill(theme::bg_canvas());

    if show_left {
        layout = layout.child(build_filmstrip(s));
    }
    layout = layout.child(build_canvas(s, item, false));
    if show_right {
        layout = layout.child(build_inspector(s, item));
    }
    layout
}

pub fn build_fullscreen(s: &AppState) -> El {
    let Some(item) = s.current_item() else {
        return build_viewer_empty(s);
    };

    let mut root = el()
        .key("fullscreen-root")
        .w_full()
        .h_full()
        .min_h(0.0)
        .fill(theme::bg_canvas())
        .child(build_canvas(s, item, true));

    if let Some(ref hud) = s.hud_pill {
        root = root.child(
            el().key("fullscreen-hud-pill")
                .px(14.0)
                .py(7.0)
                .radius(16.0)
                .absolute(20.0, 20.0)
                .fill(theme::bg_hud_pill())
                .border(1.0, theme::border_strong())
                .child(
                    text(hud.text.clone())
                        .font(theme::small_style())
                        .color(theme::text_primary()),
                ),
        );
    }
    root
}

fn build_filmstrip(s: &AppState) -> El {
    let focused = s.pillarbox_focus == PillarboxFocusRegion::Filmstrip;
    let count = s.visible_indices.len();

    el().key("filmstrip-panel")
        .w(FILMSTRIP_W)
        .h_full()
        .min_h(0.0)
        .fill(theme::bg_surface())
        .border(
            1.0,
            if focused {
                theme::border_focus()
            } else {
                theme::border_subtle()
            },
        )
        .px(10.0)
        .py(8.0)
        .scroll(rune::ScrollSpec::default())
        .child(
            col().key("filmstrip-rows")
                .w_full()
                .virtual_rows(
                    count,
                    FILM_ROW_H,
                    |s: &AppState, i| {
                        let k = s
                            .item_at_visible(i)
                            .map(|it| format!("fs-{}", it.media_key.as_str()))
                            .unwrap_or_else(|| format!("fs-{i}"));
                        Cow::Owned(k)
                    },
                    |s: &AppState, i| build_filmstrip_item(s, i),
                ),
        )
}

fn build_filmstrip_item(s: &AppState, vis_idx: usize) -> El {
    let Some(item) = s.item_at_visible(vis_idx) else {
        return el().h(FILM_ROW_H).w_full();
    };
    let active = s.active_index == vis_idx;

    let thumb = match s.thumb_for(item) {
        Some((px, baked_rot)) => {
            let mut img = el().w_full().h_full().pixels_fit(px, SurfaceFit::Fill);
            let rot_delta = (item.rotation_deg as i32 - baked_rot as i32).rem_euclid(360);
            if rot_delta != 0 {
                img = img.rotate((rot_delta as f32).to_radians());
            }
            img
        }
        None => el().w_full().h_full().fill(theme::bg_skeleton()),
    };

    let mut frame = el()
        .w(FILMSTRIP_W - 22.0)
        .h(FILM_ROW_H - 14.0)
        .radius(6.0)
        .clip_rounded(6.0)
        .border(
            if active { 2.5 } else { 1.0 },
            if active {
                theme::accent_bright()
            } else {
                theme::border_subtle()
            },
        )
        .child(thumb);

    if item.is_rejected {
        frame = frame.child(
            el().size(16.0, 16.0)
                .radius(8.0)
                .absolute(FILMSTRIP_W - 42.0, 4.0)
                .center()
                .fill(theme::reject_red())
                .child(text("✕").font(rune::TextStyle::new(9.0, 700.0)).color(theme::text_primary())),
        );
    } else if item.rating > 0 {
        frame = frame.child(
            el().px(4.0)
                .py(1.0)
                .radius(3.0)
                .absolute(4.0, FILM_ROW_H - 34.0)
                .fill(theme::bg_hud_pill())
                .child(
                    text("★".repeat(item.rating as usize))
                        .font(rune::TextStyle::new(8.5, 600.0))
                        .color(theme::star_gold()),
                ),
        );
    }

    el().w_full()
        .h(FILM_ROW_H)
        .center()
        .on_press(move |s: &mut AppState, tx: &mut rune::Tx| {
            s.step_to(vis_idx);
            if let Some(it) = s.current_item() {
                tx.scroll_center_in("filmstrip-panel", format!("fs-{}", it.media_key.as_str()));
            }
        })
        .child(frame)
}

fn build_canvas(s: &AppState, item: &MediaItem, full_width: bool) -> El {
    let focused = s.pillarbox_focus == PillarboxFocusRegion::Canvas;
    let scale = s.zoom.effective_scale();
    let (pan_x, pan_y) = s.zoom.effective_pan();

    let media_inner = match s.full_for(item) {
        Some((px, baked_rot)) => {
            let mut m = el()
                .key("viewer-image")
                .w_full()
                .h_full()
                .pixels_fit(px, SurfaceFit::Fit)
                .scale(scale)
                .offset(pan_x, pan_y);
            let rot_delta = (item.rotation_deg as i32 - baked_rot as i32).rem_euclid(360);
            if rot_delta != 0 {
                m = m.rotate((rot_delta as f32).to_radians());
            }
            m
        }
        None => el()
            .key("viewer-loading")
            .w_full()
            .h_full()
            .center()
            .child(
                text("Loading…")
                    .font(theme::body_style())
                    .color(theme::text_muted()),
            ),
    };

    let mut viewport = el()
        .key("viewer-canvas")
        .grow(1.0)
        .h_full()
        .min_h(0.0)
        .clip_soft(0.0)
        .fill(theme::bg_canvas())
        .border(
            if focused && !full_width { 1.0 } else { 0.0 },
            if focused {
                theme::border_focus()
            } else {
                rune::Color::TRANSPARENT
            },
        )
        .on_layout_bounds(|s: &mut AppState, rect, _bounds| {
            if rect[2] > 100.0 && rect[3] > 100.0 {
                s.zoom.canvas_w = rect[2];
                s.zoom.canvas_h = rect[3];
            }
        })
        // Native Wayland touchpad pinch-to-zoom (`zwp_pointer_gesture_pinch_v1`) + Ctrl+wheel
        .on_magnify(|s: &mut AppState, ev: rune::MagnifyEvent, _tx| {
            if ev.cancelled {
                return false;
            }
            let factor = 1.0 + ev.delta;
            s.zoom.zoom_at(factor, ev.x, ev.y);
            s.request_full_res_1to1_if_zoomed();
            true
        })
        // Touchpad 2-finger pan while zoomed; proportional wheel/pinch zoom otherwise
        .on_wheel(|s: &mut AppState, ev, _tx| {
            if ev.precise && !ev.mods.ctrl && !ev.mods.cmd && s.zoom.scale > 1.01 {
                s.zoom.pan_by(-ev.dx, -ev.dy);
                return true;
            }
            s.zoom.zoom_by_wheel(ev.dy, ev.precise, ev.x, ev.y);
            s.request_full_res_1to1_if_zoomed();
            true
        })
        // Track cursor position for Hold-to-Loupe (`z`)
        .on_pointer_move(|s: &mut AppState, p| {
            if s.zoom.canvas_w > 0.0 && s.zoom.canvas_h > 0.0 {
                s.zoom.cursor_x = (p.x / s.zoom.canvas_w).clamp(0.0, 1.0);
                s.zoom.cursor_y = (p.y / s.zoom.canvas_h).clamp(0.0, 1.0);
            }
        })
        // Drag-pan while zoomed; double-click resets zoom to fit
        .on_drag(|s: &mut AppState, drag, _tx| {
            if drag.phase == Phase::Down && drag.clicks >= 2 {
                s.zoom.reset();
                return;
            }
            if drag.phase == Phase::Down {
                drag.data_xy = [s.zoom.pan_x, s.zoom.pan_y];
            } else if drag.phase == Phase::Move && s.zoom.scale > 1.01 {
                s.zoom.pan_x = drag.data_xy[0] + drag.dx;
                s.zoom.pan_y = drag.data_xy[1] + drag.dy;
                s.zoom.clamp_pan();
            }
        })
        .child(media_inner);

    // Non-blocking loading badge while full display-res or 1:1 crop decodes in the background.
    let show_loading = s.loading_full_key.as_ref() == Some(&item.media_key) || s.loading_1to1;
    if show_loading {
        let lbl = if s.loading_1to1 {
            "Loading 1:1…"
        } else {
            "Loading…"
        };
        viewport = viewport.child(
            row()
                .w_full()
                .absolute(0.0, 14.0)
                .justify_end()
                .px(14.0)
                .child(
                    el().key("viewer-loading-pill")
                        .px(10.0)
                        .py(5.0)
                        .radius(12.0)
                        .fill(theme::bg_hud_pill())
                        .border(1.0, theme::border_strong())
                        .child(
                            text(lbl)
                                .font(theme::micro_style())
                                .color(theme::accent_bright()),
                        ),
                ),
        );
    }

    // Subtle loupe / zoom indicator when zoomed
    if s.zoom.loupe_active || s.zoom.scale > 1.02 {
        let label = if s.zoom.loupe_active {
            "1:1 LOUPE (release z)".to_string()
        } else {
            format!("{:.0}% (double-click to fit)", s.zoom.scale * 100.0)
        };
        viewport = viewport.child(
            el().key("zoom-badge")
                .px(10.0)
                .py(5.0)
                .radius(12.0)
                .absolute(14.0, 14.0)
                .fill(theme::bg_hud_pill())
                .border(1.0, theme::border_strong())
                .child(
                    text(label)
                        .font(theme::micro_style())
                        .color(theme::text_primary()),
                ),
        );
    }

    // Minimal auto-hiding video scrub bar when active item is a video.
    if item.media_type == MediaType::Video {
        viewport = viewport.child(build_video_scrub_bar(s, item));
    }

    viewport
}

fn build_video_scrub_bar(s: &AppState, item: &MediaItem) -> El {
    let dur_ms = s
        .video
        .duration_ms
        .max(item.exif_summary.duration_ms.unwrap_or(1000))
        .max(1);
    let pts_ms = s.video.pts_ms.min(dur_ms);
    let frac = (pts_ms as f32 / dur_ms as f32).clamp(0.0, 1.0);

    let play_label = if s.video.playing { "Pause" } else { "Play" };
    let mute_label = if s.settings.muted { "Unmute (m)" } else { "Mute (m)" };
    let time_label = format!("{} / {}", fmt_ms(pts_ms), fmt_ms(dur_ms));

    col()
        .key("video-scrub-overlay")
        .w_full()
        .h_full()
        .absolute(0.0, 0.0)
        .justify_end()
        .items_center()
        .pb(16.0)
        .px(24.0)
        .child(
            row()
                .key("video-scrub-bar")
                .w_full()
                .max_w(720.0)
                .h(42.0)
                .px(14.0)
                .gap(12.0)
                .items_center()
                .radius(10.0)
                .fill(theme::bg_hud_pill())
                .border(1.0, theme::border_strong())
                .child(
                    el().key("btn-video-play")
                        .px(9.0)
                        .py(4.0)
                        .radius(5.0)
                        .fill(theme::bg_active())
                        .on_press(|s: &mut AppState| s.toggle_video_play())
                        .child(
                            text(play_label)
                                .font(theme::small_style())
                                .color(theme::text_primary()),
                        ),
                )
                .child(
                    el().key("video-scrub-track")
                        .grow(1.0)
                        .h(6.0)
                        .radius(3.0)
                        .fill(theme::border_strong())
                        .on_press(|s: &mut AppState, _tx: &mut rune::Tx| {
                            s.seek_video_relative(5_000);
                        })
                        .child(
                            el().h_full()
                                .w(frac * 360.0)
                                .radius(3.0)
                                .fill(theme::accent()),
                        ),
                )
                .child(
                    text(time_label)
                        .font(theme::small_style())
                        .color(theme::text_secondary()),
                )
                .child(
                    el().key("btn-video-mute")
                        .px(9.0)
                        .py(4.0)
                        .radius(5.0)
                        .fill(theme::bg_elevated())
                        .on_press(|s: &mut AppState| s.toggle_video_mute())
                        .child(
                            text(mute_label)
                                .font(theme::small_style())
                                .color(theme::text_secondary()),
                        ),
                ),
        )
}

pub fn build_inspector(s: &AppState, item: &MediaItem) -> El {
    let focused = s.pillarbox_focus == PillarboxFocusRegion::Inspector;
    let dual = format_dual_time(
        item.captured_utc_ms,
        item.tz_offset_min,
        item.timestamp_source,
        s.settings.home_timezone.as_deref(),
    );

    let dim_text = match item.effective_dimensions() {
        Some((w, h)) => format!("{w} × {h} · {}", format_file_size(item.file_size)),
        None => format_file_size(item.file_size),
    };

    // Context header
    let header = col()
        .gap(2.0)
        .pb(10.0)
        .child(
            text(format!(
                "{} / {} · Filter: {}",
                s.active_index + 1,
                s.visible_indices.len().max(1),
                s.filter.summary_label()
            ))
            .font(theme::small_style())
            .color(theme::text_secondary())
            .truncate()
            .shrink(),
        )
        .child(el().w_full().h(1.0).fill(theme::border_subtle()));

    // File section
    let file_sec = col()
        .gap(4.0)
        .child(
            row()
                .gap(8.0)
                .items_center()
                .child(
                    text(item.file_name().to_string())
                        .font(theme::body_medium_style())
                        .color(theme::text_primary())
                        .truncate()
                        .shrink()
                        .grow(1.0),
                )
                .child(
                    el().px(6.0)
                        .py(2.0)
                        .radius(4.0)
                        .fill(theme::bg_active())
                        .child(
                            text(item.format_badge())
                                .font(theme::micro_style())
                                .color(theme::text_primary()),
                        ),
                ),
        )
        .child(
            text(dim_text)
                .font(theme::small_style())
                .color(theme::text_muted()),
        );

    // Time section (Local Time bold primary + Home Time muted secondary + fallback tag)
    let mut time_sec = col()
        .gap(3.0)
        .child(section_kicker("TIME"))
        .child(
            text(dual.local_line)
                .font(theme::time_primary_style())
                .color(theme::text_primary()),
        );
    if let Some(fb) = dual.fallback_source {
        time_sec = time_sec.child(
            text(fb)
                .font(theme::small_style())
                .color(theme::warn_amber()),
        );
    }
    if let Some(home) = dual.home_line {
        time_sec = time_sec.child(
            text(format!("Home: {home}"))
                .font(theme::small_style())
                .color(theme::text_muted()),
        );
    }

    // Location section
    let loc_sec = item.location_label.as_ref().map(|loc| {
        col()
            .gap(3.0)
            .child(section_kicker("LOCATION"))
            .child(
                text(loc.clone())
                    .font(theme::body_medium_style())
                    .color(theme::text_primary()),
            )
    });

    // Interactive culling controls
    let key_clone = item.media_key.clone();
    let mut stars_row = row().gap(4.0).items_center();
    for star_val in 1..=5u8 {
        let filled = item.rating >= star_val;
        let k = key_clone.clone();
        stars_row = stars_row.child(
            el().key(format!("insp-star-{star_val}"))
                .px(3.0)
                .py(2.0)
                .on_press(move |s: &mut AppState| {
                    let cur = s.item_by_key(&k).map(|i| i.rating).unwrap_or(0);
                    let next = if cur == star_val { 0 } else { star_val as i64 };
                    s.apply_culling(&k, CullingField::Rating, next);
                })
                .child(
                    text("★")
                        .font(rune::TextStyle::new(17.0, 600.0))
                        .color(if filled {
                            theme::star_gold()
                        } else {
                            theme::star_empty()
                        }),
                ),
        );
    }

    let fav_key = item.media_key.clone();
    let rej_key = item.media_key.clone();
    let rot_key = item.media_key.clone();
    let rej_cap = s
        .settings
        .binding_for(viewer_core::model::KeyAction::ToggleReject)
        .keycap_parts()
        .join("+");
    let rot_cap = s
        .settings
        .binding_for(viewer_core::model::KeyAction::RotateCw)
        .keycap_parts()
        .join("+");

    let mut action_row = row()
        .gap(6.0)
        .items_center()
        .child(
            el().key("insp-reject")
                .px(7.0)
                .py(4.0)
                .radius(5.0)
                .fill(if item.is_rejected {
                    theme::reject_soft()
                } else {
                    theme::bg_elevated()
                })
                .border(
                    1.0,
                    if item.is_rejected {
                        theme::reject_red()
                    } else {
                        theme::border_subtle()
                    },
                )
                .on_press(move |s: &mut AppState| {
                    let cur = s.item_by_key(&rej_key).map(|i| i.is_rejected).unwrap_or(false);
                    s.apply_culling(&rej_key, CullingField::Rejected, (!cur) as i64);
                })
                .child(
                    row().gap(5.0).items_center()
                        .child(
                            text(if item.is_rejected {
                                "✕ Rejected"
                            } else {
                                "Reject"
                            })
                            .font(theme::small_style())
                            .color(if item.is_rejected {
                                theme::reject_red()
                            } else {
                                theme::text_secondary()
                            }),
                        )
                        .child(theme::keycap_inline(&rej_cap)),
                ),
        )
        .child(
            el().key("insp-rotate")
                .px(7.0)
                .py(4.0)
                .radius(5.0)
                .fill(theme::bg_elevated())
                .border(1.0, theme::border_subtle())
                .on_press(move |s: &mut AppState| {
                    let cur = s.item_by_key(&rot_key).map(|i| i.rotation_deg as i32).unwrap_or(0);
                    s.apply_culling(&rot_key, CullingField::Rotation, ((cur + 90) % 360) as i64);
                })
                .child(
                    row().gap(5.0).items_center()
                        .child(
                            text(if item.rotation_deg > 0 {
                                format!("{}°", item.rotation_deg)
                            } else {
                                "Rotate".to_string()
                            })
                            .font(theme::small_style())
                            .color(theme::text_secondary()),
                        )
                        .child(theme::keycap_inline(&rot_cap)),
                ),
        );

    if item.rotation_deg != 0 {
        action_row = action_row.child(
            el().key("insp-reset-rotate")
                .px(7.0)
                .py(4.0)
                .radius(5.0)
                .fill(theme::bg_elevated())
                .border(1.0, theme::border_subtle())
                .on_press(|s: &mut AppState| {
                    s.reset_rotation_active();
                })
                .child(
                    text("Reset")
                        .font(theme::small_style())
                        .color(theme::accent_bright()),
                ),
        );
    }

    let culling_sec = col()
        .gap(6.0)
        .child(section_kicker("STATUS"))
        .child(
            row()
                .gap(8.0)
                .items_center()
                .child(stars_row)
                .child(el().grow(1.0))
                .child(
                    el().key("insp-fav")
                        .px(8.0)
                        .py(3.0)
                        .radius(5.0)
                        .fill(if item.is_favorite {
                            theme::bg_active()
                        } else {
                            theme::bg_elevated()
                        })
                        .on_press(move |s: &mut AppState| {
                            let cur = s.item_by_key(&fav_key).map(|i| i.is_favorite).unwrap_or(false);
                            s.apply_culling(&fav_key, CullingField::Favorite, (!cur) as i64);
                        })
                        .child(
                            text(if item.is_favorite { "♥ Fav" } else { "♡ Fav" })
                                .font(theme::small_style())
                                .color(if item.is_favorite {
                                    theme::heart_coral()
                                } else {
                                    theme::text_secondary()
                                }),
                        ),
                ),
        )
        .child(action_row);

    // Camera metadata
    let mut tech_sec = col().gap(3.0).child(section_kicker("CAMERA"));
    let cam = match (item.camera_make.as_deref(), item.camera_model.as_deref()) {
        (Some(mk), Some(md))
            if md.to_ascii_lowercase().starts_with(&mk.to_ascii_lowercase()) =>
        {
            md.to_string()
        }
        (Some(mk), Some(md)) => format!("{mk} {md}"),
        (Some(mk), None) => mk.to_string(),
        (None, Some(md)) => md.to_string(),
        (None, None) => String::new(),
    };
    if !cam.is_empty() {
        tech_sec = tech_sec.child(
            text(cam)
                .font(theme::body_medium_style())
                .color(theme::text_primary()),
        );
    }
    let ex = &item.exif_summary;
    if item.media_type == MediaType::Video {
        let mut parts = Vec::new();
        if let Some(d) = item.format_duration() {
            parts.push(d);
        }
        if let Some(fps) = ex.fps {
            parts.push(format!("{fps:.0} fps"));
        }
        if let Some(ref c) = ex.video_codec {
            parts.push(c.clone());
        }
        if let Some(h) = ex.hdr_transfer {
            parts.push(h.label().to_string());
        }
        if !parts.is_empty() {
            tech_sec = tech_sec.child(
                text(parts.join(" · "))
                    .font(theme::small_style())
                    .color(theme::text_secondary()),
            );
        }
    } else {
        let mut parts = Vec::new();
        if let Some(fl) = ex.focal_length_mm {
            parts.push(format!("{fl:.0}mm"));
        }
        if let Some(ap) = ex.aperture_f {
            parts.push(format!("f/{ap:.1}"));
        }
        if let Some(ref sh) = ex.shutter_speed {
            parts.push(sh.clone());
        }
        if let Some(iso) = ex.iso {
            parts.push(format!("ISO {iso}"));
        }
        if !parts.is_empty() {
            tech_sec = tech_sec.child(
                text(parts.join(" · "))
                    .font(theme::small_style())
                    .color(theme::text_secondary()),
            );
        }
        if let Some(ref cs) = ex.color_space {
            tech_sec = tech_sec.child(
                text(cs.clone())
                    .font(theme::small_style())
                    .color(theme::text_muted()),
            );
        }
    }

    // Footer affordance
    let footer = row()
        .w_full()
        .pt(10.0)
        .gap(8.0)
        .items_center()
        .child(
            el().key("insp-shortcuts-btn")
                .px(8.0)
                .py(4.0)
                .radius(5.0)
                .fill(theme::bg_elevated())
                .on_press(|s: &mut AppState| s.modal = Modal::Shortcuts)
                .child(
                    row().gap(5.0).items_center()
                        .child(theme::keycap_inline("?"))
                        .child(
                            text("Shortcuts")
                                .font(theme::small_style())
                                .color(theme::text_secondary()),
                        ),
                ),
        )
        .child(el().grow(1.0))
        .child(
            el().key("insp-settings-btn")
                .px(8.0)
                .py(4.0)
                .radius(5.0)
                .fill(theme::bg_elevated())
                .on_press(|s: &mut AppState| s.modal = Modal::Settings)
                .child(
                    text("Settings")
                        .font(theme::small_style())
                        .color(theme::text_secondary()),
                ),
        );

    let mut body = col()
        .gap(16.0)
        .grow(1.0)
        .child(header)
        .child(file_sec)
        .child(time_sec);
    if let Some(loc) = loc_sec {
        body = body.child(loc);
    }
    body = body.child(culling_sec).child(tech_sec);

    col()
        .key("inspector-panel")
        .w(INSPECTOR_W)
        .h_full()
        .min_h(0.0)
        .px(16.0).py(16.0)
        .fill(theme::bg_surface())
        .border(
            1.0,
            if focused {
                theme::border_focus()
            } else {
                theme::border_subtle()
            },
        )
        .child(
            col()
                .grow(1.0)
                .min_h(0.0)
                .scroll(rune::ScrollSpec::default())
                .child(body),
        )
        .child(el().w_full().h(1.0).fill(theme::border_subtle()))
        .child(footer)
}

fn build_viewer_empty(s: &AppState) -> El {
    let _ = s;
    col()
        .key("viewer-empty")
        .w_full()
        .h_full()
        .center()
        .gap(12.0)
        .fill(theme::bg_canvas())
        .child(
            text("No items match active filters")
                .font(theme::title_style())
                .color(theme::text_secondary()),
        )
        .child(
            el().px(14.0)
                .py(7.0)
                .radius(6.0)
                .fill(theme::accent())
                .on_press(|s: &mut AppState| s.clear_filters())
                .child(
                    text("Clear Filters (Alt+0)")
                        .font(theme::small_style())
                        .color(theme::text_primary()),
                ),
        )
}

fn section_kicker(label: &'static str) -> El {
    text(label)
        .font(theme::micro_style())
        .color(theme::text_muted())
}

fn fmt_ms(ms: u64) -> String {
    let secs = ms / 1000;
    format!("{}:{:02}", secs / 60, secs % 60)
}
