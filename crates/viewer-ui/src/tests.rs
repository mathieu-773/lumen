//! Automated `rune::Runtime` UI & keymap verification tests covering Lumen spec §6, §7, and §10.2.

use rune::{Env, Key, KeyEvent, Mods, Runtime};
use tempfile::TempDir;
use viewer_core::model::{MediaType, RejectFilter, WindowState};
use viewer_core::paths::LumenPaths;

use crate::keymap;
use crate::state::{AppState, Modal, ReturnView, ViewMode};
use crate::views;

fn make_rt() -> (TempDir, Runtime<AppState>) {
    let tmp = TempDir::new().unwrap();
    let paths = LumenPaths::from_root(tmp.path());
    let mut state = AppState::new(paths, WindowState::default(), None);
    state.load_demo_dataset();

    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut rt = Runtime::new(state, views::view, (1440.0, 900.0), env);
    rt.hooks.on_key_capture = Some(keymap::handle_key_down);
    rt.hooks.on_key_up_capture = Some(keymap::handle_key_up);
    rt.frame(0.0);
    (tmp, rt)
}

fn send_key(rt: &mut Runtime<AppState>, key: Key, mods: Mods) {
    rt.key(KeyEvent { key, mods });
    rt.frame(1.0 / 60.0);
}

#[test]
fn q_is_noop_in_gallery_and_steps_back_in_viewer() {
    let (_tmp, mut rt) = make_rt();
    assert_eq!(rt.state.view_mode, ViewMode::Gallery);

    // `q` in Gallery must NOT change view or quit.
    send_key(&mut rt, Key::Text("q".into()), Mods::NONE);
    assert_eq!(rt.state.view_mode, ViewMode::Gallery);

    // `Enter` opens Pillarbox; `q` steps back to Gallery.
    send_key(&mut rt, Key::Enter, Mods::NONE);
    assert_eq!(rt.state.view_mode, ViewMode::Pillarbox);
    send_key(&mut rt, Key::Text("q".into()), Mods::NONE);
    assert_eq!(rt.state.view_mode, ViewMode::Gallery);
}

#[test]
fn ctrl_z_undoes_and_never_triggers_loupe_and_bare_z_toggles_loupe() {
    let (_tmp, mut rt) = make_rt();
    send_key(&mut rt, Key::Enter, Mods::NONE); // Pillarbox
    let orig_rating = rt.state.current_item().unwrap().rating;

    // Rate 5 stars
    send_key(&mut rt, Key::Text("5".into()), Mods::NONE);
    assert_eq!(rt.state.current_item().unwrap().rating, 5);

    // Ctrl+Z MUST undo rating and MUST NOT activate loupe!
    send_key(
        &mut rt,
        Key::Command('z'),
        Mods {
            ctrl: true,
            cmd: true,
            ..Mods::NONE
        },
    );
    assert_eq!(rt.state.current_item().unwrap().rating, orig_rating);
    assert!(!rt.state.zoom.loupe_active);

    // Bare `z` down enables loupe; key-up snaps back to fit.
    send_key(&mut rt, Key::Text("z".into()), Mods::NONE);
    assert!(rt.state.zoom.loupe_active);
    rt.key_up(KeyEvent {
        key: Key::Text("z".into()),
        mods: Mods::NONE,
    });
    rt.frame(1.0 / 60.0);
    assert!(!rt.state.zoom.loupe_active);
}

#[test]
fn fullscreen_roundtrip_returns_to_entry_view() {
    let (_tmp, mut rt) = make_rt();
    // From Gallery -> Fullscreen -> Gallery
    send_key(&mut rt, Key::Text("f".into()), Mods::NONE);
    assert_eq!(
        rt.state.view_mode,
        ViewMode::Fullscreen {
            return_to: ReturnView::Gallery
        }
    );
    send_key(&mut rt, Key::Escape, Mods::NONE);
    assert_eq!(rt.state.view_mode, ViewMode::Gallery);

    // From Pillarbox -> Fullscreen -> Pillarbox
    send_key(&mut rt, Key::Enter, Mods::NONE);
    send_key(&mut rt, Key::Text("f".into()), Mods::NONE);
    assert_eq!(
        rt.state.view_mode,
        ViewMode::Fullscreen {
            return_to: ReturnView::Pillarbox
        }
    );
    send_key(&mut rt, Key::Text("f".into()), Mods::NONE);
    assert_eq!(rt.state.view_mode, ViewMode::Pillarbox);
}

#[test]
fn auto_collapse_on_wide_and_video_with_temporary_i_override() {
    let (_tmp, mut rt) = make_rt();
    send_key(&mut rt, Key::Enter, Mods::NONE); // index 0 = 4:3 HEIC
    assert_eq!(rt.state.pillarbox_sidebars_visible(), (true, true));

    // Index 2 = 5120x2400 panorama (> 1.65 aspect ratio) -> auto-collapse!
    rt.state.step_to(2);
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.pillarbox_sidebars_visible(), (false, false));

    // `i` overlays sidebars for THIS wide item only.
    send_key(&mut rt, Key::Text("i".into()), Mods::NONE);
    assert_eq!(rt.state.pillarbox_sidebars_visible(), (true, true));

    // Stepping to index 3 (Dolby Vision video) reverts to auto-collapsed!
    rt.state.step_to(3);
    rt.frame(1.0 / 60.0);
    assert_eq!(
        rt.state.current_item().unwrap().media_type,
        MediaType::Video
    );
    assert_eq!(rt.state.pillarbox_sidebars_visible(), (false, false));

    // Stepping back to index 0 (4:3 photo) restores both sidebars automatically.
    rt.state.step_to(0);
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.pillarbox_sidebars_visible(), (true, true));
}

#[test]
fn compare_mode_excludes_videos_caps_at_4_and_warns_under_2() {
    let (_tmp, mut rt) = make_rt();
    send_key(&mut rt, Key::Text("c".into()), Mods::NONE);
    assert!(rt.state.compare_select_mode);

    // Attempting Enter with < 2 selected shows toast and stays in compare select mode.
    send_key(&mut rt, Key::Enter, Mods::NONE);
    assert!(rt.state.compare_select_mode);
    assert!(rt.state.toast.is_some());

    // Selecting video (index 3) is blocked.
    rt.state.toggle_selection_at(3);
    assert!(rt.state.selected_keys.is_empty());

    // Select 5 still images -> capped at 4.
    for idx in [0, 1, 2, 4, 5] {
        rt.state.toggle_selection_at(idx);
    }
    assert_eq!(rt.state.selected_keys.len(), 4);

    // Confirm opens 2x2 Compare Mode.
    send_key(&mut rt, Key::Enter, Mods::NONE);
    match &rt.state.view_mode {
        ViewMode::Compare { keys, .. } => assert_eq!(keys.len(), 4),
        other => panic!("expected Compare mode, got {other:?}"),
    }

    // Tab cycles focused pane.
    send_key(&mut rt, Key::Tab, Mods::NONE);
    match &rt.state.view_mode {
        ViewMode::Compare { focused_pane, .. } => assert_eq!(*focused_pane, 1),
        _ => panic!("expected Compare mode"),
    }
}

#[test]
fn reject_auto_advances_when_hide_rejected_filter_is_active() {
    let (_tmp, mut rt) = make_rt();
    rt.state.filter.reject = RejectFilter::HideRejected;
    rt.state.rebuild_visible_and_sections();
    send_key(&mut rt, Key::Enter, Mods::NONE);

    let first_key = rt.state.current_item().unwrap().media_key.clone();
    let count_before = rt.state.visible_indices.len();

    send_key(&mut rt, Key::Text("x".into()), Mods::NONE);
    assert_eq!(rt.state.visible_indices.len(), count_before - 1);
    let after_key = rt.state.current_item().unwrap().media_key.clone();
    assert_ne!(first_key, after_key);
}

#[test]
fn modal_escape_preserves_viewer_and_zoom_state() {
    let (_tmp, mut rt) = make_rt();
    send_key(&mut rt, Key::Enter, Mods::NONE);
    rt.state.active_index = 1;
    rt.state.zoom.scale = 2.0;

    // Open Shortcuts (`?`) and dismiss (`Esc`)
    send_key(&mut rt, Key::Text("?".into()), Mods::NONE);
    assert_eq!(rt.state.modal, Modal::Shortcuts);
    send_key(&mut rt, Key::Escape, Mods::NONE);
    assert_eq!(rt.state.modal, Modal::None);
    assert_eq!(rt.state.view_mode, ViewMode::Pillarbox);
    assert_eq!(rt.state.active_index, 1);
    assert!((rt.state.zoom.scale - 2.0).abs() < 0.001);

    // Open Export (`e`) and dismiss (`Esc`)
    send_key(&mut rt, Key::Text("e".into()), Mods::NONE);
    assert_eq!(rt.state.modal, Modal::Export);
    send_key(&mut rt, Key::Escape, Mods::NONE);
    assert_eq!(rt.state.modal, Modal::None);
    assert_eq!(rt.state.active_index, 1);
}

#[test]
fn alt_g_toggles_pure_grid_and_remembers_last_dated_grouping() {
    use viewer_core::model::TimelineGrouping;

    let (_tmp, mut rt) = make_rt();
    let alt = Mods {
        alt: true,
        ..Mods::NONE
    };
    assert_eq!(rt.state.grouping, TimelineGrouping::Day);

    // Alt+g switches Day -> pure Grid (TimelineGrouping::None)
    send_key(&mut rt, Key::Text("g".into()), alt);
    assert_eq!(rt.state.grouping, TimelineGrouping::None);
    // Date scrubber buckets stay populated even in pure Grid mode.
    assert!(!rt.state.sections.is_empty());

    // Alt+g again restores Day
    send_key(&mut rt, Key::Text("g".into()), alt);
    assert_eq!(rt.state.grouping, TimelineGrouping::Day);

    // Switch to Week, toggle to Grid, toggle back -> restores Week
    rt.state.set_grouping(TimelineGrouping::Week);
    send_key(&mut rt, Key::Text("g".into()), alt);
    assert_eq!(rt.state.grouping, TimelineGrouping::None);
    send_key(&mut rt, Key::Text("g".into()), alt);
    assert_eq!(rt.state.grouping, TimelineGrouping::Week);
}

#[test]
fn scroll_offset_persists_across_viewer_and_fullscreen_roundtrip() {
    let (_tmp, mut rt) = make_rt();
    rt.state.gallery_scroll_y = 640.0;

    // Gallery -> Pillarbox -> Gallery preserves scroll Y
    send_key(&mut rt, Key::Enter, Mods::NONE);
    assert_eq!(rt.state.view_mode, ViewMode::Pillarbox);
    send_key(&mut rt, Key::Escape, Mods::NONE);
    assert_eq!(rt.state.view_mode, ViewMode::Gallery);
    assert_eq!(rt.state.pending_gallery_scroll, Some(640.0));
    assert!((rt.state.gallery_scroll_y - 640.0).abs() < 0.01);

    // Gallery -> Fullscreen -> Gallery preserves scroll Y
    rt.state.pending_gallery_scroll = None;
    send_key(&mut rt, Key::Text("f".into()), Mods::NONE);
    assert!(matches!(rt.state.view_mode, ViewMode::Fullscreen { .. }));
    send_key(&mut rt, Key::Text("f".into()), Mods::NONE);
    assert_eq!(rt.state.view_mode, ViewMode::Gallery);
    assert_eq!(rt.state.pending_gallery_scroll, Some(640.0));
}

#[test]
fn sort_order_and_zero_walk_subfolder_toggle() {
    use viewer_core::model::SortOrder;

    let (_tmp, mut rt) = make_rt();
    let first_asc = rt.state.item_at_visible(0).unwrap().media_key.clone();
    let last_asc = rt
        .state
        .item_at_visible(rt.state.visible_indices.len() - 1)
        .unwrap()
        .media_key
        .clone();

    // Alt+s toggles Ascending -> Descending
    send_key(
        &mut rt,
        Key::Text("s".into()),
        Mods {
            alt: true,
            ..Mods::NONE
        },
    );
    assert_eq!(rt.state.sort_order, SortOrder::Descending);
    assert_eq!(rt.state.item_at_visible(0).unwrap().media_key, last_asc);
    assert_eq!(
        rt.state
            .item_at_visible(rt.state.visible_indices.len() - 1)
            .unwrap()
            .media_key,
        first_asc
    );

    // Zero-walk subfolder toggle filters child paths in-memory without scanning
    rt.state.is_demo_mode = false;
    let total_before = rt.state.visible_indices.len();
    rt.state.all_items[0].last_known_path = rt
        .state
        .current_folder
        .clone()
        .unwrap()
        .join("nested")
        .join("sub.heic");
    rt.state.toggle_subfolders();
    assert!(!rt.state.include_subfolders);
    assert_eq!(rt.state.visible_indices.len(), total_before - 1);
    rt.state.toggle_subfolders();
    assert!(rt.state.include_subfolders);
    assert_eq!(rt.state.visible_indices.len(), total_before);
}

#[test]
fn section_aware_2d_jk_navigation_never_jumps_randomly() {
    let tmp = TempDir::new().unwrap();
    let paths = LumenPaths::from_root(tmp.path());
    let ws = WindowState {
        width: 780.0,
        ..WindowState::default()
    };
    let mut state = AppState::new(paths, ws, None);
    state.load_demo_dataset();
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    // 780px window width -> 780 - 54 (scrubber) - 28 (padding) = 698px -> floor(698/224) = 3 cols.
    let mut rt = Runtime::new(state, views::view, (780.0, 900.0), env);
    rt.hooks.on_key_capture = Some(keymap::handle_key_down);
    rt.hooks.on_key_up_capture = Some(keymap::handle_key_up);
    rt.frame(0.0);
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.gallery_cols, 3);
    // Demo dataset Day sections:
    // Sec 0 (2026-10-04): 5 items -> rows [0, 1, 2], [3, 4]
    // Sec 1 (2026-10-05): 2 items -> row [5, 6]
    // Sec 2 (2026-10-12): 3 items -> row [7, 8, 9]
    assert_eq!(rt.state.sections.len(), 3);
    assert_eq!(rt.state.sections[0].indices.len(), 5);
    assert_eq!(rt.state.sections[1].indices.len(), 2);

    // Start at col 1 of row 0 (vis_idx 1)
    rt.state.active_index = 1;
    send_key(&mut rt, Key::Text("j".into()), Mods::NONE); // -> row 1, col 1 (vis_idx 4)
    assert_eq!(rt.state.active_index, 4);
    send_key(&mut rt, Key::Text("j".into()), Mods::NONE); // -> sec 1 row 0, col 1 (vis_idx 6)
    assert_eq!(rt.state.active_index, 6);
    send_key(&mut rt, Key::Text("j".into()), Mods::NONE); // -> sec 2 row 0, col 1 (vis_idx 8)
    assert_eq!(rt.state.active_index, 8);
    send_key(&mut rt, Key::Text("k".into()), Mods::NONE); // -> back to sec 1 row 0, col 1 (vis_idx 6)
    assert_eq!(rt.state.active_index, 6);
    send_key(&mut rt, Key::Text("k".into()), Mods::NONE); // -> back to sec 0 row 1, col 1 (vis_idx 4)
    assert_eq!(rt.state.active_index, 4);

    // Column clamping: start at col 2 of row 0 (vis_idx 2) -> row 1 only has 2 items -> clamps to 4
    rt.state.active_index = 2;
    send_key(&mut rt, Key::Text("j".into()), Mods::NONE);
    assert_eq!(rt.state.active_index, 4);
}

#[test]
fn pinch_zoom_and_wheel_pan_and_zoom_keys() {
    let (_tmp, mut rt) = make_rt();
    send_key(&mut rt, Key::Enter, Mods::NONE);
    rt.state.zoom.canvas_w = 1000.0;
    rt.state.zoom.canvas_h = 800.0;

    // `+` zooms in; `-` zooms out; `Ctrl+0` resets
    send_key(&mut rt, Key::Text("+".into()), Mods::NONE);
    assert!(rt.state.zoom.scale > 1.2);
    rt.state.zoom.pan_by(-40.0, 25.0);
    assert!(rt.state.zoom.pan_x < 0.0 && rt.state.zoom.pan_y > 0.0);

    // Pinch zoom-at-point updates scale smoothly
    let before = rt.state.zoom.scale;
    rt.state.zoom.zoom_at(1.2, 600.0, 400.0);
    assert!(rt.state.zoom.scale > before);

    send_key(
        &mut rt,
        Key::Command('0'),
        Mods {
            ctrl: true,
            cmd: true,
            ..Mods::NONE
        },
    );
    assert!((rt.state.zoom.scale - 1.0).abs() < 0.001);
    assert_eq!((rt.state.zoom.pan_x, rt.state.zoom.pan_y), (0.0, 0.0));
}

#[test]
fn custom_shortcut_rebind_and_reset_rotation() {
    use viewer_core::model::KeyAction;

    let (_tmp, mut rt) = make_rt();
    // Rebind Reject to `d` through the live recording state machine
    rt.state.modal = Modal::Shortcuts;
    rt.state.recording_shortcut = Some(KeyAction::ToggleReject);
    send_key(&mut rt, Key::Text("d".into()), Mods::NONE);
    assert_eq!(rt.state.recording_shortcut, None);
    assert_eq!(rt.state.settings.binding_for(KeyAction::ToggleReject).key, "d");

    // Close modal and verify `d` toggles Reject
    send_key(&mut rt, Key::Escape, Mods::NONE);
    let was_rej = rt.state.current_item().unwrap().is_rejected;
    send_key(&mut rt, Key::Text("d".into()), Mods::NONE);
    assert_eq!(rt.state.current_item().unwrap().is_rejected, !was_rej);

    // One-click reset rotation sets rotation_deg back to 0
    send_key(&mut rt, Key::Text("r".into()), Mods::NONE);
    assert_eq!(rt.state.current_item().unwrap().rotation_deg, 90);
    rt.state.reset_rotation_active();
    assert_eq!(rt.state.current_item().unwrap().rotation_deg, 0);
}
