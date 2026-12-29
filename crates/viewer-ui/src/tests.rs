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
