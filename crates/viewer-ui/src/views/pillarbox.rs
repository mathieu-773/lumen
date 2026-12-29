//! Pillarbox Viewer (full-height center media with zero bottom navigation bar),
//! Left Filmstrip, selectable fixed-slot Right Inspector, borderless center canvas
//! (asymmetric keyboard-only transient focus hairline on sidebars only), smart auto-collapse
//! for wide items only (portrait videos keep sidebars visible), zoom/pan/loupe, video scrub bar,
//! and True Fullscreen view.

use std::borrow::Cow;

use rune::{Color, Cursor, El, Phase, SurfaceFit, Tx, col, el, row, text};
use viewer_core::metadata::timestamp::format_dual_time;
use viewer_core::model::{CullingField, KeyAction, MediaItem, MediaType, format_file_size};

use crate::icons;
use crate::state::{AppState, Modal, PillarboxFocusRegion};
use crate::theme;

const FILMSTRIP_W: f32 = 128.0;
const INSPECTOR_W: f32 = 292.0;
const FILM_ROW_H: f32 = 96.0;

pub fn build_pillarbox(s: &AppState) -> El {
    let Some(item) = s.current_item() else {
        return build_viewer_empty(s);
    };

    let (show_left, show_right) = s.pillarbox_sidebars_visible();
    let auto_collapsed = s.should_auto_collapse(item);

    if auto_collapsed {
        let mut layer = el()
            .key("pillarbox-wide-root")
            .w_full()
            .h_full()
            .min_h(0.0)
            .fill(theme::bg_canvas())
            .child(build_canvas(s, item));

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

    let mut layout = row()
        .key("pillarbox-root")
        .w_full()
        .h_full()
        .min_h(0.0)
        .fill(theme::bg_canvas());

    if show_left {
        layout = layout.child(build_filmstrip(s));
    }
    layout = layout.child(build_canvas(s, item));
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
        .child(build_canvas(s, item));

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

fn focus_hairline(key: &'static str, active: bool, alpha: f32) -> El {
    let show = active && alpha > 0.01;
    el().key(key)
        .w_full()
        .h(2.0)
        .fill(if show {
            theme::border_focus_alpha(alpha)
        } else {
            Color::TRANSPARENT
        })
}

fn build_filmstrip(s: &AppState) -> El {
    let focused = s.pillarbox_focus == PillarboxFocusRegion::Filmstrip;
    let focus_alpha = s.keyboard_focus_alpha();
    let count = s.visible_indices.len();

    row()
        .key("filmstrip-shell")
        .w(FILMSTRIP_W)
        .h_full()
        .min_h(0.0)
        .fill(theme::bg_surface())
        .child(
            col()
                .grow(1.0)
                .h_full()
                .min_h(0.0)
                .child(focus_hairline("filmstrip-focus", focused, focus_alpha))
                .child(
                    el().key("filmstrip-panel")
                        .w_full()
                        .grow(1.0)
                        .min_h(0.0)
                        .px(9.0)
                        .py(6.0)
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
                        ),
                ),
        )
        .child(el().w(1.0).h_full().fill(theme::border_subtle()))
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
                theme::accent()
            } else {
                theme::border_subtle()
            },
        )
        .hover_border(if active {
            theme::accent_bright()
        } else {
            theme::border_strong()
        })
        .child(thumb);

    if item.is_rejected {
        frame = frame.child(
            el().size(16.0, 16.0)
                .radius(8.0)
                .absolute(FILMSTRIP_W - 42.0, 4.0)
                .center()
                .fill(theme::reject_red())
                .child(icons::svg(&icons::CLOSE, 10.0, theme::text_primary())),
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
        .cursor(Cursor::Pointer)
        .on_press(move |s: &mut AppState, tx: &mut Tx| {
            s.clear_keyboard_focus();
            s.step_to(vis_idx);
            if let Some(it) = s.current_item() {
                tx.scroll_center_in("filmstrip-panel", format!("fs-{}", it.media_key.as_str()));
            }
        })
        .child(frame)
}

fn build_canvas(s: &AppState, item: &MediaItem) -> El {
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

    // Asymmetric focus styling: intentionally ZERO focus border on the center image canvas.
    let mut viewport = el()
        .key("viewer-canvas")
        .grow(1.0)
        .h_full()
        .min_h(0.0)
        .clip_soft(0.0)
        .fill(theme::bg_canvas())
        .on_layout_bounds(|s: &mut AppState, rect, _bounds| {
            if rect[2] > 100.0 && rect[3] > 100.0 {
                s.zoom.canvas_w = rect[2];
                s.zoom.canvas_h = rect[3];
            }
        })
        .on_magnify(|s: &mut AppState, ev: rune::MagnifyEvent, _tx| {
            if ev.cancelled {
                return false;
            }
            let factor = 1.0 + ev.delta;
            s.zoom.zoom_at(factor, ev.x, ev.y);
            s.request_full_res_1to1_if_zoomed();
            true
        })
        .on_wheel(|s: &mut AppState, ev, _tx| {
            if ev.precise && !ev.mods.ctrl && !ev.mods.cmd && s.zoom.scale > 1.01 {
                s.zoom.pan_by(-ev.dx, -ev.dy);
                return true;
            }
            s.zoom.zoom_by_wheel(ev.dy, ev.precise, ev.x, ev.y);
            s.request_full_res_1to1_if_zoomed();
            true
        })
        .on_pointer_move(|s: &mut AppState, p| {
            if s.zoom.canvas_w > 0.0 && s.zoom.canvas_h > 0.0 {
                s.zoom.cursor_x = (p.x / s.zoom.canvas_w).clamp(0.0, 1.0);
                s.zoom.cursor_y = (p.y / s.zoom.canvas_h).clamp(0.0, 1.0);
            }
        })
        .on_drag(|s: &mut AppState, drag, _tx| {
            if drag.phase == Phase::Down {
                s.clear_keyboard_focus();
                if drag.clicks >= 2 {
                    s.zoom.reset();
                    return;
                }
                drag.data_xy = [s.zoom.pan_x, s.zoom.pan_y];
            } else if drag.phase == Phase::Move && s.zoom.scale > 1.01 {
                s.zoom.pan_x = drag.data_xy[0] + drag.dx;
                s.zoom.pan_y = drag.data_xy[1] + drag.dy;
                s.zoom.clamp_pan();
            }
        })
        .child(media_inner);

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

    let play_icon = if s.video.playing {
        &icons::PAUSE
    } else {
        &icons::PLAY
    };
    let mute_icon = if s.settings.muted {
        &icons::VOLUME_OFF
    } else {
        &icons::VOLUME_ON
    };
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
                .px(12.0)
                .gap(10.0)
                .items_center()
                .radius(10.0)
                .fill(theme::bg_hud_pill())
                .border(1.0, theme::border_strong())
                .child(
                    theme::interactive_surface(
                        el().key("btn-video-play")
                            .px(9.0)
                            .py(5.0)
                            .radius(6.0)
                            .fill(theme::bg_elevated())
                            .border(1.0, theme::border_subtle()),
                        theme::bg_hover(),
                        theme::bg_pressed(),
                    )
                    .on_press(|s: &mut AppState| {
                        s.clear_keyboard_focus();
                        s.toggle_video_play();
                    })
                    .child(
                        row()
                            .gap(5.0)
                            .items_center()
                            .child(icons::svg(play_icon, 13.0, theme::text_primary()))
                            .child(
                                text(if s.video.playing { "Pause" } else { "Play" })
                                    .font(theme::small_style())
                                    .color(theme::text_primary()),
                            ),
                    ),
                )
                .child(
                    el().key("video-scrub-track")
                        .grow(1.0)
                        .h(6.0)
                        .radius(3.0)
                        .cursor(Cursor::Pointer)
                        .fill(theme::border_strong())
                        .on_press(|s: &mut AppState, _tx: &mut Tx| {
                            s.clear_keyboard_focus();
                            s.seek_video_relative(5_000);
                        })
                        .child(
                            el().h_full()
                                .w(frac * 360.0)
                                .radius(3.0)
                                .fill(theme::accent_bright()),
                        ),
                )
                .child(
                    text(time_label)
                        .font(theme::small_style())
                        .color(theme::text_secondary()),
                )
                .child(
                    theme::interactive_surface(
                        el().key("btn-video-mute")
                            .px(8.0)
                            .py(5.0)
                            .radius(6.0)
                            .fill(theme::bg_elevated())
                            .border(1.0, theme::border_subtle()),
                        theme::bg_hover(),
                        theme::bg_pressed(),
                    )
                    .on_press(|s: &mut AppState| {
                        s.clear_keyboard_focus();
                        s.toggle_video_mute();
                    })
                    .child(
                        row()
                            .gap(5.0)
                            .items_center()
                            .child(icons::svg(mute_icon, 13.0, theme::text_secondary()))
                            .child(theme::keycap_inline("M")),
                    ),
                ),
        )
}

pub fn build_inspector(s: &AppState, item: &MediaItem) -> El {
    let focused = s.pillarbox_focus == PillarboxFocusRegion::Inspector;
    let focus_alpha = s.keyboard_focus_alpha();
    let dual = format_dual_time(
        item.captured_utc_ms,
        item.tz_offset_min,
        item.timestamp_source,
        s.settings.home_timezone.as_deref(),
    );

    let full_path = item.last_known_path.display().to_string();
    let copied = s.is_path_copied();

    let (dims_label, size_label) = match item.effective_dimensions() {
        Some((w, h)) => {
            let suffix = if item.media_type == MediaType::Video {
                if w.max(h) >= 3800 {
                    " (4K)".to_string()
                } else if w.max(h) >= 1900 {
                    " (1080p)".to_string()
                } else {
                    String::new()
                }
            } else {
                let mp = (w as f64 * h as f64) / 1_000_000.0;
                if mp >= 0.5 {
                    format!(" ({mp:.1} MP)")
                } else {
                    String::new()
                }
            };
            (format!("{w} × {h}{suffix}"), format_file_size(item.file_size))
        }
        None => ("—".to_string(), format_file_size(item.file_size)),
    };

    // Context header
    let header = row()
        .w_full()
        .items_center()
        .gap(8.0)
        .child(
            text(format!(
                "{} / {}",
                theme::format_thousands(s.active_index + 1),
                theme::format_thousands(s.visible_indices.len().max(1))
            ))
            .font(theme::small_style())
            .color(theme::text_primary())
            .selectable(true),
        )
        .child(el().grow(1.0))
        .child(
            text(s.filter.summary_label())
                .font(theme::micro_style())
                .color(theme::text_muted())
                .truncate()
                .shrink(),
        );

    // File block: wrapping filename click-to-copy full path with inline checkmark confirmation
    let copy_path_val = full_path.clone();
    let file_sec = col()
        .gap(6.0)
        .child(
            theme::interactive_subtle(
                el().key("insp-copy-path")
                    .w_full()
                    .px(4.0)
                    .py(3.0)
                    .radius(5.0),
            )
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                s.clear_keyboard_focus();
                tx.copy(&copy_path_val);
                s.copied_path_until = Some(s.clock_secs + 1.5);
            })
            .child(
                col()
                    .gap(4.0)
                    .child(
                        row()
                            .w_full()
                            .gap(6.0)
                            .items_start()
                            .child(
                                text(item.file_name().to_string())
                                    .font(theme::body_medium_style())
                                    .color(theme::text_primary())
                                    .grow(1.0)
                                    .shrink()
                                    .wrap_anywhere()
                                    .selectable(true),
                            )
                            .child(
                                el().px(5.0)
                                    .py(1.5)
                                    .radius(4.0)
                                    .fill(theme::bg_elevated())
                                    .child(
                                        text(item.format_badge())
                                            .font(theme::micro_style())
                                            .color(theme::text_secondary()),
                                    ),
                            ),
                    )
                    .child(
                        row()
                            .gap(5.0)
                            .items_center()
                            .child(icons::svg(
                                if copied { &icons::CHECK } else { &icons::COPY },
                                11.5,
                                if copied {
                                    theme::success_green()
                                } else {
                                    theme::text_muted()
                                },
                            ))
                            .child(
                                text(if copied {
                                    "Copied path".to_string()
                                } else {
                                    "Click to copy path".to_string()
                                })
                                .font(theme::micro_style())
                                .color(if copied {
                                    theme::success_green()
                                } else {
                                    theme::text_muted()
                                }),
                            ),
                    ),
            ),
        )
        .child(kv_row("Dimensions", dims_label, false))
        .child(kv_row("File size", size_label, false));

    // Fixed-slot Time & Location block (never jumps when missing metadata!)
    let secondary_time = match (dual.fallback_source.as_deref(), dual.home_line.as_deref()) {
        (Some(fb), _) => (fb.to_string(), theme::warn_amber()),
        (None, Some(home)) => (format!("Home: {home}"), theme::text_muted()),
        (None, None) => ("—".to_string(), theme::text_muted()),
    };
    let (loc_text, loc_color) = match item.location_label.as_deref() {
        Some(loc) if !loc.is_empty() => (loc.to_string(), theme::text_primary()),
        _ => ("No location".to_string(), theme::text_muted()),
    };

    let time_loc_sec = col()
        .gap(8.0)
        .child(
            row()
                .gap(8.0)
                .items_start()
                .child(el().pt(2.0).child(icons::svg(
                    &icons::CALENDAR,
                    14.0,
                    theme::text_muted(),
                )))
                .child(
                    col()
                        .gap(2.0)
                        .grow(1.0)
                        .min_w(0.0)
                        .child(
                            text(dual.local_line)
                                .font(theme::time_primary_style())
                                .color(theme::text_primary())
                                .selectable(true),
                        )
                        .child(
                            text(secondary_time.0)
                                .font(theme::small_style())
                                .color(secondary_time.1)
                                .truncate()
                                .selectable(true),
                        ),
                ),
        )
        .child(
            row()
                .gap(8.0)
                .items_center()
                .child(icons::svg(&icons::MAP_PIN, 14.0, theme::text_muted()))
                .child(
                    text(loc_text)
                        .font(theme::body_style())
                        .color(loc_color)
                        .grow(1.0)
                        .truncate()
                        .selectable(true),
                ),
        );

    // Interactive culling controls
    let key_clone = item.media_key.clone();
    let mut stars_row = row().gap(2.0).items_center();
    for star_val in 1..=5u8 {
        let filled = item.rating >= star_val;
        let k = key_clone.clone();
        stars_row = stars_row.child(
            theme::interactive_subtle(el().key(format!("insp-star-{star_val}")).px(3.0).py(2.0).radius(4.0))
                .on_press(move |s: &mut AppState| {
                    s.clear_keyboard_focus();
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
        .binding_for(KeyAction::ToggleReject)
        .keycap_parts()
        .join("+");
    let rot_cap = s
        .settings
        .binding_for(KeyAction::RotateCw)
        .keycap_parts()
        .join("+");

    let mut action_row = row()
        .gap(6.0)
        .items_center()
        .child(
            theme::interactive_surface(
                el().key("insp-reject")
                    .px(8.0)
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
                    ),
                if item.is_rejected {
                    theme::reject_soft()
                } else {
                    theme::bg_hover()
                },
                theme::bg_pressed(),
            )
            .on_press(move |s: &mut AppState| {
                s.clear_keyboard_focus();
                let cur = s
                    .item_by_key(&rej_key)
                    .map(|i| i.is_rejected)
                    .unwrap_or(false);
                s.apply_culling(&rej_key, CullingField::Rejected, (!cur) as i64);
            })
            .child(
                row()
                    .gap(4.0)
                    .items_center()
                    .child(icons::svg(
                        &icons::X_CIRCLE,
                        12.5,
                        if item.is_rejected {
                            theme::reject_red()
                        } else {
                            theme::text_secondary()
                        },
                    ))
                    .child(
                        text(if item.is_rejected { "Rejected" } else { "Reject" })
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
            theme::interactive_surface(
                el().key("insp-rotate")
                    .px(8.0)
                    .py(4.0)
                    .radius(5.0)
                    .fill(theme::bg_elevated())
                    .border(1.0, theme::border_subtle()),
                theme::bg_hover(),
                theme::bg_pressed(),
            )
            .on_press(move |s: &mut AppState| {
                s.clear_keyboard_focus();
                let cur = s
                    .item_by_key(&rot_key)
                    .map(|i| i.rotation_deg as i32)
                    .unwrap_or(0);
                s.apply_culling(&rot_key, CullingField::Rotation, ((cur + 90) % 360) as i64);
            })
            .child(
                row()
                    .gap(4.0)
                    .items_center()
                    .child(icons::svg(&icons::ROTATE_CW, 12.5, theme::text_secondary()))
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
            theme::interactive_surface(
                el().key("insp-reset-rotate")
                    .px(7.0)
                    .py(4.0)
                    .radius(5.0)
                    .fill(theme::bg_elevated())
                    .border(1.0, theme::border_subtle()),
                theme::bg_hover(),
                theme::bg_pressed(),
            )
            .on_press(|s: &mut AppState| {
                s.clear_keyboard_focus();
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
        .gap(7.0)
        .child(
            row()
                .gap(8.0)
                .items_center()
                .child(stars_row)
                .child(el().grow(1.0))
                .child(
                    theme::interactive_surface(
                        el().key("insp-fav")
                            .px(8.0)
                            .py(3.5)
                            .radius(5.0)
                            .fill(if item.is_favorite {
                                theme::bg_active()
                            } else {
                                theme::bg_elevated()
                            })
                            .border(1.0, theme::border_subtle()),
                        theme::bg_hover(),
                        theme::bg_pressed(),
                    )
                    .on_press(move |s: &mut AppState| {
                        s.clear_keyboard_focus();
                        let cur = s
                            .item_by_key(&fav_key)
                            .map(|i| i.is_favorite)
                            .unwrap_or(false);
                        s.apply_culling(&fav_key, CullingField::Favorite, (!cur) as i64);
                    })
                    .child(
                        row()
                            .gap(4.0)
                            .items_center()
                            .child(icons::svg(
                                &icons::HEART,
                                12.5,
                                if item.is_favorite {
                                    theme::heart_coral()
                                } else {
                                    theme::text_secondary()
                                },
                            ))
                            .child(
                                text("Fav")
                                    .font(theme::small_style())
                                    .color(if item.is_favorite {
                                        theme::heart_coral()
                                    } else {
                                        theme::text_secondary()
                                    }),
                            ),
                    ),
                ),
        )
        .child(action_row);

    // Camera / Video vertical key-value list with fixed slots (no layout jump across items)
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
    let (cam_text, cam_col) = if cam.is_empty() {
        ("Unknown camera".to_string(), theme::text_muted())
    } else {
        (cam, theme::text_primary())
    };
    let cam_icon = if item.media_type == MediaType::Video {
        &icons::VIDEO
    } else {
        &icons::CAMERA
    };

    let ex = &item.exif_summary;
    let mut tech_sec = col().gap(6.0).child(
        row()
            .gap(7.0)
            .items_center()
            .child(icons::svg(cam_icon, 14.0, theme::text_muted()))
            .child(
                text(cam_text)
                    .font(theme::body_medium_style())
                    .color(cam_col)
                    .grow(1.0)
                    .truncate()
                    .selectable(true),
            ),
    );

    if item.media_type == MediaType::Video {
        let dur = item.format_duration().unwrap_or_else(|| "—".to_string());
        let fps = ex
            .fps
            .map(|f| format!("{f:.0} fps"))
            .unwrap_or_else(|| "—".to_string());
        let codec = ex.video_codec.clone().unwrap_or_else(|| "—".to_string());
        let dr = ex
            .hdr_transfer
            .map(|h| h.label().to_string())
            .unwrap_or_else(|| "SDR".to_string());
        tech_sec = tech_sec
            .child(kv_row("Duration", dur, ex.duration_ms.is_none()))
            .child(kv_row("Frame rate", fps, ex.fps.is_none()))
            .child(kv_row("Codec", codec, ex.video_codec.is_none()))
            .child(kv_row("Dynamic range", dr, ex.hdr_transfer.is_none()));
    } else {
        let lens = ex
            .focal_length_mm
            .map(|fl| format!("{fl:.0} mm"))
            .unwrap_or_else(|| "—".to_string());
        let ap = ex
            .aperture_f
            .map(|a| format!("f/{a:.1}"))
            .unwrap_or_else(|| "—".to_string());
        let sh = ex.shutter_speed.clone().unwrap_or_else(|| "—".to_string());
        let iso = ex
            .iso
            .map(|i| format!("ISO {i}"))
            .unwrap_or_else(|| "—".to_string());
        let cs = ex.color_space.clone().unwrap_or_else(|| "—".to_string());
        tech_sec = tech_sec
            .child(kv_row("Focal length", lens, ex.focal_length_mm.is_none()))
            .child(kv_row("Aperture", ap, ex.aperture_f.is_none()))
            .child(kv_row("Shutter", sh, ex.shutter_speed.is_none()))
            .child(kv_row("ISO", iso, ex.iso.is_none()))
            .child(kv_row("Color", cs, ex.color_space.is_none()));
    }

    let footer = row()
        .w_full()
        .pt(10.0)
        .gap(8.0)
        .items_center()
        .child(
            theme::interactive_surface(
                el().key("insp-shortcuts-btn")
                    .px(8.0)
                    .py(4.0)
                    .radius(5.0)
                    .fill(theme::bg_elevated())
                    .border(1.0, theme::border_subtle()),
                theme::bg_hover(),
                theme::bg_pressed(),
            )
            .on_press(|s: &mut AppState| {
                s.clear_keyboard_focus();
                s.shortcuts_search.clear();
                s.modal = Modal::Shortcuts;
            })
            .child(
                row()
                    .gap(5.0)
                    .items_center()
                    .child(icons::svg(&icons::KEYBOARD, 12.5, theme::text_secondary()))
                    .child(
                        text("Shortcuts")
                            .font(theme::small_style())
                            .color(theme::text_secondary()),
                    )
                    .child(theme::keycap_inline("?")),
            ),
        )
        .child(el().grow(1.0))
        .child(
            theme::interactive_surface(
                el().key("insp-settings-btn")
                    .px(8.0)
                    .py(4.0)
                    .radius(5.0)
                    .fill(theme::bg_elevated())
                    .border(1.0, theme::border_subtle()),
                theme::bg_hover(),
                theme::bg_pressed(),
            )
            .on_press(|s: &mut AppState| {
                s.clear_keyboard_focus();
                s.modal = Modal::Settings;
            })
            .child(
                row()
                    .gap(5.0)
                    .items_center()
                    .child(icons::svg(&icons::SETTINGS, 12.5, theme::text_secondary()))
                    .child(
                        text("Settings")
                            .font(theme::small_style())
                            .color(theme::text_secondary()),
                    ),
            ),
        );

    let body = col()
        .gap(12.0)
        .grow(1.0)
        .selection_group(true)
        .child(header)
        .child(hairline())
        .child(file_sec)
        .child(hairline())
        .child(time_loc_sec)
        .child(hairline())
        .child(culling_sec)
        .child(hairline())
        .child(tech_sec);

    row()
        .key("inspector-panel")
        .w(INSPECTOR_W)
        .h_full()
        .min_h(0.0)
        .fill(theme::bg_surface())
        .child(el().w(1.0).h_full().fill(theme::border_subtle()))
        .child(
            col()
                .grow(1.0)
                .h_full()
                .min_h(0.0)
                .child(focus_hairline("inspector-focus", focused, focus_alpha))
                .child(
                    col()
                        .grow(1.0)
                        .min_h(0.0)
                        .px(14.0)
                        .py(12.0)
                        .child(
                            col()
                                .grow(1.0)
                                .min_h(0.0)
                                .scroll(rune::ScrollSpec::default())
                                .child(body),
                        )
                        .child(hairline())
                        .child(footer),
                ),
        )
}

fn hairline() -> El {
    el().w_full().h(1.0).fill(theme::border_subtle())
}

fn kv_row(label: &'static str, value: String, muted: bool) -> El {
    row()
        .w_full()
        .items_center()
        .gap(8.0)
        .child(
            text(label)
                .font(theme::small_style())
                .color(theme::text_muted())
                .w(96.0),
        )
        .child(
            text(value)
                .font(theme::small_style())
                .color(if muted {
                    theme::text_muted()
                } else {
                    theme::text_secondary()
                })
                .grow(1.0)
                .truncate()
                .selectable(true),
        )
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
            theme::interactive_surface(
                el().px(14.0)
                    .py(7.0)
                    .radius(6.0)
                    .fill(theme::accent())
                    .border(1.0, theme::accent_bright()),
                theme::accent_hover(),
                theme::accent_hover(),
            )
            .on_press(|s: &mut AppState| s.clear_filters())
            .child(
                text("Clear Filters (Alt+0)")
                    .font(theme::small_style())
                    .color(theme::text_primary()),
            ),
        )
}

fn fmt_ms(ms: u64) -> String {
    let secs = ms / 1000;
    format!("{}:{:02}", secs / 60, secs % 60)
}
