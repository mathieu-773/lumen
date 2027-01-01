//! Complete keyboard interaction handler with customizable keybindings, exact 2D grid navigation,
//! scroll persistence, filmstrip centering, and Hold-to-Loupe (`z`).
//!
//! Key guarantees:
//! - `q` is strictly a no-op in Gallery View (never quits).
//! - `Ctrl+Z` triggers Undo and NEVER triggers Hold-to-Loupe (`z`).
//! - Bare `z` ignores OS key-repeat `KeyDown` events and resets cleanly on key-up.

use rune::{Key, KeyEvent, Tx};
use viewer_core::model::{CullingField, KeyAction, KeyBinding};

use crate::state::{AppState, Modal, ViewMode};

fn dispatch_action(s: &mut AppState, action: KeyAction, tx: &mut Tx) -> bool {
    match action {
        KeyAction::ToggleFullscreen => {
            s.toggle_fullscreen(tx);
            true
        }
        KeyAction::ToggleSidebars => {
            s.toggle_sidebars();
            if matches!(s.view_mode, ViewMode::Pillarbox) && s.pillarbox_sidebars_visible().0 {
                tx.wake_after(std::time::Duration::from_millis(16));
            }
            true
        }
        KeyAction::Compare => {
            match s.view_mode.clone() {
                ViewMode::Gallery => {
                    if s.compare_select_mode {
                        s.compare_select_mode = false;
                        s.selected_keys.clear();
                    } else {
                        s.enter_compare_from_gallery();
                    }
                }
                ViewMode::Pillarbox => s.fast_compare_from_pillarbox(),
                ViewMode::Compare { .. } => s.step_back(tx),
                ViewMode::Fullscreen { .. } => {}
            }
            true
        }
        KeyAction::Export => {
            s.modal = Modal::Export;
            true
        }
        KeyAction::ToggleReject => {
            s.toggle_reject_active();
            true
        }
        KeyAction::ToggleFavorite => {
            s.toggle_favorite_active();
            true
        }
        KeyAction::ToggleRefocus => {
            s.toggle_refocus_active();
            true
        }
        KeyAction::RotateCw => {
            s.rotate_active(90);
            true
        }
        KeyAction::RotateCcw => {
            s.rotate_active(-90);
            true
        }
        KeyAction::ToggleMute => {
            s.toggle_video_mute();
            true
        }
        KeyAction::TogglePureGrid => {
            s.toggle_pure_grid();
            true
        }
        KeyAction::ToggleSortOrder => {
            s.toggle_sort_order();
            true
        }
        KeyAction::CycleRejectFilter => {
            s.filter.reject = s.filter.reject.cycle();
            s.rebuild_visible_and_sections();
            s.request_thumbnails_for_viewport();
            true
        }
        KeyAction::ToggleFavoriteFilter => {
            s.filter.favorites_only = !s.filter.favorites_only;
            s.rebuild_visible_and_sections();
            s.request_thumbnails_for_viewport();
            true
        }
        KeyAction::OpenDateFilter => {
            s.modal = Modal::DateFilter;
            true
        }
        KeyAction::ToggleGridLayout => {
            s.toggle_grid_layout();
            true
        }
    }
}

fn sync_nav_scroll(s: &mut AppState, tx: &mut Tx) {
    let Some(it) = s.current_item() else { return };
    let mk = it.media_key.as_str().to_string();
    match s.view_mode {
        ViewMode::Gallery => {
            tx.scroll_into_view_in("gallery-scroll", format!("tile-{mk}"));
        }
        ViewMode::Pillarbox => {
            tx.scroll_center_in("filmstrip-panel", format!("fs-{mk}"));
        }
        _ => {}
    }
}

pub fn handle_key_down(s: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let ctrl_or_cmd = ev.mods.ctrl || ev.mods.cmd;
    let alt = ev.mods.alt;
    let shift = ev.mods.shift;
    let no_mod = !ctrl_or_cmd && !alt && !shift && !ev.mods.logo;

    // 0. Live shortcut recording inside the Shortcuts modal.
    if let Some(action) = s.recording_shortcut {
        if ev.key == Key::Escape {
            s.recording_shortcut = None;
            return true;
        }
        if let Key::Text(t) = &ev.key {
            let key_lower = t.to_ascii_lowercase();
            // Avoid binding bare empty keys or overriding Escape.
            if !key_lower.is_empty() {
                let binding = KeyBinding {
                    key: key_lower,
                    ctrl: ctrl_or_cmd,
                    alt,
                    shift,
                };
                s.settings.set_binding(action, binding);
                s.recording_shortcut = None;
                s.apply_settings();
                s.show_toast(format!("Updated shortcut for {}", action.label()), 2.0);
                return true;
            }
        }
        return true;
    }

    // 1. Global quit, command palette, rescan, settings, undo/redo & modals (work in any view).
    if ev.is_command('q') {
        s.persist_window_state();
        tx.quit();
        return true;
    }
    if (ev.is_command('p') || (ctrl_or_cmd && matches!(&ev.key, Key::Text(t) if t.eq_ignore_ascii_case("p"))))
        && shift
    {
        if s.modal == Modal::CommandPalette {
            s.palette_search.clear();
            s.palette_selected = 0;
            s.modal = Modal::None;
        } else {
            s.recording_shortcut = None;
            s.shortcuts_search.clear();
            s.palette_search.clear();
            s.palette_selected = 0;
            s.modal = Modal::CommandPalette;
            tx.focus_when_shown("palette-search", false);
        }
        return true;
    }
    if ev.key == Key::Function(5)
        || ((ev.is_command('r')
            || (ctrl_or_cmd && matches!(&ev.key, Key::Text(t) if t.eq_ignore_ascii_case("r"))))
            && shift)
    {
        s.rescan_current_folder();
        s.show_toast("Rescanning folder…", 1.8);
        return true;
    }
    if ev.is_command(',') {
        if s.modal == Modal::Shortcuts {
            s.shortcuts_search.clear();
        }
        if s.modal == Modal::CommandPalette {
            s.palette_search.clear();
            s.palette_selected = 0;
        }
        s.modal = if s.modal == Modal::Settings {
            Modal::None
        } else {
            Modal::Settings
        };
        return true;
    }
    // Shortcuts modal with live search bar: `/` focuses search, Esc clears query first then closes.
    if s.modal == Modal::Shortcuts {
        if ev.key == Key::Escape {
            if !s.shortcuts_search.text.is_empty() {
                s.shortcuts_search.clear();
            } else {
                s.recording_shortcut = None;
                s.modal = Modal::None;
            }
            return true;
        }
        if matches!(&ev.key, Key::Text(t) if t == "/")
            && !ctrl_or_cmd
            && !alt
            && tx.focused() != Some("shortcuts-search")
        {
            tx.focus("shortcuts-search", false);
            return true;
        }
        return false;
    }
    // Command palette modal: Esc clears then closes, arrows/Ctrl+J/K select, Enter runs.
    if s.modal == Modal::CommandPalette {
        let count = crate::views::modals::command_palette_match_count(s);
        if ev.key == Key::Escape {
            if !s.palette_search.text.is_empty() {
                s.palette_search.clear();
                s.palette_selected = 0;
            } else {
                s.modal = Modal::None;
            }
            return true;
        }
        if ev.key == Key::Up
            || ev.is_command('k')
            || (ctrl_or_cmd && matches!(&ev.key, Key::Text(t) if t.eq_ignore_ascii_case("k")))
        {
            if count > 0 {
                s.palette_selected = if s.palette_selected == 0 {
                    count - 1
                } else {
                    s.palette_selected - 1
                };
            }
            return true;
        }
        if ev.key == Key::Down
            || ev.is_command('j')
            || (ctrl_or_cmd && matches!(&ev.key, Key::Text(t) if t.eq_ignore_ascii_case("j")))
        {
            if count > 0 {
                s.palette_selected = (s.palette_selected + 1) % count;
            }
            return true;
        }
        if ev.key == Key::Enter {
            crate::views::modals::execute_selected_command(s, tx);
            return true;
        }
        return false;
    }
    if ev.is_command('z') {
        if shift {
            s.redo();
        } else {
            s.undo();
        }
        return true;
    }
    if ev.is_command('y') {
        s.redo();
        return true;
    }
    if ctrl_or_cmd && matches!(&ev.key, Key::Text(t) if t.eq_ignore_ascii_case("a"))
        || ev.is_command('a')
    {
        if matches!(s.view_mode, ViewMode::Gallery) && s.modal == Modal::None {
            if s.compare_select_mode {
                let stills: Vec<_> = s
                    .visible_indices
                    .iter()
                    .filter_map(|&idx| s.all_items.get(idx))
                    .filter(|i| i.media_type == viewer_core::model::MediaType::Image)
                    .take(4)
                    .map(|i| i.media_key.clone())
                    .collect();
                s.selected_keys = stills.into_iter().collect();
            } else {
                s.selected_keys = s
                    .visible_indices
                    .iter()
                    .filter_map(|&idx| s.all_items.get(idx))
                    .map(|i| i.media_key.clone())
                    .collect();
            }
            return true;
        }
    }

    // Escape precedence: modal -> clear selection / compare select -> step back.
    if ev.key == Key::Escape {
        if s.modal == Modal::QuickPreview {
            s.toggle_quick_preview();
            return true;
        }
        if s.modal != Modal::None {
            s.recording_shortcut = None;
            s.modal = Modal::None;
            return true;
        }
        if matches!(s.view_mode, ViewMode::Gallery) {
            if s.compare_select_mode {
                s.compare_select_mode = false;
                s.selected_keys.clear();
                return true;
            }
            if !s.selected_keys.is_empty() || s.selection_mode {
                s.selected_keys.clear();
                s.selection_mode = false;
                return true;
            }
            return false;
        }
        s.step_back(tx);
        return true;
    }

    // `?` opens shortcuts overlay (when not already typing inside Shortcuts search).
    if matches!(&ev.key, Key::Text(t) if t == "?") && !ctrl_or_cmd && !alt {
        s.recording_shortcut = None;
        s.shortcuts_search.clear();
        s.modal = Modal::Shortcuts;
        tx.focus_when_shown("shortcuts-search", false);
        return true;
    }

    // Live Sushi-style QuickPreview overlay controls (dismiss, promote, navigate, cull).
    if s.modal == Modal::QuickPreview {
        // Allow customizable culling/mute/fullscreen shortcuts inside QuickPreview first.
        if let Key::Text(t) = &ev.key {
            let key_lower = t.to_ascii_lowercase();
            for action in [
                KeyAction::ToggleFullscreen,
                KeyAction::ToggleReject,
                KeyAction::ToggleFavorite,
                KeyAction::ToggleRefocus,
                KeyAction::RotateCw,
                KeyAction::RotateCcw,
                KeyAction::ToggleMute,
            ] {
                if s.settings
                    .binding_for(action)
                    .matches(&key_lower, ctrl_or_cmd, alt, shift)
                {
                    if action == KeyAction::ToggleFullscreen {
                        s.modal = Modal::None;
                        s.view_mode = ViewMode::Fullscreen {
                            return_to: crate::state::ReturnView::Gallery,
                        };
                        tx.set_full_screen(true);
                        s.request_active_media();
                        return true;
                    }
                    return dispatch_action(s, action, tx);
                }
            }
        }
        if !ctrl_or_cmd && !alt {
            match &ev.key {
                Key::Text(t) if t == " " && !shift => {
                    s.toggle_quick_preview();
                    return true;
                }
                Key::Text(t) if t == "q" && !shift => {
                    s.toggle_quick_preview();
                    return true;
                }
                Key::Text(t) if t == "d" && !shift => {
                    s.toggle_reject_active();
                    return true;
                }
                Key::Enter => {
                    s.modal = Modal::None;
                    s.view_mode = ViewMode::Pillarbox;
                    s.pending_filmstrip_center = true;
                    s.pending_filmstrip_instant = true;
                    s.request_active_media();
                    if let Some(it) = s.current_item() {
                        tx.scroll_center_in_instant(
                            "filmstrip-panel",
                            format!("fs-{}", it.media_key.as_str()),
                        );
                    }
                    return true;
                }
                Key::Text(t) if matches!(t.as_str(), "0" | "1" | "2" | "3" | "4" | "5") && !shift => {
                    let rating = t.parse::<i64>().unwrap_or(0);
                    if let Some(key) = s.active_culling_key() {
                        s.apply_culling(&key, CullingField::Rating, rating);
                    }
                    return true;
                }
                Key::Left | Key::Up => {
                    s.step_delta(-1);
                    sync_nav_scroll(s, tx);
                    return true;
                }
                Key::Right | Key::Down => {
                    s.step_delta(1);
                    sync_nav_scroll(s, tx);
                    return true;
                }
                Key::Text(t) if (t == "h" || t == "k") && !shift => {
                    s.step_delta(-1);
                    sync_nav_scroll(s, tx);
                    return true;
                }
                Key::Text(t) if (t == "l" || t == "j") && !shift => {
                    s.step_delta(1);
                    sync_nav_scroll(s, tx);
                    return true;
                }
                Key::Home => {
                    s.step_to(0);
                    sync_nav_scroll(s, tx);
                    return true;
                }
                Key::Text(t) if t == "g" && !shift => {
                    s.step_to(0);
                    sync_nav_scroll(s, tx);
                    return true;
                }
                Key::End => {
                    if !s.visible_indices.is_empty() {
                        s.step_to(s.visible_indices.len() - 1);
                        sync_nav_scroll(s, tx);
                    }
                    return true;
                }
                Key::Text(t) if t == "G" || (t.eq_ignore_ascii_case("g") && shift) => {
                    if !s.visible_indices.is_empty() {
                        s.step_to(s.visible_indices.len() - 1);
                        sync_nav_scroll(s, tx);
                    }
                    return true;
                }
                _ => {}
            }
        }
        return true;
    }

    // While another modal is open, absorb remaining shortcut keys cleanly.
    if s.modal != Modal::None {
        return false;
    }

    // 2. Viewer zoom shortcuts (`Ctrl+0` reset, `+`/`=` zoom in, `-` zoom out).
    let in_viewer = matches!(
        s.view_mode,
        ViewMode::Pillarbox | ViewMode::Fullscreen { .. } | ViewMode::Compare { .. }
    );
    if in_viewer {
        if ev.is_command('0') {
            s.zoom.reset();
            return true;
        }
        if !ctrl_or_cmd && !alt {
            if matches!(&ev.key, Key::Text(t) if t == "+" || t == "=") {
                s.zoom
                    .zoom_at(1.25, s.zoom.canvas_w * 0.5, s.zoom.canvas_h * 0.5);
                s.request_full_res_1to1_if_zoomed();
                return true;
            }
            if matches!(&ev.key, Key::Text(t) if t == "-") {
                s.zoom
                    .zoom_at(1.0 / 1.25, s.zoom.canvas_w * 0.5, s.zoom.canvas_h * 0.5);
                return true;
            }
        }
    }

    // 3. Customizable keybindings (checked before fixed unmodified defaults so user overrides win).
    if let Key::Text(t) = &ev.key {
        let key_lower = t.to_ascii_lowercase();
        for action in KeyAction::ALL {
            let binding = s.settings.binding_for(action);
            if binding.matches(&key_lower, ctrl_or_cmd, alt, shift) {
                return dispatch_action(s, action, tx);
            }
        }
    }

    // 4. Fixed quick rating filters (`Alt+0..5`).
    if alt && !ctrl_or_cmd {
        if let Key::Text(t) = &ev.key {
            match t.as_str() {
                "0" => {
                    s.clear_filters();
                    return true;
                }
                "1" | "2" | "3" | "4" | "5" => {
                    let n = t.parse::<u8>().unwrap_or(1);
                    s.filter.min_rating = if s.filter.min_rating == Some(n) {
                        None
                    } else {
                        Some(n)
                    };
                    s.filter.unrated_only = false;
                    s.rebuild_visible_and_sections();
                    s.request_thumbnails_for_viewport();
                    return true;
                }
                _ => {}
            }
        }
    }

    // 5. Hold-to-Loupe (`z`, bare key, ignore repeat & any modifier so Ctrl+Z never triggers!).
    if matches!(&ev.key, Key::Text(t) if t == "z") && no_mod && in_viewer {
        if tx.key_repeat() {
            return true;
        }
        if !s.zoom.loupe_active {
            s.zoom.stop_coast();
            s.zoom.loupe_active = true;
            s.zoom.loupe_started_at = s.clock_secs;
            s.request_full_res_1to1_if_zoomed();
        }
        return true;
    }

    // 6. Fixed navigation, selection, and culling keys.
    if !ctrl_or_cmd && !alt {
        match &ev.key {
            Key::Tab => {
                s.mark_keyboard_focus();
                match &mut s.view_mode {
                    ViewMode::Gallery => {
                        s.gallery_focus = if shift {
                            s.gallery_focus.prev()
                        } else {
                            s.gallery_focus.next()
                        };
                    }
                    ViewMode::Pillarbox => {
                        s.pillarbox_focus = if shift {
                            s.pillarbox_focus.prev()
                        } else {
                            s.pillarbox_focus.next()
                        };
                    }
                    ViewMode::Compare {
                        keys, focused_pane, ..
                    } if !keys.is_empty() => {
                        let len = keys.len();
                        *focused_pane = if shift {
                            (*focused_pane + len - 1) % len
                        } else {
                            (*focused_pane + 1) % len
                        };
                    }
                    _ => {}
                }
                return true;
            }
            Key::Enter => {
                if matches!(s.view_mode, ViewMode::Gallery) {
                    if s.compare_select_mode {
                        s.confirm_compare_selection();
                    } else if !s.visible_indices.is_empty() {
                        s.view_mode = ViewMode::Pillarbox;
                        s.pending_filmstrip_center = true;
                        s.pending_filmstrip_instant = true;
                        s.request_active_media();
                        if let Some(it) = s.current_item() {
                            tx.scroll_center_in_instant(
                                "filmstrip-panel",
                                format!("fs-{}", it.media_key.as_str()),
                            );
                        }
                    }
                    return true;
                }
            }
            Key::Text(t) if t == "q" && !shift => {
                // Spec §7.1: explicit NO-OP in Gallery View!
                if !matches!(s.view_mode, ViewMode::Gallery) {
                    s.step_back(tx);
                }
                return true;
            }
            Key::Text(t) if matches!(t.as_str(), "0" | "1" | "2" | "3" | "4" | "5") && !shift => {
                let rating = t.parse::<i64>().unwrap_or(0);
                if let Some(key) = s.active_culling_key() {
                    s.apply_culling(&key, CullingField::Rating, rating);
                }
                return true;
            }
            Key::Text(t) if t == "d" && !shift => {
                s.toggle_reject_active();
                return true;
            }
            Key::Text(t) if t == "," && !shift && in_viewer => {
                if s.current_item()
                    .is_some_and(|i| i.media_type == viewer_core::model::MediaType::Video)
                {
                    s.step_video_frame(-1);
                    return true;
                }
            }
            Key::Text(t) if t == "." && !shift && in_viewer => {
                if s.current_item()
                    .is_some_and(|i| i.media_type == viewer_core::model::MediaType::Video)
                {
                    s.step_video_frame(1);
                    return true;
                }
            }
            Key::Text(t) if t == " " => {
                if matches!(s.view_mode, ViewMode::Gallery) {
                    if s.selection_mode || s.compare_select_mode {
                        s.toggle_selection_at(s.active_index);
                    } else {
                        s.toggle_quick_preview();
                    }
                    return true;
                }
                if let Some(it) = s.current_item() {
                    if it.media_type == viewer_core::model::MediaType::Video {
                        s.toggle_video_play();
                        return true;
                    }
                }
            }
            // Navigation: Vim (`h/j/k/l`, `g`, `G`) + Arrows + Home/End
            Key::Left => {
                if shift {
                    s.seek_video_relative(-5_000);
                } else {
                    s.step_delta(-1);
                    sync_nav_scroll(s, tx);
                }
                return true;
            }
            Key::Right => {
                if shift {
                    s.seek_video_relative(5_000);
                } else {
                    s.step_delta(1);
                    sync_nav_scroll(s, tx);
                }
                return true;
            }
            Key::Up => {
                if matches!(s.view_mode, ViewMode::Gallery) {
                    s.step_grid_vertical(-1);
                } else {
                    s.step_delta(-1);
                }
                sync_nav_scroll(s, tx);
                return true;
            }
            Key::Down => {
                if matches!(s.view_mode, ViewMode::Gallery) {
                    s.step_grid_vertical(1);
                } else {
                    s.step_delta(1);
                }
                sync_nav_scroll(s, tx);
                return true;
            }
            Key::Text(t) if t == "h" && !shift => {
                s.step_delta(-1);
                sync_nav_scroll(s, tx);
                return true;
            }
            Key::Text(t) if t == "l" && !shift => {
                s.step_delta(1);
                sync_nav_scroll(s, tx);
                return true;
            }
            Key::Text(t) if t == "k" && !shift => {
                if matches!(s.view_mode, ViewMode::Gallery) {
                    s.step_grid_vertical(-1);
                } else {
                    s.step_delta(-1);
                }
                sync_nav_scroll(s, tx);
                return true;
            }
            Key::Text(t) if t == "j" && !shift => {
                if matches!(s.view_mode, ViewMode::Gallery) {
                    s.step_grid_vertical(1);
                } else {
                    s.step_delta(1);
                }
                sync_nav_scroll(s, tx);
                return true;
            }
            Key::Home => {
                s.step_to(0);
                sync_nav_scroll(s, tx);
                return true;
            }
            Key::Text(t) if t == "g" && !shift => {
                s.step_to(0);
                sync_nav_scroll(s, tx);
                return true;
            }
            Key::End => {
                if !s.visible_indices.is_empty() {
                    s.step_to(s.visible_indices.len() - 1);
                    sync_nav_scroll(s, tx);
                }
                return true;
            }
            Key::Text(t) if t == "G" || (t.eq_ignore_ascii_case("g") && shift) => {
                if !s.visible_indices.is_empty() {
                    s.step_to(s.visible_indices.len() - 1);
                    sync_nav_scroll(s, tx);
                }
                return true;
            }
            _ => {}
        }
    }

    false
}

pub fn handle_key_up(s: &mut AppState, ev: &KeyEvent, _tx: &mut Tx) -> bool {
    if matches!(&ev.key, Key::Text(t) if t.eq_ignore_ascii_case("z")) {
        if s.zoom.loupe_active {
            s.zoom.loupe_active = false;
            return true;
        }
    }
    false
}
