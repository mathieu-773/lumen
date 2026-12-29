//! Lumen desktop viewer binary — Rune UI shell over `viewer-core`.

mod icons;
mod keymap;
mod scenes;
mod state;
mod theme;
mod views;

#[cfg(test)]
mod tests;

use std::path::PathBuf;

use rune::{AppSpec, ColorScheme, Tx, Waker, WindowGeometry};
use viewer_core::logging::init_logging;
use viewer_core::paths::LumenPaths;
use viewer_core::store::settings::load_window_state;

use crate::state::{AppState, Modal, ReturnView, ViewMode};

fn parse_cli() -> (Option<PathBuf>, Option<String>, Vec<String>) {
    let mut folder: Option<PathBuf> = None;
    let mut log_level: Option<String> = None;
    let mut rune_args: Vec<String> = Vec::new();

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--log-level" => {
                log_level = args.next();
            }
            "--snap" | "--tree" | "--script" | "--scene" | "--size" | "--scale" | "--at" => {
                rune_args.push(arg);
                if let Some(v) = args.next() {
                    rune_args.push(v);
                }
            }
            "--settle" => rune_args.push(arg),
            a if a.starts_with("--") => rune_args.push(arg),
            path_str => {
                let p = PathBuf::from(path_str);
                if folder.is_none() {
                    folder = Some(p);
                }
            }
        }
    }
    (folder, log_level, rune_args)
}

type SceneEntry = (&'static str, fn(&mut AppState));

const SCENES: &[SceneEntry] = &[
    ("gallery", |s| {
        s.load_demo_dataset();
        s.view_mode = ViewMode::Gallery;
        s.modal = Modal::None;
    }),
    ("gallery-grid", |s| {
        s.load_demo_dataset();
        s.set_grouping(viewer_core::model::TimelineGrouping::None);
        s.view_mode = ViewMode::Gallery;
        s.modal = Modal::None;
    }),
    ("gallery-justified", |s| {
        s.load_demo_dataset();
        s.set_grid_layout(viewer_core::model::GridLayoutMode::Justified);
        s.view_mode = ViewMode::Gallery;
        s.modal = Modal::None;
    }),
    ("quick-preview", |s| {
        s.load_demo_dataset();
        s.active_index = 0;
        s.view_mode = ViewMode::Gallery;
        s.modal = Modal::QuickPreview;
    }),
    ("pillarbox", |s| {
        s.load_demo_dataset();
        s.active_index = 0; // 4:3 Xiaomi 15 Chongqing HEIC
        s.view_mode = ViewMode::Pillarbox;
    }),
    ("pillarbox-wide", |s| {
        s.load_demo_dataset();
        s.active_index = 2; // 5120x2400 panorama > 1.65 aspect ratio -> auto-collapse
        s.view_mode = ViewMode::Pillarbox;
    }),
    ("pillarbox-video", |s| {
        s.load_demo_dataset();
        s.active_index = 3; // Xiaomi 15 Dolby Vision .mp4 -> auto-collapse + scrub bar
        s.view_mode = ViewMode::Pillarbox;
        s.video.duration_ms = 14_000;
        s.video.pts_ms = 5_200;
    }),
    ("compare-2up", |s| {
        s.load_demo_dataset();
        let keys = vec![
            s.all_items[0].media_key.clone(),
            s.all_items[1].media_key.clone(),
        ];
        s.view_mode = ViewMode::Compare {
            keys,
            focused_pane: 0,
            return_to: ReturnView::Gallery,
            show_inspector: false,
        };
    }),
    ("compare-2x2", |s| {
        s.load_demo_dataset();
        let keys = vec![
            s.all_items[0].media_key.clone(),
            s.all_items[1].media_key.clone(),
            s.all_items[2].media_key.clone(),
            s.all_items[7].media_key.clone(),
        ];
        s.view_mode = ViewMode::Compare {
            keys,
            focused_pane: 1,
            return_to: ReturnView::Gallery,
            show_inspector: false,
        };
    }),
    ("fullscreen", |s| {
        s.load_demo_dataset();
        s.active_index = 0;
        s.view_mode = ViewMode::Fullscreen {
            return_to: ReturnView::Pillarbox,
        };
        s.hud_pill = Some(state::HudPill {
            text: "1 / 10 · IMG_4821.HEIC".into(),
            expires_at: 999.0,
        });
    }),
    ("settings", |s| {
        s.load_demo_dataset();
        s.view_mode = ViewMode::Gallery;
        s.modal = Modal::Settings;
    }),
    ("shortcuts", |s| {
        s.load_demo_dataset();
        s.view_mode = ViewMode::Gallery;
        s.modal = Modal::Shortcuts;
    }),
    ("export", |s| {
        s.load_demo_dataset();
        s.view_mode = ViewMode::Gallery;
        s.modal = Modal::Export;
    }),
    ("empty-filter", |s| {
        s.load_demo_dataset();
        s.filter.min_rating = Some(5);
        s.filter.reject = viewer_core::model::RejectFilter::RejectedOnly;
        s.rebuild_visible_and_sections();
        s.view_mode = ViewMode::Gallery;
    }),
];

fn setup(s: &mut AppState, waker: Waker) {
    s.start_engine(waker);
}

fn poll(s: &mut AppState, now: f64, tx: &mut Tx) -> bool {
    let changed = s.poll_events(now);
    if matches!(s.view_mode, ViewMode::Pillarbox) && s.pending_filmstrip_center {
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
    }
    // Keep strictly event-driven: only wake for transient UI deadlines and focus fade tail.
    let focus_due = s.keyboard_focus_until.map(|until| {
        if until - now <= 0.28 {
            (now + 0.016).min(until)
        } else {
            (until - 0.25).max(now + 0.016)
        }
    });
    let next_due = [
        s.toast.as_ref().map(|t| t.expires_at),
        s.hud_pill.as_ref().map(|h| h.expires_at),
        s.copied_path_until,
        s.copied_log_until,
        focus_due,
    ]
    .into_iter()
    .flatten()
    .reduce(f64::min);
    if let Some(due) = next_due
        && due > now
    {
        tx.wake_at(due);
    }
    changed
}

fn on_window_geometry(s: &mut AppState, geom: WindowGeometry, _tx: &mut Tx) -> bool {
    s.window_state.maximized = geom.maximized;
    if geom.scale_factor > 0.0 && geom.physical_size.0 > 0 {
        let lw = geom.physical_size.0 as f32 / geom.scale_factor as f32;
        let lh = geom.physical_size.1 as f32 / geom.scale_factor as f32;
        if lw >= 420.0 && lh >= 320.0 {
            // Only overwrite saved non-maximized window dimensions when unmaximized.
            if !geom.maximized {
                s.window_state.width = lw;
                s.window_state.height = lh;
            }
            s.zoom.canvas_w = (lw - 408.0).max(200.0);
            s.zoom.canvas_h = lh.max(200.0);
            s.gallery_cols = ((lw - 92.0) / 224.0).floor().max(1.0) as usize;
            let new_grid_w = (lw - 92.0).max(320.0);
            if (s.gallery_grid_w - new_grid_w).abs() > 4.0 {
                s.gallery_grid_w = new_grid_w;
                s.rebuild_justified_rows();
            }
        }
    }
    false
}

fn on_close(s: &mut AppState, _tx: &mut Tx) {
    s.persist_window_state();
}

fn main() {
    let (cli_folder, cli_log_level, rune_args) = parse_cli();
    let paths = LumenPaths::from_env();
    let _ = paths.ensure_dirs();

    let ws = load_window_state(&paths.window_state_path());
    let initial_size = (ws.width.max(800.0), ws.height.max(600.0));
    let initial_maximized = ws.maximized;

    let initial_level = cli_log_level.unwrap_or_else(|| {
        viewer_core::store::settings::load_settings(&paths.settings_path()).log_level
    });
    let _ = init_logging(&paths.logs_dir(), &initial_level);

    let initial_state = AppState::new(paths, ws, cli_folder);
    let remember_max = initial_state.settings.remember_maximized;

    let spec = AppSpec {
        scenes: SCENES,
        setup: Some(setup),
        poll: Some(poll),
        on_key: Some(keymap::handle_key_down),
        min_size: Some((860.0, 560.0)),
        ..AppSpec::without_init("Lumen", initial_size, views::view)
    };

    spec.with_state(initial_state)
        .args(rune_args)
        .app_id("dev.lumen.viewer")
        .color_scheme(ColorScheme::Dark)
        .maximized(remember_max && initial_maximized)
        .on_key_capture(keymap::handle_key_down)
        .on_key_up_capture(keymap::handle_key_up)
        .on_window_geometry(on_window_geometry)
        .on_close(on_close)
        .run();
}
