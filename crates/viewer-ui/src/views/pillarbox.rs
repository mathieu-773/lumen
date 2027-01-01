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
const INSPECTOR_W: f32 = 316.0;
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

fn focus_border(active: bool, alpha: f32) -> (f32, Color) {
    if active && alpha > 0.01 {
        (1.5, theme::border_focus_alpha(alpha))
    } else {
        (1.5, Color::TRANSPARENT)
    }
}

fn build_filmstrip(s: &AppState) -> El {
    let focused = s.pillarbox_focus == PillarboxFocusRegion::Filmstrip;
    let focus_alpha = s.keyboard_focus_alpha();
    let (fb_w, fb_col) = focus_border(focused, focus_alpha);
    let count = s.visible_indices.len();

    row()
        .key("filmstrip-shell")
        .w(FILMSTRIP_W)
        .h_full()
        .min_h(0.0)
        .fill(theme::bg_surface())
        .border(fb_w, fb_col)
        .child(
            el().key("filmstrip-panel")
                .grow(1.0)
                .h_full()
                .min_h(0.0)
                .px(9.0)
                .py(6.0)
                .scroll(rune::ScrollSpec::default())
                .on_scroll_offset_state(|s: &mut AppState, pos: rune::ScrollPos, tx: &mut Tx| {
                    if s.pending_filmstrip_center {
                        if let Some(it) = s.current_item() {
                            let key = format!("fs-{}", it.media_key.as_str());
                            if s.pending_filmstrip_instant {
                                tx.scroll_center_in_instant("filmstrip-panel", key);
                            } else {
                                tx.scroll_center_in("filmstrip-panel", key);
                            }
                        }
                        s.pending_filmstrip_center = false;
                        s.pending_filmstrip_instant = false;
                        s.last_filmstrip_thumb_sig = None;
                        s.request_filmstrip_thumbnails();
                        tx.live_only();
                        return;
                    }
                    let view_h = pos.viewport[1].max(600.0);
                    let first =
                        ((pos.offset[1].max(0.0) / FILM_ROW_H).floor() as usize).saturating_sub(6);
                    let last = (((pos.offset[1].max(0.0) + view_h) / FILM_ROW_H).ceil() as usize
                        + 8)
                        .min(s.visible_indices.len());
                    s.request_filmstrip_thumbnails_range(first, last);
                    tx.live_only();
                })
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
            let mut img = el()
                .key("fs-media")
                .w_full()
                .h_full()
                .pixels_fit(px, SurfaceFit::Fill);
            let rot_delta = (item.rotation_deg as i32 - baked_rot as i32).rem_euclid(360);
            if rot_delta != 0 {
                img = img.rotate((rot_delta as f32).to_radians());
            }
            img
        }
        None => el()
            .key("fs-media")
            .w_full()
            .h_full()
            .fill(theme::bg_skeleton()),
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
                        .font(theme::caption_style())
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

fn build_video_element(
    s: &AppState,
    item: &MediaItem,
    scale: f32,
    pan_x: f32,
    pan_y: f32,
    key: &'static str,
) -> Option<El> {
    let (vk, player) = s.video_player.as_ref()?;
    if vk != &item.media_key {
        return None;
    }
    let meta_rot = item.exif_summary.video_rotation_deg.unwrap_or(0);
    // Rune's Linux GStreamer backend passes Orient::UP, so apply stream rotation + user rotation.
    let mut rot_deg = (meta_rot + item.rotation_deg) % 360;
    if let (Some((nw, nh)), Some((iw, ih))) = (player.natural_size(), item.effective_dimensions()) {
        // If GStreamer already reported rotated dimensions matching the item's upright dims, avoid double-rotating.
        let natural_landscape = nw >= nh;
        let item_landscape = iw >= ih;
        if meta_rot % 180 == 90 && natural_landscape == item_landscape {
            rot_deg = item.rotation_deg % 360;
        }
    }
    let mut vid = el()
        .key(key)
        .video(player, SurfaceFit::Fit)
        .scale(scale)
        .scale_motion(zoom_spring())
        .offset(pan_x, pan_y)
        .offset_motion(zoom_spring());
    if rot_deg % 180 == 90 {
        let box_w = s.zoom.canvas_h.max(200.0);
        let box_h = s.zoom.canvas_w.max(200.0);
        vid = vid
            .w(box_w)
            .h(box_h)
            .rotate((rot_deg as f32).to_radians());
        return Some(el().w_full().h_full().center().child(vid));
    }
    vid = vid.w_full().h_full();
    if rot_deg != 0 {
        vid = vid.rotate((rot_deg as f32).to_radians());
    }
    Some(vid)
}

/// Critically damped spring shared by both `scale_motion` and `offset_motion` so zooming
/// around the cursor stays strictly anchored with zero left-right phase skew.
pub(crate) fn zoom_spring() -> rune::Anim {
    rune::Anim::new(rune::Curve::Spring(rune::Spring::new(0.16, 0.0)))
}

fn build_canvas(s: &AppState, item: &MediaItem) -> El {
    let scale = s.zoom.effective_scale_for(Some(item));
    let (pan_x, pan_y) = s.zoom.effective_pan_for(item.aspect_ratio(), scale);
    let [ix, iy, iw, ih] =
        crate::state::fitted_image_rect(s.zoom.canvas_w, s.zoom.canvas_h, item.aspect_ratio());
    let _ = ih;

    let media_inner = if item.media_type == MediaType::Video {
        if let Some(vid) = build_video_element(s, item, scale, pan_x, pan_y, "viewer-video") {
            vid
        } else if let Some((px, baked_rot)) = s.full_for(item) {
            let mut m = el()
                .key("viewer-image")
                .w_full()
                .h_full()
                .pixels_fit(px, SurfaceFit::Fit)
                .scale(scale)
                .scale_motion(zoom_spring())
                .offset(pan_x, pan_y)
                .offset_motion(zoom_spring());
            let rot_delta = s.visual_rotation_for(item) - baked_rot as f32;
            if rot_delta.abs() > 0.01 {
                m = m.rotate(rot_delta.to_radians());
            }
            m
        } else {
            el().key("viewer-loading")
                .w_full()
                .h_full()
                .center()
                .child(
                    text("Loading video…")
                        .font(theme::body_style())
                        .color(theme::text_muted()),
                )
        }
    } else {
        match s.full_for(item) {
            Some((px, baked_rot)) => {
                let mut m = el()
                    .key("viewer-image")
                    .w_full()
                    .h_full()
                    .pixels_fit(px, SurfaceFit::Fit)
                    .scale(scale)
                    .scale_motion(zoom_spring())
                    .offset(pan_x, pan_y)
                    .offset_motion(zoom_spring());
                let rot_delta = s.visual_rotation_for(item) - baked_rot as f32;
                if rot_delta.abs() > 0.01 {
                    m = m.rotate(rot_delta.to_radians());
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
        }
    };

    let canvas_cursor = if s.zoom.dragging {
        Cursor::Grabbing
    } else if scale > 1.01 {
        Cursor::Grab
    } else {
        Cursor::Default
    };

    // Asymmetric focus styling: intentionally ZERO focus border on the center image canvas.
    let mut viewport = el()
        .key("viewer-canvas")
        .grow(1.0)
        .h_full()
        .min_h(0.0)
        .clip_soft(0.0)
        .cursor(canvas_cursor)
        .fill(theme::bg_canvas())
        .on_layout_bounds_tx(|s: &mut AppState, rect, _bounds, tx: &mut Tx| {
            if rect[2] > 100.0 && rect[3] > 100.0 {
                if (s.zoom.canvas_w - rect[2]).abs() > 1.0
                    || (s.zoom.canvas_h - rect[3]).abs() > 1.0
                {
                    s.zoom.canvas_w = rect[2];
                    s.zoom.canvas_h = rect[3];
                    return;
                }
            }
            tx.live_only();
        })
        .on_hover_change(|s: &mut AppState, hovered: bool, tx: &mut Tx| {
            s.zoom.pointer_in_canvas = hovered;
            if !hovered && s.zoom.loupe_active {
                tx.instant();
            }
        })
        .on_magnify(|s: &mut AppState, ev: rune::MagnifyEvent, tx: &mut Tx| {
            if ev.cancelled {
                return false;
            }
            s.zoom.content_aspect = s
                .current_item()
                .map(|i| i.aspect_ratio())
                .unwrap_or(4.0 / 3.0);
            let factor = 1.0 + ev.delta;
            s.zoom.zoom_at(factor, ev.x, ev.y);
            s.request_full_res_1to1_if_zoomed();
            tx.instant();
            true
        })
        .on_wheel(|s: &mut AppState, ev, tx: &mut Tx| {
            s.zoom.content_aspect = s
                .current_item()
                .map(|i| i.aspect_ratio())
                .unwrap_or(4.0 / 3.0);
            if ev.precise && !ev.mods.ctrl && !ev.mods.cmd && s.zoom.scale > 1.01 {
                s.zoom.pan_by(-ev.dx, -ev.dy);
                tx.instant();
                return true;
            }
            s.zoom.zoom_by_wheel(ev.dy, ev.precise, ev.x, ev.y);
            s.request_full_res_1to1_if_zoomed();
            if ev.precise {
                tx.instant();
            }
            true
        })
        .on_pointer_move_local(|s: &mut AppState, ev: rune::PointerEvent, tx: &mut Tx| {
            if ev.w > 1.0 && ev.h > 1.0 {
                s.zoom.canvas_w = ev.w;
                s.zoom.canvas_h = ev.h;
                let moved = (ev.x - s.zoom.pointer_x).hypot(ev.y - s.zoom.pointer_y);
                s.zoom.pointer_x = ev.x;
                s.zoom.pointer_y = ev.y;
                s.zoom.pointer_in_canvas = true;
                s.zoom.cursor_x = (ev.x / ev.w).clamp(0.0, 1.0);
                s.zoom.cursor_y = (ev.y / ev.h).clamp(0.0, 1.0);
                if !s.zoom.loupe_active || moved < 1.0 {
                    tx.live_only();
                } else if s.clock_secs - s.zoom.loupe_started_at >= 0.18 {
                    tx.instant();
                }
            }
        })
        .on_drag(|s: &mut AppState, drag, tx: &mut Tx| match drag.phase {
            Phase::Down => {
                s.clear_keyboard_focus();
                s.zoom.stop_coast();
                s.zoom.content_aspect = s
                    .current_item()
                    .map(|i| i.aspect_ratio())
                    .unwrap_or(4.0 / 3.0);
                if drag.clicks >= 2 {
                    s.zoom.reset();
                    return;
                }
                drag.data_xy = [s.zoom.pan_x, s.zoom.pan_y];
                if s.zoom.scale > 1.01 {
                    s.zoom.dragging = true;
                    tx.instant();
                }
            }
            Phase::Move => {
                if s.zoom.scale > 1.01 {
                    s.zoom.stop_coast();
                    s.zoom.content_aspect = s
                        .current_item()
                        .map(|i| i.aspect_ratio())
                        .unwrap_or(4.0 / 3.0);
                    s.zoom.pan_x = drag.data_xy[0] + drag.dx;
                    s.zoom.pan_y = drag.data_xy[1] + drag.dy;
                    s.zoom.clamp_pan();
                    tx.instant();
                }
            }
            Phase::Up => {
                if drag.cancelled {
                    s.zoom.dragging = false;
                    s.zoom.stop_coast();
                } else if s.zoom.start_coast(drag.velocity, s.clock_secs) {
                    tx.wake_after(std::time::Duration::from_millis(8));
                }
                tx.instant();
            }
        })
        .child(media_inner);

    if let Some(ref err_msg) = s.video_last_failed {
        if item.media_type == MediaType::Video {
            viewport = viewport.child(
                row()
                    .w_full()
                    .absolute(0.0, 18.0)
                    .justify_center()
                    .px(24.0)
                    .child(
                        el().key("video-error-banner")
                            .px(12.0)
                            .py(7.0)
                            .radius(8.0)
                            .fill(theme::reject_soft())
                            .border(1.0, theme::reject_red())
                            .child(
                                text(format!("Video playback unavailable: {err_msg}"))
                                    .font(theme::small_style())
                                    .color(theme::text_primary()),
                            ),
                    ),
            );
        }
    }

    if item.is_rejected {
        let badge_sz = 22.0f32;
        let bx = (ix + iw - badge_sz - 12.0)
            .clamp(12.0, (s.zoom.canvas_w - badge_sz - 12.0).max(12.0));
        let by = (iy + 12.0).clamp(12.0, (s.zoom.canvas_h - badge_sz - 12.0).max(12.0));
        viewport = viewport.child(
            el().key("viewer-rejected-badge")
                .size(badge_sz, badge_sz)
                .radius(badge_sz * 0.5)
                .absolute(bx, by)
                .center()
                .fill(theme::reject_red())
                .border(1.0, Color::srgba_u8(255, 255, 255, 72))
                .child(icons::svg(&icons::CLOSE, 12.0, theme::text_primary())),
        );
    }

    let video_loading = item.media_type == MediaType::Video
        && s.video_player
            .as_ref()
            .is_some_and(|(vk, p)| vk == &item.media_key && matches!(p.state(), rune::PlayerState::Loading));
    let show_loading =
        s.loading_full_key.as_ref() == Some(&item.media_key) || s.loading_1to1 || video_loading;
    if show_loading {
        let lbl = if s.loading_1to1 {
            "Loading 1:1…"
        } else {
            "Loading…"
        };
        let pad_r = if item.is_rejected && (ix + iw) > s.zoom.canvas_w - 130.0 && iy < 44.0 {
            46.0
        } else {
            14.0
        };
        viewport = viewport.child(
            row()
                .w_full()
                .absolute(0.0, 14.0)
                .justify_end()
                .pr(pad_r)
                .pl(14.0)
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
            format!("1:1 LOUPE ({:.1}× · release z)", scale)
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
    let dur_secs = {
        let live = s.video_duration_secs();
        if live > 0.0 {
            live
        } else {
            item.exif_summary.duration_ms.unwrap_or(1_000) as f64 / 1000.0
        }
    }
    .max(0.001);
    let cur_secs = s.video_current_secs().clamp(0.0, dur_secs);
    let frac = (cur_secs / dur_secs).clamp(0.0, 1.0) as f32;
    let is_playing = s.video_is_playing();

    let play_icon = if is_playing {
        &icons::PAUSE
    } else {
        &icons::PLAY
    };
    let mute_icon = if s.settings.muted {
        &icons::VOLUME_OFF
    } else {
        &icons::VOLUME_ON
    };
    let time_label = format!(
        "{} / {}",
        fmt_ms((cur_secs * 1000.0).round() as u64),
        fmt_ms((dur_secs * 1000.0).round() as u64)
    );

    const KNOB: f32 = 14.0;
    const TRACK_H: f32 = 4.0;
    let track_w = s.video_scrub_track_w.max(80.0);
    let knob_cx = KNOB * 0.5 + frac * (track_w - KNOB).max(0.0);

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
                .h(44.0)
                .px(12.0)
                .gap(10.0)
                .items_center()
                .radius(10.0)
                .fill(theme::bg_hud_pill())
                .border(1.0, theme::border_strong())
                .child(
                    theme::interactive_surface(
                        el().key("btn-video-play")
                            .w(72.0)
                            .py(5.0)
                            .radius(6.0)
                            .fill(theme::bg_elevated())
                            .border(1.0, theme::border_subtle())
                            .frame_motion(rune::Anim::INSTANT),
                        theme::bg_hover(),
                        theme::bg_pressed(),
                    )
                    .on_press(|s: &mut AppState| {
                        s.clear_keyboard_focus();
                        s.toggle_video_play();
                    })
                    .child(
                        row()
                            .w_full()
                            .gap(5.0)
                            .items_center()
                            .justify_center()
                            .child(icons::svg(play_icon, 13.0, theme::text_primary()))
                            .child(
                                text(if is_playing { "Pause" } else { "Play" })
                                    .font(theme::small_style())
                                    .color(theme::text_primary()),
                            ),
                    ),
                )
                .child(
                    el().key("video-scrub-track")
                        .grow(1.0)
                        .h(24.0)
                        .cursor(Cursor::Pointer)
                        .on_layout_bounds_tx(|s: &mut AppState, rect, _bounds, tx: &mut Tx| {
                            if rect[2] > 40.0 && (s.video_scrub_track_w - rect[2]).abs() > 1.0 {
                                s.video_scrub_track_w = rect[2];
                            } else {
                                tx.live_only();
                            }
                        })
                        .on_drag(|s: &mut AppState, drag: &mut rune::Drag, tx: &mut Tx| {
                            let w = drag.w.max(1.0);
                            if (s.video_scrub_track_w - w).abs() > 1.0 {
                                s.video_scrub_track_w = w;
                            }
                            let f = ((drag.x - KNOB * 0.5) / (w - KNOB).max(1.0)).clamp(0.0, 1.0)
                                as f64;
                            let dur = s.video_duration_secs().max(0.001);
                            let target = f * dur;
                            match drag.phase {
                                Phase::Down | Phase::Move => {
                                    s.clear_keyboard_focus();
                                    s.video_scrub_target = Some(target);
                                    s.seek_video_to(target, true);
                                    tx.instant();
                                }
                                Phase::Up => {
                                    s.video_scrub_target = None;
                                    s.seek_video_to(target, false);
                                }
                            }
                        })
                        .child(
                            el().w_full()
                                .h(TRACK_H)
                                .radius(TRACK_H * 0.5)
                                .absolute(0.0, (24.0 - TRACK_H) * 0.5)
                                .fill(theme::border_strong()),
                        )
                        .child(
                            el().w(knob_cx.clamp(0.0, track_w))
                                .h(TRACK_H)
                                .radius(TRACK_H * 0.5)
                                .absolute(0.0, (24.0 - TRACK_H) * 0.5)
                                .fill(theme::accent_bright()),
                        )
                        .child(
                            el().key("video-scrub-knob")
                                .size(KNOB, KNOB)
                                .radius(KNOB * 0.5)
                                .absolute((knob_cx - KNOB * 0.5).clamp(0.0, (track_w - KNOB).max(0.0)), (24.0 - KNOB) * 0.5)
                                .fill(theme::text_primary())
                                .border(1.5, theme::accent()),
                        ),
                )
                .child(
                    text(time_label)
                        .min_w(88.0)
                        .font(theme::small_style())
                        .color(theme::text_secondary())
                        .frame_motion(rune::Anim::INSTANT),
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
    let (fb_w, fb_col) = focus_border(focused, focus_alpha);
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
                .font(theme::small_style())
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
                                    .font(theme::inspector_primary_style())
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
                                            .font(theme::caption_style())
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
                                .font(theme::small_style())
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

    // Fixed-slot Time and Location sections (separated by hairline; never jumps when missing metadata)
    let secondary_time = match (dual.fallback_source.as_deref(), dual.home_line.as_deref()) {
        (Some(fb), _) => (fb.to_string(), theme::warn_amber()),
        (None, Some(home)) => (format!("Home: {home}"), theme::text_muted()),
        (None, None) => ("—".to_string(), theme::text_muted()),
    };
    let (loc_text, loc_color) = match item.location_label.as_deref() {
        Some(loc) if !loc.is_empty() => (loc.to_string(), theme::text_primary()),
        _ => ("No location".to_string(), theme::text_muted()),
    };

    let time_sec = row()
        .gap(8.0)
        .items_start()
        .child(el().pt(2.0).child(icons::svg(
            &icons::CALENDAR,
            13.5,
            theme::text_muted(),
        )))
        .child(
            col()
                .gap(2.0)
                .grow(1.0)
                .min_w(0.0)
                .child(
                    text(dual.local_line)
                        .font(theme::inspector_primary_style())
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
        );

    let loc_sec = row()
        .gap(8.0)
        .items_center()
        .child(icons::svg(&icons::MAP_PIN, 13.5, theme::text_muted()))
        .child(
            text(loc_text)
                .font(theme::inspector_primary_style())
                .color(loc_color)
                .grow(1.0)
                .truncate()
                .selectable(true),
        );

    // Interactive culling controls: Stars + optional Reset on Row 1; Fav + Reject + Rotate on Row 2.
    let key_clone = item.media_key.clone();
    let mut stars_row = row().gap(2.0).items_center();
    for star_val in 1..=5u8 {
        let filled = item.rating >= star_val;
        let k = key_clone.clone();
        stars_row = stars_row.child(
            theme::interactive_subtle(
                el().key(format!("insp-star-{star_val}"))
                    .px(3.0)
                    .py(2.0)
                    .radius(4.0),
            )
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

    // Interactive culling controls:
    // Row 1: Stars (no count) + Favorite (written out)
    // Row 2: Equal-height, full-width Reject / Rotate (split with Reset when rotated) / Refocus
    let row1 = row().w_full().gap(8.0).items_center().child(stars_row).child(el().grow(1.0));

    let fav_key = item.media_key.clone();
    let rej_key = item.media_key.clone();
    let refocus_key = item.media_key.clone();
    let rot_key = item.media_key.clone();
    let reset_key = item.media_key.clone();
    let fav_cap = s
        .settings
        .binding_for(KeyAction::ToggleFavorite)
        .keycap_parts()
        .join("+");
    let rej_cap = s
        .settings
        .binding_for(KeyAction::ToggleReject)
        .keycap_parts()
        .join("+");
    let refocus_cap = s
        .settings
        .binding_for(KeyAction::ToggleRefocus)
        .keycap_parts()
        .join("+");
    let rot_cap = s
        .settings
        .binding_for(KeyAction::RotateCw)
        .keycap_parts()
        .join("+");

    let fav_btn = theme::interactive_surface(
        el().key("insp-fav")
            .h(28.0)
            .px(10.0)
            .radius(6.0)
            .fill(if item.is_favorite {
                Color::srgba_u8(242, 92, 120, 42)
            } else {
                theme::bg_elevated()
            })
            .border(
                1.0,
                if item.is_favorite {
                    theme::heart_coral()
                } else {
                    theme::border_subtle()
                },
            ),
        if item.is_favorite {
            Color::srgba_u8(242, 92, 120, 56)
        } else {
            theme::bg_hover()
        },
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
            .h_full()
            .gap(5.0)
            .items_center()
            .child(icons::svg(
                if item.is_favorite {
                    &icons::HEART_FILLED
                } else {
                    &icons::HEART
                },
                12.5,
                if item.is_favorite {
                    theme::heart_coral()
                } else {
                    theme::text_secondary()
                },
            ))
            .child(
                text("Favorite")
                    .font(theme::small_style())
                    .color(if item.is_favorite {
                        theme::heart_coral()
                    } else {
                        theme::text_secondary()
                    }),
            )
            .child(theme::keycap_inline(&fav_cap)),
    );

    let row1 = row1.child(fav_btn);

    let rej_btn = theme::interactive_surface(
        el().key("insp-reject")
            .grow(1.0)
            .h(32.0)
            .px(8.0)
            .radius(6.0)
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
            .w_full()
            .h_full()
            .gap(4.0)
            .items_center()
            .justify_center()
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
    );

    let refocus_amber = Color::srgba_u8(245, 178, 66, 255);
    let refocus_btn = theme::interactive_surface(
        el().key("insp-refocus")
            .grow(1.0)
            .h(32.0)
            .px(8.0)
            .radius(6.0)
            .fill(if item.needs_refocus {
                Color::srgba_u8(245, 178, 66, 40)
            } else {
                theme::bg_elevated()
            })
            .border(
                1.0,
                if item.needs_refocus {
                    refocus_amber
                } else {
                    theme::border_subtle()
                },
            ),
        if item.needs_refocus {
            Color::srgba_u8(245, 178, 66, 56)
        } else {
            theme::bg_hover()
        },
        theme::bg_pressed(),
    )
    .on_press(move |s: &mut AppState| {
        s.clear_keyboard_focus();
        let cur = s
            .item_by_key(&refocus_key)
            .map(|i| i.needs_refocus)
            .unwrap_or(false);
        s.apply_culling(&refocus_key, CullingField::NeedsRefocus, (!cur) as i64);
    })
    .child(
        row()
            .w_full()
            .h_full()
            .gap(4.0)
            .items_center()
            .justify_center()
            .child(icons::svg(
                &icons::FOCUS_OFF,
                12.5,
                if item.needs_refocus {
                    refocus_amber
                } else {
                    theme::text_secondary()
                },
            ))
            .child(
                text("Refocus")
                    .font(theme::small_style())
                    .color(if item.needs_refocus {
                        refocus_amber
                    } else {
                        theme::text_secondary()
                    }),
            )
            .child(theme::keycap_inline(&refocus_cap)),
    );

    let rot_btn = if item.rotation_deg > 0 {
        row()
            .key("insp-rotate-split")
            .grow(1.0)
            .h(32.0)
            .radius(6.0)
            .fill(theme::bg_elevated())
            .border(1.0, theme::border_subtle())
            .items_center()
            .child(
                theme::interactive_subtle(
                    el().key("insp-rotate")
                        .grow(1.0)
                        .h_full()
                        .px(6.0)
                        .radius(5.0),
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
                        .w_full()
                        .h_full()
                        .gap(3.0)
                        .items_center()
                        .justify_center()
                        .child(icons::svg(&icons::ROTATE_CW, 12.0, theme::text_secondary()))
                        .child(
                            text(format!("{}°", item.rotation_deg))
                                .font(theme::small_style())
                                .color(theme::text_secondary()),
                        ),
                ),
            )
            .child(el().w(1.0).h(18.0).fill(Color::srgba_u8(255, 255, 255, 42)))
            .child(
                theme::interactive_subtle(
                    el().key("insp-reset-rotate")
                        .w(28.0)
                        .h_full()
                        .radius(5.0)
                        .center(),
                )
                .on_press(move |s: &mut AppState| {
                    s.clear_keyboard_focus();
                    s.apply_culling(&reset_key, CullingField::Rotation, 0);
                })
                .child(icons::svg(&icons::REFRESH, 12.5, theme::accent_bright())),
            )
    } else {
        theme::interactive_surface(
            el().key("insp-rotate")
                .grow(1.0)
                .h(32.0)
                .px(8.0)
                .radius(6.0)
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
                .w_full()
                .h_full()
                .gap(4.0)
                .items_center()
                .justify_center()
                .child(icons::svg(&icons::ROTATE_CW, 12.5, theme::text_secondary()))
                .child(
                    text("Rotate")
                        .font(theme::small_style())
                        .color(theme::text_secondary()),
                )
                .child(theme::keycap_inline(&rot_cap)),
        )
    };

    let action_row = row()
        .w_full()
        .gap(6.0)
        .items_center()
        .child(rej_btn)
        .child(rot_btn)
        .child(refocus_btn);

    let culling_sec = col().gap(8.0).child(row1).child(action_row);

    // Camera / Video vertical key-value list with fixed slots (no layout jump across items)
    let (cam_text, cam_col) = match item.camera_display_name() {
        Some(cam) => (cam, theme::text_primary()),
        None => ("Unknown camera".to_string(), theme::text_muted()),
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
                    .font(theme::inspector_primary_style())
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
        tech_sec = tech_sec
            .child(kv_row("Focal length", lens, ex.focal_length_mm.is_none()))
            .child(kv_row("Aperture", ap, ex.aperture_f.is_none()))
            .child(kv_row("Shutter", sh, ex.shutter_speed.is_none()))
            .child(kv_row("ISO", iso, ex.iso.is_none()));
        if let Some(ref cs) = ex.color_space {
            tech_sec = tech_sec.child(kv_row("Color", cs.clone(), false));
        }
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
            .on_press(|s: &mut AppState, tx: &mut Tx| {
                s.clear_keyboard_focus();
                s.shortcuts_search.clear();
                s.modal = Modal::Shortcuts;
                tx.focus_when_shown("shortcuts-search", false);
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

    let mut body = col()
        .w_full()
        .min_w(0.0)
        .gap(12.0)
        .grow(1.0)
        .selection_group(true)
        .child(header)
        .child(hairline())
        .child(file_sec)
        .child(hairline())
        .child(time_sec)
        .child(hairline())
        .child(loc_sec)
        .child(hairline())
        .child(culling_sec)
        .child(hairline())
        .child(tech_sec);

    if s.settings.labs_rgb_histogram && item.media_type == MediaType::Image {
        let hist_box = el()
            .key("insp-rgb-hist")
            .w_full()
            .h(72.0)
            .radius(5.0)
            .fill(Color::srgba_u8(16, 18, 24, 255))
            .border(1.0, theme::border_subtle());
        let hist_el = if let Some(px) = s.rgb_hist_cache.get(&item.media_key) {
            hist_box.pixels_fit(px, SurfaceFit::Stretch)
        } else {
            hist_box
        };
        body = body.child(hairline()).child(
            col()
                .gap(5.0)
                .child(
                    text("RGB Histogram")
                        .font(theme::small_style())
                        .color(theme::text_muted()),
                )
                .child(hist_el),
        );
    }

    row()
        .key("inspector-panel")
        .w(INSPECTOR_W)
        .h_full()
        .min_h(0.0)
        .fill(theme::bg_surface())
        .border(fb_w, fb_col)
        .child(el().w(1.0).h_full().fill(theme::border_subtle()))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .h_full()
                .min_h(0.0)
                .px(14.0)
                .py(12.0)
                .child(
                    col()
                        .w_full()
                        .min_w(0.0)
                        .grow(1.0)
                        .min_h(0.0)
                        .scroll(rune::ScrollSpec::default())
                        .child(body),
                )
                .child(hairline())
                .child(footer),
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
