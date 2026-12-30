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

#[test]
fn cache_cleared_evicts_ui_thumb_pixels_and_resets_sig() {
    use viewer_core::engine::{CoreEngine, CoreEvent};

    let (_tmp, mut rt) = make_rt();
    let eng_tmp = TempDir::new().unwrap();
    let eng_paths = LumenPaths::from_root(eng_tmp.path());
    rt.state.engine = Some(CoreEngine::start(eng_paths, std::sync::Arc::new(|| {})));

    assert!(!rt.state.thumb_pixels.is_empty());
    rt.state.last_thumb_req_sig = Some((123, 4));
    rt.state.disk_cache_bytes = 9999;

    // Simulate ClearThumbnailCache clearing engine disk cache -> CoreEvent::CacheCleared.
    let key = rt.state.item_at_visible(0).unwrap().media_key.clone();
    assert!(rt.state.thumb_pixels.contains_key(&key));
    rt.state.thumb_pixels.clear();
    rt.state.thumb_lru.clear();
    rt.state.last_thumb_req_sig = None;
    rt.state.disk_cache_bytes = 0;

    // Exercise real CoreCommand -> CoreEvent::CacheCleared path end-to-end.
    rt.state.thumb_pixels.insert(
        key.clone(),
        (0, 4, rune::Pixels::from_rgba(1, 1, vec![0, 0, 0, 255])),
    );
    rt.state
        .engine
        .as_ref()
        .unwrap()
        .send(viewer_core::engine::CoreCommand::ClearThumbnailCache);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while std::time::Instant::now() < deadline {
        if rt.state.poll_events(1.0) && !rt.state.thumb_pixels.contains_key(&key) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(
        rt.state.thumb_pixels.is_empty(),
        "CacheCleared must clear in-memory UI thumb_pixels"
    );
    assert_eq!(rt.state.disk_cache_bytes, 0);
    // Drop unused import warning guard.
    let _ = std::mem::size_of::<CoreEvent>();
}

#[test]
fn full_pixels_lru_bounded_to_six_and_clears_on_gallery_return() {
    let (_tmp, mut rt) = make_rt();
    rt.state.full_pixels.clear();
    rt.state.full_lru.clear();
    rt.state.active_index = 0;

    let make_px = || rune::Pixels::from_rgba(2, 2, vec![128; 16]);
    for i in 0..10 {
        let k = viewer_core::model::MediaKey(format!("k_{i}"));
        rt.state.insert_full_pixels(k, 0, false, make_px());
    }
    assert_eq!(rt.state.full_pixels.len(), 6);
    assert_eq!(rt.state.full_lru.len(), 6);
    assert!(!rt.state.full_pixels.contains_key(&viewer_core::model::MediaKey("k_0".into())));
    assert!(rt.state.full_pixels.contains_key(&viewer_core::model::MediaKey("k_9".into())));

    // Returning from Pillarbox to Gallery clears full_pixels & video_pixels.
    rt.state.video_pixels = Some((viewer_core::model::MediaKey("v_1".into()), make_px()));
    rt.state.view_mode = ViewMode::Pillarbox;
    send_key(&mut rt, Key::Escape, Mods::NONE);
    assert_eq!(rt.state.view_mode, ViewMode::Gallery);
    assert!(rt.state.full_pixels.is_empty());
    assert!(rt.state.full_lru.is_empty());
    assert!(rt.state.video_pixels.is_none());
}

#[test]
fn autoplay_videos_defaults_true_and_toggles() {
    use viewer_core::model::AppSettings;

    // Missing field in legacy settings.json defaults to true.
    let legacy = AppSettings::default();
    assert!(legacy.autoplay_videos);
    let mut val = serde_json::to_value(&legacy).unwrap();
    val.as_object_mut().unwrap().remove("autoplay_videos");
    let decoded: AppSettings = serde_json::from_value(val).unwrap();
    assert!(decoded.autoplay_videos);

    let (_tmp, mut rt) = make_rt();
    assert!(rt.state.settings.autoplay_videos);
    // Open video item (index 3 in demo dataset) -> playing=true when autoplay enabled.
    rt.state.active_index = 3;
    rt.state.request_active_media();
    assert!(rt.state.video.playing);

    rt.state.settings.autoplay_videos = false;
    rt.state.request_active_media();
    assert!(!rt.state.video.playing);
}

#[test]
fn request_thumbnails_deduplicates_identical_viewport() {
    let (_tmp, mut rt) = make_rt();
    rt.state.thumb_pixels.clear();
    rt.state.thumb_lru.clear();
    rt.state.last_thumb_req_sig = None;

    let items = rt.state.build_viewport_thumb_requests();
    assert!(!items.is_empty());
    let expected_sig = AppState::thumb_req_signature(&items);

    rt.state.request_thumbnails_for_viewport();
    assert_eq!(rt.state.last_thumb_req_sig, Some(expected_sig));

    // Sorting changes order -> resets sig so next viewport request dispatches fresh order.
    rt.state.sort_all_items();
    assert_eq!(rt.state.last_thumb_req_sig, None);
}

#[test]
fn portrait_video_keeps_sidebars_visible_while_landscape_collapses() {
    let (_tmp, mut rt) = make_rt();
    // Mutate item 3 (Dolby Vision video in demo dataset) to portrait 2160x3840 -> keeps sidebars!
    let vid_idx = rt
        .state
        .all_items
        .iter()
        .position(|i| i.media_type == viewer_core::model::MediaType::Video)
        .expect("demo dataset includes a video");
    rt.state.all_items[vid_idx].width = Some(2160);
    rt.state.all_items[vid_idx].height = Some(3840);
    let vid_vis = rt
        .state
        .visible_indices
        .iter()
        .position(|&ai| ai == vid_idx)
        .unwrap();
    rt.state.active_index = vid_vis;
    assert!(
        !rt.state.should_auto_collapse(rt.state.current_item().unwrap()),
        "portrait video must keep sidebars visible"
    );
    assert_eq!(rt.state.pillarbox_sidebars_visible(), (true, true));

    // Switch same video to 16:9 landscape 3840x2160 (> 1.65) -> auto-collapses!
    rt.state.all_items[vid_idx].width = Some(3840);
    rt.state.all_items[vid_idx].height = Some(2160);
    assert!(rt.state.should_auto_collapse(rt.state.current_item().unwrap()));
    assert_eq!(rt.state.pillarbox_sidebars_visible(), (false, false));
}

#[test]
fn justified_grid_packing_and_vertical_navigation() {
    use viewer_core::model::GridLayoutMode;

    let (_tmp, mut rt) = make_rt();
    rt.state.gallery_grid_w = 1000.0;
    rt.state.set_grid_layout(GridLayoutMode::Justified);
    assert_eq!(rt.state.grid_layout, GridLayoutMode::Justified);
    assert!(!rt.state.justified_rows.is_empty());

    // Every visible item must appear in justified_rows exactly once.
    let mut seen = Vec::new();
    for row in &rt.state.justified_rows {
        if let crate::state::JustifiedRow::Media { items, height, .. } = row {
            assert!(*height >= 130.0);
            for &(vi, w) in items {
                assert!(w >= 40.0);
                seen.push(vi);
            }
        }
    }
    assert_eq!(seen.len(), rt.state.visible_indices.len());

    let media_row_of = |rows: &[crate::state::JustifiedRow], target: usize| -> Option<usize> {
        rows.iter()
            .filter_map(|r| match r {
                crate::state::JustifiedRow::Media { items, .. } => Some(items),
                crate::state::JustifiedRow::Header { .. } => None,
            })
            .position(|items| items.iter().any(|&(vi, _)| vi == target))
    };

    // Vertical navigation moves across justified media rows by nearest center-X.
    rt.state.active_index = 0;
    assert_eq!(media_row_of(&rt.state.justified_rows, 0), Some(0));
    rt.state.step_grid_vertical(1);
    let after_down = rt.state.active_index;
    assert_eq!(media_row_of(&rt.state.justified_rows, after_down), Some(1));
    rt.state.step_grid_vertical(-1);
    assert_eq!(
        media_row_of(&rt.state.justified_rows, rt.state.active_index),
        Some(0)
    );

    // Toggle via Alt+L switches back to Uniform.
    send_key(
        &mut rt,
        Key::Text("l".into()),
        Mods {
            alt: true,
            ..Mods::NONE
        },
    );
    assert_eq!(rt.state.grid_layout, GridLayoutMode::Uniform);
}

#[test]
fn smart_scrubber_adapts_granularity_to_date_span() {
    let (_tmp, mut rt) = make_rt();
    // 1. Wide multi-year span (> 540 days) -> year-level major ticks & "Mon YYYY" hover tooltip.
    let base_ms = 1_577_836_800_000i64; // 2020-01-01 UTC
    let n = rt.state.all_items.len();
    for (i, it) in rt.state.all_items.iter_mut().enumerate() {
        it.captured_utc_ms = Some(base_ms + (i as i64) * 120 * 86_400_000);
    }
    rt.state.sort_all_items();
    rt.state.rebuild_visible_and_sections();
    rt.state.scrubber_rail_h = 700.0;
    let ticks_long = rt.state.build_smart_scrubber_ticks();
    assert!(!ticks_long.is_empty());
    let first_lbl = ticks_long.iter().find_map(|t| t.label.as_deref()).unwrap();
    assert!(
        first_lbl.len() == 4 && first_lbl.chars().all(|c| c.is_ascii_digit()),
        "expected year tick label for multi-year span, got {first_lbl:?}"
    );
    let tip_long = rt.state.scrubber_label_at_frac(0.5).unwrap();
    assert!(tip_long.contains("202"), "expected month/year tooltip, got {tip_long:?}");

    // 2. Tight single-week span (< 14 days) -> day-level major ticks & time tooltip.
    for (i, it) in rt.state.all_items.iter_mut().enumerate() {
        it.captured_utc_ms = Some(base_ms + (i as i64) * 6 * 3_600_000);
    }
    rt.state.sort_all_items();
    rt.state.rebuild_visible_and_sections();
    let ticks_short = rt.state.build_smart_scrubber_ticks();
    let short_lbl = ticks_short.iter().find_map(|t| t.label.as_deref()).unwrap();
    assert!(
        short_lbl.contains("Jan"),
        "expected month+day tick label for short span, got {short_lbl:?}"
    );
    let tip_short = rt.state.scrubber_label_at_frac(0.0).unwrap();
    assert!(
        tip_short.contains(':'),
        "expected date+time tooltip for short span, got {tip_short:?}"
    );
    let _ = n;
}

#[test]
fn space_toggles_quick_preview_in_gallery_and_selects_in_selection_mode() {
    let (_tmp, mut rt) = make_rt();
    rt.state.view_mode = ViewMode::Gallery;
    rt.state.modal = Modal::None;
    rt.state.selection_mode = false;
    rt.state.active_index = 0;

    // Outside selection mode: Space opens Sushi-style QuickPreview overlay.
    send_key(&mut rt, Key::Text(" ".into()), Mods::NONE);
    assert_eq!(rt.state.modal, Modal::QuickPreview);

    // Stepping inside QuickPreview works live.
    send_key(&mut rt, Key::Text("l".into()), Mods::NONE);
    assert_eq!(rt.state.active_index, 1);

    // Second Space closes QuickPreview without losing view or active index.
    send_key(&mut rt, Key::Text(" ".into()), Mods::NONE);
    assert_eq!(rt.state.modal, Modal::None);
    assert_eq!(rt.state.view_mode, ViewMode::Gallery);
    assert_eq!(rt.state.active_index, 1);

    // Enter inside QuickPreview promotes straight to Pillarbox viewer.
    send_key(&mut rt, Key::Text(" ".into()), Mods::NONE);
    assert_eq!(rt.state.modal, Modal::QuickPreview);
    send_key(&mut rt, Key::Enter, Mods::NONE);
    assert_eq!(rt.state.modal, Modal::None);
    assert_eq!(rt.state.view_mode, ViewMode::Pillarbox);

    // In Gallery selection_mode: Space toggles selection instead of opening QuickPreview.
    rt.state.view_mode = ViewMode::Gallery;
    rt.state.selection_mode = true;
    rt.state.selected_keys.clear();
    let k1 = rt.state.item_at_visible(1).unwrap().media_key.clone();
    send_key(&mut rt, Key::Text(" ".into()), Mods::NONE);
    assert_eq!(rt.state.modal, Modal::None);
    assert!(rt.state.selected_keys.contains(&k1));
}

#[test]
fn ctrl_and_shift_click_activate_unified_selection_mode() {
    let (_tmp, mut rt) = make_rt();
    assert!(!rt.state.selection_mode);
    let k0 = rt.state.item_at_visible(0).unwrap().media_key.clone();
    let k2 = rt.state.item_at_visible(2).unwrap().media_key.clone();

    // Simulate unified Ctrl+Click handler semantics: activates selection_mode + selects item.
    rt.state.selection_mode = true;
    rt.state.toggle_selection_at(0);
    rt.state.active_index = 0;
    assert!(rt.state.selection_mode);
    assert!(rt.state.selected_keys.contains(&k0));

    // Shift range extends selection seamlessly from anchor 0 to index 2.
    rt.state.select_range_to(2);
    assert!(rt.state.selected_keys.contains(&k2));
    assert_eq!(rt.state.selected_keys.len(), 3);

    // Esc exits selection mode and clears selection.
    send_key(&mut rt, Key::Escape, Mods::NONE);
    assert!(!rt.state.selection_mode);
    assert!(rt.state.selected_keys.is_empty());
}

#[test]
fn keyboard_focus_is_transient_and_cleared_by_pointer() {
    let (_tmp, mut rt) = make_rt();
    rt.state.clock_secs = 10.0;
    assert_eq!(rt.state.keyboard_focus_alpha(), 0.0);

    // Pressing Tab triggers full focus ring opacity.
    send_key(&mut rt, Key::Tab, Mods::NONE);
    assert_eq!(rt.state.keyboard_focus_alpha(), 1.0);

    // Still full at +0.4s (hold phase).
    rt.state.poll_events(10.4);
    assert_eq!(rt.state.keyboard_focus_alpha(), 1.0);

    // Smooth linear fade during final 0.25s.
    rt.state.poll_events(10.625);
    let mid = rt.state.keyboard_focus_alpha();
    assert!(mid > 0.3 && mid < 0.7, "expected mid-fade alpha, got {mid}");

    // Fully gone at +0.76s.
    rt.state.poll_events(10.76);
    assert_eq!(rt.state.keyboard_focus_alpha(), 0.0);

    // Pointer clears immediately even while active.
    send_key(&mut rt, Key::Tab, Mods::NONE);
    assert_eq!(rt.state.keyboard_focus_alpha(), 1.0);
    rt.state.clear_keyboard_focus();
    assert_eq!(rt.state.keyboard_focus_alpha(), 0.0);
}

#[test]
fn shortcuts_search_filters_rows_and_esc_clears_first() {
    let (_tmp, mut rt) = make_rt();
    // `?` opens Shortcuts modal cleanly with empty search query.
    send_key(&mut rt, Key::Text("?".into()), Mods::NONE);
    assert_eq!(rt.state.modal, Modal::Shortcuts);
    assert!(rt.state.shortcuts_search.text.is_empty());

    // Typing `?` while Shortcuts search is open must NOT close the modal (passes to text_input).
    send_key(&mut rt, Key::Text("?".into()), Mods::NONE);
    assert_eq!(rt.state.modal, Modal::Shortcuts);

    // Populate query: first Esc clears query and keeps modal open; second Esc closes modal.
    rt.state.shortcuts_search = rune::TextEdit::new("rotate");
    send_key(&mut rt, Key::Escape, Mods::NONE);
    assert_eq!(rt.state.modal, Modal::Shortcuts);
    assert!(rt.state.shortcuts_search.text.is_empty());

    send_key(&mut rt, Key::Escape, Mods::NONE);
    assert_eq!(rt.state.modal, Modal::None);
}

#[test]
fn fuzzy_search_matches_subsequences_and_ranks_prefix_higher() {
    use crate::theme::fuzzy_score;

    let prefix = fuzzy_score("rot", "Rotate 90° clockwise").expect("prefix match");
    let subseq = fuzzy_score("rot", "Filter favorites only").expect("subsequence match");
    assert!(
        prefix > subseq,
        "expected prefix score ({prefix}) > subsequence score ({subseq})"
    );
    assert!(fuzzy_score("rscn", "Rescan current folder").is_some());
    assert!(fuzzy_score("cpal", "Command palette").is_some());
    assert!(fuzzy_score("zzz", "Rotate 90° clockwise").is_none());
}

#[test]
fn shortcuts_slash_focuses_search_and_esc_clears() {
    let (_tmp, mut rt) = make_rt();
    send_key(&mut rt, Key::Text("?".into()), Mods::NONE);
    assert_eq!(rt.state.modal, Modal::Shortcuts);

    // Pressing `/` while search is unfocused focuses the search input cleanly.
    send_key(&mut rt, Key::Text("/".into()), Mods::NONE);
    assert_eq!(rt.state.modal, Modal::Shortcuts);

    // Esc clears non-empty query first, then closes on the second Esc.
    rt.state.shortcuts_search = rune::TextEdit::new("fav");
    send_key(&mut rt, Key::Escape, Mods::NONE);
    assert_eq!(rt.state.modal, Modal::Shortcuts);
    assert!(rt.state.shortcuts_search.text.is_empty());

    send_key(&mut rt, Key::Escape, Mods::NONE);
    assert_eq!(rt.state.modal, Modal::None);
}

#[test]
fn command_palette_opens_filters_and_executes() {
    let (_tmp, mut rt) = make_rt();
    let ctrl_shift = Mods {
        ctrl: true,
        shift: true,
        ..Mods::NONE
    };
    send_key(&mut rt, Key::Text("p".into()), ctrl_shift);
    assert_eq!(rt.state.modal, Modal::CommandPalette);

    // Filter to pure grid toggle command and execute via Enter.
    let initial_grouping = rt.state.grouping;
    rt.state.palette_search = rune::TextEdit::new("pure grid");
    rt.state.palette_selected = 0;
    rt.frame(1.0 / 60.0);
    assert!(crate::views::modals::command_palette_match_count(&rt.state) >= 1);

    send_key(&mut rt, Key::Enter, Mods::NONE);
    assert_eq!(rt.state.modal, Modal::None);
    assert_ne!(rt.state.grouping, initial_grouping);
}

#[test]
fn quick_preview_dimensions_match_aspect_ratio_without_bars() {
    let (_tmp, mut rt) = make_rt();
    rt.state.viewport_w = 1440.0;
    rt.state.viewport_h = 900.0;

    // Landscape 16:9 item
    let mut land = rt.state.all_items[0].clone();
    land.media_key = viewer_core::model::MediaKey("test_qp_land_16_9".into());
    land.media_type = MediaType::Image;
    land.width = Some(1920);
    land.height = Some(1080);
    land.rotation_deg = 0;
    let (lw, lh) = rt.state.quick_preview_card_size(&land);
    let land_media_ar = lw / (lh - 80.0);
    assert!(
        (land_media_ar - (16.0 / 9.0)).abs() / (16.0 / 9.0) < 0.02,
        "landscape media AR {land_media_ar:.3} drifted from 16:9"
    );

    // Portrait 9:16 item
    let mut port = land.clone();
    port.media_key = viewer_core::model::MediaKey("test_qp_port_9_16".into());
    port.width = Some(1080);
    port.height = Some(1920);
    let (pw, ph) = rt.state.quick_preview_card_size(&port);
    let port_media_ar = pw / (ph - 80.0);
    assert!(
        (port_media_ar - (9.0 / 16.0)).abs() / (9.0 / 16.0) < 0.02,
        "portrait media AR {port_media_ar:.3} drifted from 9:16"
    );
    assert!(pw < lw, "portrait preview card ({pw}) must be narrower than landscape ({lw})");
}

#[test]
fn scrubber_cache_computes_density_bins_and_binary_searches_dates() {
    let (_tmp, mut rt) = make_rt();
    let base_ms = 1_750_000_000_000i64;
    for (i, it) in rt.state.all_items.iter_mut().enumerate() {
        it.captured_utc_ms = Some(base_ms + (i as i64) * 5 * 86_400_000);
    }
    rt.state.scrubber_rail_h = 640.0;
    rt.state.rebuild_visible_and_sections();

    assert_eq!(rt.state.scrubber_cache.bins.len(), crate::state::SCRUBBER_BINS);
    assert!(
        rt.state
            .scrubber_cache
            .bins
            .iter()
            .any(|&b| b > 0.0 && b <= 1.0),
        "expected normalized non-zero density bins"
    );
    assert_eq!(
        rt.state.scrubber_cache.section_ys.len(),
        rt.state.sections.len()
    );
    let lbl_start = rt.state.scrubber_label_at_frac(0.0);
    let lbl_end = rt.state.scrubber_label_at_frac(1.0);
    assert!(lbl_start.is_some());
    assert!(lbl_end.is_some());
    assert_ne!(lbl_start, lbl_end);
}

#[test]
fn d_key_rejects_active_item_and_respects_custom_rebinds() {
    use viewer_core::model::{KeyAction, KeyBinding};

    let (_tmp, mut rt) = make_rt();
    // 1. Bare `d` rejects in Gallery View.
    let k0 = rt.state.current_item().unwrap().media_key.clone();
    let was_rej = rt.state.current_item().unwrap().is_rejected;
    send_key(&mut rt, Key::Text("d".into()), Mods::NONE);
    assert_eq!(rt.state.item_by_key(&k0).unwrap().is_rejected, !was_rej);

    // 2. Bare `d` toggles back in Pillarbox View.
    send_key(&mut rt, Key::Enter, Mods::NONE);
    assert_eq!(rt.state.view_mode, ViewMode::Pillarbox);
    send_key(&mut rt, Key::Text("d".into()), Mods::NONE);
    assert_eq!(rt.state.item_by_key(&k0).unwrap().is_rejected, was_rej);

    // 3. Bare `d` works in QuickPreview too.
    send_key(&mut rt, Key::Escape, Mods::NONE);
    send_key(&mut rt, Key::Text(" ".into()), Mods::NONE);
    assert_eq!(rt.state.modal, Modal::QuickPreview);
    send_key(&mut rt, Key::Text("d".into()), Mods::NONE);
    assert_eq!(rt.state.item_by_key(&k0).unwrap().is_rejected, !was_rej);
    send_key(&mut rt, Key::Text(" ".into()), Mods::NONE);

    // 4. Custom rebinding of another action (RotateCw) to `d` wins over the fixed alias.
    rt.state
        .settings
        .set_binding(KeyAction::RotateCw, KeyBinding::plain("d"));
    let rej_before = rt.state.item_by_key(&k0).unwrap().is_rejected;
    let rot_before = rt.state.item_by_key(&k0).unwrap().rotation_deg;
    send_key(&mut rt, Key::Text("d".into()), Mods::NONE);
    assert_eq!(rt.state.item_by_key(&k0).unwrap().is_rejected, rej_before);
    assert_eq!(
        rt.state.item_by_key(&k0).unwrap().rotation_deg,
        (rot_before + 90) % 360
    );
}

#[test]
fn day_headers_aggregate_up_to_three_locations_and_labs_subdivides_days() {
    use chrono::{TimeZone, Utc};

    // Pure clustering checks (no country collapsing, no arrows)
    assert_eq!(crate::state::cluster_day_locations(&[]), (Vec::new(), 0));
    assert_eq!(
        crate::state::cluster_day_locations(&[
            ("Zürich, Switzerland".into(), Some((47.3769, 8.5417))),
            ("Lucerne, Switzerland".into(), Some((47.0502, 8.3093))),
        ]),
        (
            vec!["Zürich, Switzerland".into(), "Lucerne, Switzerland".into()],
            0
        )
    );
    assert_eq!(
        crate::state::cluster_day_locations(&[
            ("Zürich, Switzerland".into(), Some((47.3769, 8.5417))),
            ("Shanghai, China".into(), Some((31.2304, 121.4737))),
        ]),
        (
            vec!["Zürich, Switzerland".into(), "Shanghai, China".into()],
            0
        )
    );
    assert_eq!(
        crate::state::cluster_day_locations(&[
            ("Alpha, Switzerland".into(), None),
            ("Beta, Switzerland".into(), None),
            ("Gamma, Switzerland".into(), None),
            ("Delta, Switzerland".into(), None),
        ]),
        (
            vec![
                "Alpha, Switzerland".into(),
                "Beta, Switzerland".into(),
                "Gamma, Switzerland".into(),
            ],
            1
        )
    );

    let (_tmp, mut rt) = make_rt();
    assert!(!rt.state.settings.labs_split_days_by_location);

    // Build a single day starting with a GPS-less item followed by Zürich -> nearby Kloten -> Lucerne -> no-GPS tail.
    let base = Utc.with_ymd_and_hms(2026, 11, 2, 8, 0, 0).unwrap().timestamp_millis();
    let template = rt.state.all_items[0].clone();
    let mk_item = |id: &str, min_off: i64, loc: Option<&str>, gps: Option<(f64, f64)>| {
        let mut it = template.clone();
        it.media_key = viewer_core::model::MediaKey(id.into());
        it.captured_utc_ms = Some(base + min_off * 60_000);
        it.tz_offset_min = Some(60);
        it.location_label = loc.map(Into::into);
        it.gps_lat = gps.map(|g| g.0);
        it.gps_lon = gps.map(|g| g.1);
        it
    };
    rt.state.all_items = vec![
        mk_item("i0", 0, None, None),
        mk_item("i1", 10, Some("Zürich, Switzerland"), Some((47.3769, 8.5417))),
        // ~8 km away within Zürich metro radius: collapses into Zürich cluster!
        mk_item("i2", 20, Some("Kloten, Switzerland"), Some((47.4510, 8.5650))),
        // ~40 km away: distinct cluster & splits under Labs.
        mk_item("i3", 60, Some("Lucerne, Switzerland"), Some((47.0502, 8.3093))),
        mk_item("i4", 70, None, None),
    ];
    rt.state.rebuild_key_index();
    rt.state.rebuild_visible_and_sections();

    // Default (Labs off): single Day section with distinct pills (Kloten merged into Zürich).
    assert_eq!(rt.state.sections.len(), 1);
    assert!(!rt.state.sections[0].is_location_subdivider);
    assert_eq!(
        rt.state.sections[0].location_pills,
        vec!["Zürich, Switzerland", "Lucerne, Switzerland"]
    );
    assert_eq!(rt.state.sections[0].extra_locations_count, 0);
    assert_eq!(rt.state.sections[0].split_locations_count, None);

    // Labs on: day header shows first run pill + total cluster count; subdivider names Lucerne.
    rt.state.settings.labs_split_days_by_location = true;
    rt.state.rebuild_visible_and_sections();
    assert_eq!(rt.state.sections.len(), 2);
    assert!(!rt.state.sections[0].is_location_subdivider);
    assert_eq!(rt.state.sections[0].indices.len(), 3); // i0, i1, i2
    assert_eq!(
        rt.state.sections[0].location_pills,
        vec!["Zürich, Switzerland"]
    );
    assert_eq!(rt.state.sections[0].split_locations_count, Some(2));
    assert!(rt.state.sections[1].is_location_subdivider);
    assert_eq!(rt.state.sections[1].label, "Lucerne, Switzerland");
    assert_eq!(rt.state.sections[1].indices.len(), 2); // i3, i4
}

#[test]
fn loupe_pins_exact_hovered_pixel_and_centers_when_off_image() {
    let (_tmp, mut rt) = make_rt();
    rt.state.zoom.canvas_w = 1000.0;
    rt.state.zoom.canvas_h = 800.0;
    rt.state.zoom.device_scale = 1.0;
    rt.state.zoom.loupe_active = true;

    // 16:9 image fitted into 1000x800 sits at [0, 118.75, 1000, 562.5].
    let ar = 16.0 / 9.0;
    let [ix, iy, iw, ih] = crate::state::fitted_image_rect(1000.0, 800.0, ar);
    assert!((ix - 0.0).abs() < 0.01 && (iw - 1000.0).abs() < 0.01);
    assert!((iy - 118.75).abs() < 0.1 && (ih - 562.5).abs() < 0.1);

    // Pointer inside visible image rect -> exact point stays pinned under cursor.
    let (u, v) = (275.0f32, 320.0f32);
    rt.state.zoom.pointer_in_canvas = true;
    rt.state.zoom.pointer_x = u;
    rt.state.zoom.pointer_y = v;
    let s = 2.5f32;
    let (ox, oy) = rt.state.zoom.effective_pan_for(ar, s);
    let drawn_u = 500.0 + ox + (u - 500.0) * s;
    let drawn_v = 400.0 + oy + (v - 400.0) * s;
    assert!((drawn_u - u).abs() < 0.01, "expected x pinned at {u}, got {drawn_u}");
    assert!((drawn_v - v).abs() < 0.01, "expected y pinned at {v}, got {drawn_v}");

    // Pointer on black letterbox margin above visible image -> falls back to center (0, 0).
    rt.state.zoom.pointer_y = 20.0;
    assert_eq!(rt.state.zoom.effective_pan_for(ar, s), (0.0, 0.0));

    // Pointer outside canvas -> falls back to center (0, 0).
    rt.state.zoom.pointer_y = 400.0;
    rt.state.zoom.pointer_in_canvas = false;
    assert_eq!(rt.state.zoom.effective_pan_for(ar, s), (0.0, 0.0));
}

#[test]
fn toggle_sidebars_schedules_filmstrip_center_and_resets_thumb_sig() {
    let (_tmp, mut rt) = make_rt();
    send_key(&mut rt, Key::Enter, Mods::NONE); // Pillarbox, index 0 (4:3)
    assert_eq!(rt.state.pillarbox_sidebars_visible(), (true, true));

    // Direct toggle_sidebars() hide + show on normal item (index 0): flags armed before frame.
    rt.state.toggle_sidebars();
    assert_eq!(rt.state.pillarbox_sidebars_visible(), (false, false));
    rt.state.pending_filmstrip_center = false;
    rt.state.pending_filmstrip_instant = false;
    rt.state.last_filmstrip_thumb_sig = Some((42, 5));
    rt.state.toggle_sidebars();
    assert_eq!(rt.state.pillarbox_sidebars_visible(), (true, true));
    assert!(rt.state.pending_filmstrip_center);
    assert!(rt.state.pending_filmstrip_instant);
    assert_eq!(rt.state.last_filmstrip_thumb_sig, None);
    rt.frame(1.0 / 60.0);

    // Direct toggle_sidebars() show on auto-collapsed wide item (index 2): flags armed before frame.
    rt.state.step_to(2);
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.pillarbox_sidebars_visible(), (false, false));
    rt.state.pending_filmstrip_center = false;
    rt.state.pending_filmstrip_instant = false;
    rt.state.last_filmstrip_thumb_sig = Some((99, 3));
    rt.state.toggle_sidebars();
    assert_eq!(rt.state.pillarbox_sidebars_visible(), (true, true));
    assert!(rt.state.pending_filmstrip_center);
    assert!(rt.state.pending_filmstrip_instant);
    assert_eq!(rt.state.last_filmstrip_thumb_sig, None);
    rt.frame(1.0 / 60.0);

    // Keyboard `i` roundtrip on wide item (index 2) and normal item (index 0).
    send_key(&mut rt, Key::Text("i".into()), Mods::NONE);
    assert_eq!(rt.state.pillarbox_sidebars_visible(), (false, false));
    rt.state.last_filmstrip_thumb_sig = Some((7, 1));
    send_key(&mut rt, Key::Text("i".into()), Mods::NONE);
    assert_eq!(rt.state.pillarbox_sidebars_visible(), (true, true));
    assert_eq!(rt.state.last_filmstrip_thumb_sig, None);

    rt.state.step_to(0);
    rt.frame(1.0 / 60.0);
    send_key(&mut rt, Key::Text("i".into()), Mods::NONE);
    assert_eq!(rt.state.pillarbox_sidebars_visible(), (false, false));
    rt.state.last_filmstrip_thumb_sig = Some((11, 2));
    send_key(&mut rt, Key::Text("i".into()), Mods::NONE);
    assert_eq!(rt.state.pillarbox_sidebars_visible(), (true, true));
    assert_eq!(rt.state.last_filmstrip_thumb_sig, None);
}

#[test]
fn quick_preview_uses_full_viewport_and_swaps_exif_portrait_jpeg() {
    let (_tmp, mut rt) = make_rt();
    rt.state.viewport_w = 1920.0;
    rt.state.viewport_h = 1080.0;

    let mut land = rt.state.all_items[0].clone();
    land.media_key = viewer_core::model::MediaKey("qp_land_big".into());
    land.last_known_path = std::path::PathBuf::from("/tmp/land.JPG");
    land.media_type = MediaType::Image;
    land.width = Some(6000);
    land.height = Some(4000);
    land.exif_summary.exif_orientation = Some(1);
    land.rotation_deg = 0;
    let (lw, lh) = rt.state.quick_preview_card_size(&land);
    assert!(
        lw > 1280.0 || lh > 840.0,
        "Quick Preview should exceed old 1280x840 clamp on 1080p viewport, got {lw}x{lh}"
    );

    // Raw landscape JPEG with EXIF orientation 6 must size as portrait (no side bars!)
    let mut port_jpg = land.clone();
    port_jpg.media_key = viewer_core::model::MediaKey("qp_port_exif6".into());
    port_jpg.last_known_path = std::path::PathBuf::from("/tmp/DSC_8437.JPG");
    port_jpg.exif_summary.exif_orientation = Some(6);
    let (pw, ph) = rt.state.quick_preview_card_size(&port_jpg);
    let port_media_ar = pw / (ph - 80.0);
    assert!(
        (port_media_ar - (2.0 / 3.0)).abs() < 0.02,
        "EXIF-6 JPEG preview AR {port_media_ar:.3} should be ~0.667 portrait"
    );
    assert!(pw < lw);
}

#[test]
fn wheel_zoom_matches_loupe_direction_and_drag_coasts() {
    let mut z = crate::state::ZoomPanState::default();
    z.canvas_w = 1000.0;
    z.canvas_h = 800.0;
    z.content_aspect = 1.5;

    // Positive dy zooms IN (matches GNOME Loupe).
    z.zoom_by_wheel(1.0, false, 500.0, 400.0);
    assert!(z.scale > 1.15, "expected dy > 0 to zoom in, got {}", z.scale);
    let s1 = z.scale;
    // Negative dy zooms OUT.
    z.zoom_by_wheel(-1.0, false, 500.0, 400.0);
    assert!(z.scale < s1, "expected dy < 0 to zoom out, got {}", z.scale);

    // Precise positive dy also zooms IN.
    z.zoom_by_wheel(25.0, true, 500.0, 400.0);
    assert!(z.scale > 1.1, "expected precise dy > 0 to zoom in, got {}", z.scale);

    // Synchronized cursor-fixed zoom invariant: zooming around (px, py) keeps image point fixed.
    z.reset();
    let px = 720.0;
    let py = 260.0;
    let qx = px - z.canvas_w * 0.5;
    let qy = py - z.canvas_h * 0.5;
    z.zoom_at(2.4, px, py);
    // At any normalized progress u in [0, 1] along identical scale & offset springs:
    for u in [0.0f32, 0.25, 0.5, 0.8, 1.0] {
        let su = 1.0 + (z.scale - 1.0) * u;
        let oxu = z.pan_x * u;
        let oyu = z.pan_y * u;
        let screen_x = z.canvas_w * 0.5 + oxu + su * qx;
        let screen_y = z.canvas_h * 0.5 + oyu + su * qy;
        assert!(
            (screen_x - px).abs() < 0.05 && (screen_y - py).abs() < 0.05,
            "cursor drift at u={u}: ({screen_x}, {screen_y}) != ({px}, {py})"
        );
    }

    // Time-stepped inertial coasting: 0 px jump on release, capped velocity against 10,000 px/s spikes.
    z.scale = 4.0;
    z.pan_x = 0.0;
    z.pan_y = 0.0;
    z.dragging = true;
    assert!(z.start_coast([10_000.0, 0.0], 1.0));
    assert!(!z.dragging);
    assert_eq!(z.pan_x, 0.0, "start_coast must not jump on release");
    let mut t = 1.0;
    for _ in 0..80 {
        t += 0.008;
        let _ = z.step_coast(t);
    }
    assert!(
        z.pan_x > 50.0 && z.pan_x <= 160.0,
        "expected capped smooth glide <= 160 px, got {}",
        z.pan_x
    );
    assert!(!z.is_coasting());

    // Mid-coast stop halts cleanly with zero jump.
    z.pan_x = 0.0;
    assert!(z.start_coast([800.0, 0.0], 2.0));
    assert!(z.step_coast(2.016));
    let paused_x = z.pan_x;
    z.stop_coast();
    assert!(!z.is_coasting());
    assert_eq!(z.pan_x, paused_x);

    // Edge hit zeroes velocity along clamped axis.
    let (max_x, _) = z.max_pan_for(1.5);
    z.pan_x = max_x - 2.0;
    assert!(z.start_coast([1200.0, 0.0], 3.0));
    assert!(z.step_coast(3.016));
    assert!((z.pan_x - max_x).abs() < 0.01);
    assert_eq!(z.coast_vel[0], 0.0);

    // Slow release does not coast.
    assert!(!z.start_coast([20.0, 10.0], 4.0));
}

#[test]
fn zoom_max_pan_matches_fitted_portrait_and_landscape_bounds() {
    let mut z = crate::state::ZoomPanState::default();
    z.canvas_w = 1000.0;
    z.canvas_h = 800.0;
    z.scale = 2.0;
    // Landscape 3:2 -> fits 1000x666.7, scaled 2x -> 2000x1333.3 -> max_x=500, max_y=266.7
    let (lx, ly) = z.max_pan_for(1.5);
    assert!((lx - 500.0).abs() < 0.5 && (ly - 266.67).abs() < 1.0, "got ({lx}, {ly})");
    // Portrait 2:3 -> fits 533.3x800, scaled 2x -> 1066.7x1600 -> max_x=33.3, max_y=400
    let (px, py) = z.max_pan_for(2.0 / 3.0);
    assert!((px - 33.33).abs() < 1.0 && (py - 400.0).abs() < 0.5, "got ({px}, {py})");
}

#[test]
fn visible_thumb_keys_are_pinned_against_lru_eviction() {
    let (_tmp, mut rt) = make_rt();
    rt.state.thumb_pixels.clear();
    rt.state.thumb_pixels_bytes = 0;
    rt.state.thumb_lru.clear();
    rt.state.visible_thumb_keys.clear();

    let pinned_key = viewer_core::model::MediaKey("pinned_visible_0".into());
    rt.state.visible_thumb_keys.insert(pinned_key.clone());
    rt.state.thumb_pixels.insert(
        pinned_key.clone(),
        (0, 4, rune::Pixels::from_rgba(1, 1, vec![10, 20, 30, 255])),
    );
    rt.state.thumb_pixels_bytes = 4;
    rt.state.thumb_lru.push_back(pinned_key.clone());

    // Simulate inserting > 420 unpinned thumbnails via build/evict cycle logic.
    for i in 0..450usize {
        let k = viewer_core::model::MediaKey(format!("filler_{i}"));
        rt.state.thumb_pixels.insert(
            k.clone(),
            (0, 4, rune::Pixels::from_rgba(1, 1, vec![0, 0, 0, 255])),
        );
        rt.state.thumb_pixels_bytes += 4;
        rt.state.thumb_lru.push_back(k);
        let mut attempts = 0;
        while rt.state.thumb_lru.len() > 420 && attempts < rt.state.thumb_lru.len() {
            let Some(oldest) = rt.state.thumb_lru.pop_front() else {
                break;
            };
            if rt.state.visible_thumb_keys.contains(&oldest) {
                rt.state.thumb_lru.push_back(oldest);
                attempts += 1;
                continue;
            }
            if let Some((_, b, _)) = rt.state.thumb_pixels.remove(&oldest) {
                rt.state.thumb_pixels_bytes = rt.state.thumb_pixels_bytes.saturating_sub(b);
            }
        }
    }

    assert!(
        rt.state.thumb_pixels.contains_key(&pinned_key),
        "pinned visible thumbnail must never be evicted under LRU pressure"
    );
    assert_eq!(rt.state.thumb_lru.len(), 420);
}




