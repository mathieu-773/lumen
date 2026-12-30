//! Side-by-side Compare Mode (2-up or 2×2 grid) for still images only.
//! Synchronized zoom/pan/hold-`z` loupe across all panes; per-pane culling on focused pane.

use rune::{El, Phase, SurfaceFit, col, el, row, text};
use viewer_core::model::MediaKey;

use crate::state::{AppState, ViewMode};
use crate::theme;
use crate::views::pillarbox::build_inspector;

fn sync_compare_aspect(s: &mut AppState) {
    if let ViewMode::Compare {
        ref keys,
        focused_pane,
        ..
    } = s.view_mode
    {
        if let Some(it) = keys.get(focused_pane).and_then(|k| s.item_by_key(k)) {
            s.zoom.content_aspect = it.aspect_ratio();
        }
    }
}

pub fn build_compare(
    s: &AppState,
    keys: &[MediaKey],
    focused_pane: usize,
    show_inspector: bool,
) -> El {
    let focused_item = keys.get(focused_pane).and_then(|k| s.item_by_key(k));
    let scale = s.zoom.effective_scale_for(focused_item);
    let aspect = focused_item.map(|it| it.aspect_ratio()).unwrap_or(4.0 / 3.0);
    let (pan_x, pan_y) = s.zoom.effective_pan_for(aspect, scale);

    let grid = if keys.len() <= 2 {
        let mut r = row().key("compare-2up").grow(1.0).h_full().min_h(0.0).gap(6.0).px(6.0).py(6.0);
        for (idx, k) in keys.iter().enumerate() {
            r = r.child(build_pane(s, idx, k, idx == focused_pane, scale, pan_x, pan_y));
        }
        r
    } else {
        let top = row()
            .grow(1.0)
            .w_full()
            .min_h(0.0)
            .gap(6.0)
            .child(build_pane(s, 0, &keys[0], focused_pane == 0, scale, pan_x, pan_y))
            .child(build_pane(s, 1, &keys[1], focused_pane == 1, scale, pan_x, pan_y));
        let mut bottom = row().grow(1.0).w_full().min_h(0.0).gap(6.0);
        if let Some(k2) = keys.get(2) {
            bottom = bottom.child(build_pane(s, 2, k2, focused_pane == 2, scale, pan_x, pan_y));
        }
        if let Some(k3) = keys.get(3) {
            bottom = bottom.child(build_pane(s, 3, k3, focused_pane == 3, scale, pan_x, pan_y));
        }
        col()
            .key("compare-2x2")
            .grow(1.0)
            .h_full()
            .min_h(0.0)
            .gap(6.0)
            .px(6.0).py(6.0)
            .child(top)
            .child(bottom)
    };

    let mut root = row()
        .key("compare-root")
        .w_full()
        .h_full()
        .min_h(0.0)
        .fill(theme::bg_canvas())
        .child(grid);

    if show_inspector
        && let Some(item) = keys.get(focused_pane).and_then(|k| s.item_by_key(k))
    {
        root = root.child(build_inspector(s, item));
    }

    root
}

fn build_pane(
    s: &AppState,
    pane_idx: usize,
    key: &MediaKey,
    focused: bool,
    scale: f32,
    pan_x: f32,
    pan_y: f32,
) -> El {
    let item = s.item_by_key(key);
    let media_el = match item.and_then(|it| s.full_for(it)) {
        Some((px, baked_rot)) => {
            let mut m = el()
                .w_full()
                .h_full()
                .pixels_fit(px, SurfaceFit::Fit)
                .scale(scale)
                .scale_motion(crate::views::pillarbox::zoom_spring())
                .offset(pan_x, pan_y)
                .offset_motion(crate::views::pillarbox::zoom_spring());
            if let Some(it) = item {
                let rot_delta = (it.rotation_deg as i32 - baked_rot as i32).rem_euclid(360);
                if rot_delta != 0 {
                    m = m.rotate((rot_delta as f32).to_radians());
                }
            }
            m
        }
        None => el()
            .w_full()
            .h_full()
            .center()
            .child(text("Loading…").font(theme::body_style()).color(theme::text_muted())),
    };

    let pane_cursor = if s.zoom.dragging && focused {
        rune::Cursor::Grabbing
    } else if scale > 1.01 {
        rune::Cursor::Grab
    } else {
        rune::Cursor::Default
    };

    let mut pane = el()
        .key(format!("compare-pane-{pane_idx}"))
        .grow(1.0)
        .h_full()
        .min_h(0.0)
        .radius(6.0)
        .clip_soft(0.0)
        .cursor(pane_cursor)
        .fill(theme::bg_surface())
        .border(
            if focused { 2.5 } else { 1.0 },
            if focused {
                theme::accent_bright()
            } else {
                theme::border_subtle()
            },
        )
        .on_layout_bounds_tx(move |s: &mut AppState, rect, _bounds, tx: &mut rune::Tx| {
            let is_focused = matches!(
                s.view_mode,
                ViewMode::Compare { focused_pane, .. } if focused_pane == pane_idx
            );
            if is_focused && rect[2] > 60.0 && rect[3] > 60.0 {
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
        .on_hover_change(|s: &mut AppState, hovered: bool, tx: &mut rune::Tx| {
            s.zoom.pointer_in_canvas = hovered;
            if !hovered && s.zoom.loupe_active {
                tx.instant();
            }
        })
        .on_pointer_move_local(|s: &mut AppState, ev: rune::PointerEvent, tx: &mut rune::Tx| {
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
        .on_press(move |s: &mut AppState| {
            if let ViewMode::Compare {
                ref mut focused_pane,
                ref keys,
                ..
            } = s.view_mode
            {
                *focused_pane = pane_idx;
                if let Some(it) = keys.get(pane_idx).and_then(|k| s.item_by_key(k)) {
                    s.zoom.content_aspect = it.aspect_ratio();
                }
            }
        })
        .on_magnify(|s: &mut AppState, ev: rune::MagnifyEvent, tx| {
            if ev.cancelled {
                return false;
            }
            sync_compare_aspect(s);
            s.zoom.zoom_at(1.0 + ev.delta, ev.x, ev.y);
            tx.instant();
            true
        })
        .on_wheel(|s: &mut AppState, ev, tx| {
            sync_compare_aspect(s);
            if ev.precise && !ev.mods.ctrl && !ev.mods.cmd && s.zoom.scale > 1.01 {
                s.zoom.pan_by(-ev.dx, -ev.dy);
                tx.instant();
                return true;
            }
            s.zoom.zoom_by_wheel(ev.dy, ev.precise, ev.x, ev.y);
            if ev.precise {
                tx.instant();
            }
            true
        })
        .on_drag(|s: &mut AppState, drag, tx| match drag.phase {
            Phase::Down => {
                s.zoom.stop_coast();
                sync_compare_aspect(s);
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
                    sync_compare_aspect(s);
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
        .child(media_el);

    if s.loading_full_key.as_ref() == Some(key) {
        pane = pane.child(
            row()
                .w_full()
                .absolute(0.0, 10.0)
                .justify_end()
                .px(10.0)
                .child(
                    el().px(8.0)
                        .py(3.0)
                        .radius(10.0)
                        .fill(theme::bg_hud_pill())
                        .border(1.0, theme::border_strong())
                        .child(
                            text("Loading…")
                                .font(theme::micro_style())
                                .color(theme::accent_bright()),
                        ),
                ),
        );
    }

    if let Some(it) = item {
        let mut meta_pill = row()
            .gap(6.0)
            .px(8.0)
            .py(4.0)
            .radius(6.0)
            .absolute(10.0, 10.0)
            .items_center()
            .fill(theme::bg_hud_pill())
            .border(1.0, theme::border_subtle())
            .child(
                text(it.file_name().to_string())
                    .font(theme::micro_style())
                    .color(theme::text_primary()),
            );
        if it.rating > 0 {
            meta_pill = meta_pill.child(
                text("★".repeat(it.rating as usize))
                    .font(theme::micro_style())
                    .color(theme::star_gold()),
            );
        }
        if it.is_favorite {
            meta_pill = meta_pill.child(
                text("♥")
                    .font(theme::micro_style())
                    .color(theme::heart_coral()),
            );
        }
        if it.is_rejected {
            meta_pill = meta_pill.child(
                text("✕ REJECTED")
                    .font(theme::micro_style())
                    .color(theme::reject_red()),
            );
        }
        pane = pane.child(meta_pill);
    }

    pane
}
