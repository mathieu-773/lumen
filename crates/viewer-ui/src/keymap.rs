//! Complete keyboard interaction handler matching specification §7.1–§7.4.
//!
//! Key guarantees:
//! - `q` is strictly a no-op in Gallery View (never quits).
//! - `Ctrl+Z` triggers Undo and NEVER triggers Hold-to-Loupe (`z`).
//! - Bare `z` ignores OS key-repeat `KeyDown` events and resets cleanly on key-up.

use rune::{Key, KeyEvent, Tx};
use viewer_core::model::CullingField;

use crate::state::{AppState, Modal, ViewMode};

pub fn handle_key_down(s: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let ctrl_or_cmd = ev.mods.ctrl || ev.mods.cmd;
    let alt = ev.mods.alt;
    let shift = ev.mods.shift;
    let no_mod = !ctrl_or_cmd && !alt && !shift && !ev.mods.logo;

    // 1. Global quit & undo/redo & modals (work in any view).
    if ev.is_command('q') {
        s.persist_window_state();
        tx.quit();
        return true;
    }
    if ev.is_command(',') {
        s.modal = if s.modal == Modal::Settings {
            Modal::None
        } else {
            Modal::Settings
        };
        return true;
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
        if s.modal != Modal::None {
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

    // `?` toggles shortcuts overlay even over modals.
    if matches!(&ev.key, Key::Text(t) if t == "?") && !ctrl_or_cmd && !alt {
        s.modal = if s.modal == Modal::Shortcuts {
            Modal::None
        } else {
            Modal::Shortcuts
        };
        return true;
    }

    // While a modal is open, absorb remaining shortcut keys cleanly.
    if s.modal != Modal::None {
        return false;
    }

    // 2. Quick Filters (`Alt+*`).
    if alt && !ctrl_or_cmd {
        if let Key::Text(t) = &ev.key {
            match t.to_ascii_lowercase().as_str() {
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
                    return true;
                }
                "x" => {
                    s.filter.reject = s.filter.reject.cycle();
                    s.rebuild_visible_and_sections();
                    return true;
                }
                "f" => {
                    s.filter.favorites_only = !s.filter.favorites_only;
                    s.rebuild_visible_and_sections();
                    return true;
                }
                "g" => {
                    s.toggle_pure_grid();
                    return true;
                }
                "d" => {
                    s.modal = Modal::DateFilter;
                    return true;
                }
                _ => {}
            }
        }
    }

    // 3. Hold-to-Loupe (`z`, bare key, ignore repeat & any modifier so Ctrl+Z never triggers!).
    if matches!(&ev.key, Key::Text(t) if t == "z") && no_mod {
        if matches!(
            s.view_mode,
            ViewMode::Pillarbox | ViewMode::Fullscreen { .. } | ViewMode::Compare { .. }
        ) {
            if tx.key_repeat() {
                return true;
            }
            if !s.zoom.loupe_active {
                s.zoom.loupe_active = true;
            }
            return true;
        }
    }

    // 4. View-switching & global unmodified shortcuts.
    if !ctrl_or_cmd && !alt {
        match &ev.key {
            Key::Tab => {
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
                        s.request_active_media();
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
            Key::Text(t) if t == "f" && !shift => {
                s.toggle_fullscreen(tx);
                return true;
            }
            Key::Text(t) if t.eq_ignore_ascii_case("f") && shift => {
                s.toggle_favorite_active();
                return true;
            }
            Key::Text(t) if t == "i" && !shift => {
                s.toggle_sidebars();
                return true;
            }
            Key::Text(t) if t == "c" && !shift => {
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
                return true;
            }
            Key::Text(t) if t == "e" && !shift => {
                s.modal = Modal::Export;
                return true;
            }
            Key::Text(t) if t == "x" && !shift => {
                s.toggle_reject_active();
                return true;
            }
            Key::Text(t) if t == "r" && !shift => {
                s.rotate_active(90);
                return true;
            }
            Key::Text(t) if t.eq_ignore_ascii_case("r") && shift => {
                s.rotate_active(-90);
                return true;
            }
            Key::Text(t) if t == "m" && !shift => {
                s.toggle_video_mute();
                return true;
            }
            Key::Text(t) if matches!(t.as_str(), "0" | "1" | "2" | "3" | "4" | "5") && !shift => {
                let rating = t.parse::<i64>().unwrap_or(0);
                if let Some(key) = s.active_culling_key() {
                    s.apply_culling(&key, CullingField::Rating, rating);
                }
                return true;
            }
            Key::Text(t) if t == " " => {
                if matches!(s.view_mode, ViewMode::Gallery) {
                    s.toggle_selection_at(s.active_index);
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
                }
                return true;
            }
            Key::Right => {
                if shift {
                    s.seek_video_relative(5_000);
                } else {
                    s.step_delta(1);
                }
                return true;
            }
            Key::Up => {
                let d = if matches!(s.view_mode, ViewMode::Gallery) {
                    -(s.gallery_cols as isize)
                } else {
                    -1
                };
                s.step_delta(d);
                return true;
            }
            Key::Down => {
                let d = if matches!(s.view_mode, ViewMode::Gallery) {
                    s.gallery_cols as isize
                } else {
                    1
                };
                s.step_delta(d);
                return true;
            }
            Key::Text(t) if t == "h" && !shift => {
                s.step_delta(-1);
                return true;
            }
            Key::Text(t) if t == "l" && !shift => {
                s.step_delta(1);
                return true;
            }
            Key::Text(t) if t == "k" && !shift => {
                let d = if matches!(s.view_mode, ViewMode::Gallery) {
                    -(s.gallery_cols as isize)
                } else {
                    -1
                };
                s.step_delta(d);
                return true;
            }
            Key::Text(t) if t == "j" && !shift => {
                let d = if matches!(s.view_mode, ViewMode::Gallery) {
                    s.gallery_cols as isize
                } else {
                    1
                };
                s.step_delta(d);
                return true;
            }
            Key::Home => {
                s.step_to(0);
                return true;
            }
            Key::Text(t) if t == "g" && !shift => {
                s.step_to(0);
                return true;
            }
            Key::End => {
                if !s.visible_indices.is_empty() {
                    s.step_to(s.visible_indices.len() - 1);
                }
                return true;
            }
            Key::Text(t) if t == "G" || (t.eq_ignore_ascii_case("g") && shift) => {
                if !s.visible_indices.is_empty() {
                    s.step_to(s.visible_indices.len() - 1);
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
