//! Centered modal overlays: GTK4/Adwaita Settings (`Ctrl+,`), fixed-height fuzzy-searchable
//! Keyboard Shortcuts (`?`), Command Palette (`Ctrl+Shift+P`), Smart Export (`e`),
//! Date Filter (`Alt+d`), and aspect-ratio-fitted Quick Preview (`Space`).

use rune::{Color, Cursor, El, FileDialogOptions, SurfaceFit, Tx, col, el, row, text, text_input};
use viewer_core::logging::global_log_handle;
use viewer_core::metadata::timestamp::format_dual_time;
use viewer_core::model::{
    ExportFormat, GridLayoutMode, KeyAction, MediaType, SortOrder, TimelineGrouping,
    format_file_size,
};

use crate::icons;
use crate::state::{AppState, Modal, ReturnView, ViewMode};
use crate::theme;

#[derive(Clone, Copy)]
struct PaletteCommand {
    id: &'static str,
    label: &'static str,
    subtitle: &'static str,
    keycaps: &'static [&'static str],
    icon: &'static rune::Icon,
}

const PALETTE_COMMANDS: &[PaletteCommand] = &[
    PaletteCommand {
        id: "rescan",
        label: "Rescan current folder",
        subtitle: "Discover new files and prune deleted entries",
        keycaps: &["F5"],
        icon: &icons::REFRESH,
    },
    PaletteCommand {
        id: "open_folder",
        label: "Open folder…",
        subtitle: "Choose a directory of photos and videos",
        keycaps: &[],
        icon: &icons::FOLDER_OPEN,
    },
    PaletteCommand {
        id: "toggle_subfolders",
        label: "Toggle subfolders",
        subtitle: "Show or hide media inside nested directories",
        keycaps: &[],
        icon: &icons::FOLDER_TREE,
    },
    PaletteCommand {
        id: "toggle_pure_grid",
        label: "Toggle pure grid / timeline grouping",
        subtitle: "Switch between date headers and continuous grid",
        keycaps: &["ALT", "G"],
        icon: &icons::GRID_UNIFORM,
    },
    PaletteCommand {
        id: "toggle_layout",
        label: "Toggle uniform / aspect grid",
        subtitle: "Preserve native aspect ratios in justified rows",
        keycaps: &["ALT", "L"],
        icon: &icons::GRID_JUSTIFIED,
    },
    PaletteCommand {
        id: "toggle_sort",
        label: "Toggle oldest / newest sort",
        subtitle: "Reverse timeline capture order",
        keycaps: &["ALT", "S"],
        icon: &icons::SORT_DESC,
    },
    PaletteCommand {
        id: "cycle_reject_filter",
        label: "Cycle reject filter",
        subtitle: "All, Hide Rejected, or Rejected Only",
        keycaps: &["ALT", "X"],
        icon: &icons::FILTER_X,
    },
    PaletteCommand {
        id: "toggle_fav_filter",
        label: "Filter favorites only",
        subtitle: "Show only favorited media",
        keycaps: &["ALT", "F"],
        icon: &icons::HEART,
    },
    PaletteCommand {
        id: "clear_filters",
        label: "Clear all filters",
        subtitle: "Reset rating, reject, favorite, and date filters",
        keycaps: &["ALT", "0"],
        icon: &icons::CLOSE,
    },
    PaletteCommand {
        id: "date_filter",
        label: "Date range filter",
        subtitle: "Limit gallery to a capture date window",
        keycaps: &["ALT", "D"],
        icon: &icons::CALENDAR,
    },
    PaletteCommand {
        id: "compare",
        label: "Compare mode",
        subtitle: "Compare 2 to 4 images side by side",
        keycaps: &["C"],
        icon: &icons::COLUMNS_2,
    },
    PaletteCommand {
        id: "export",
        label: "Smart export",
        subtitle: "Export TXT, CSV, or XMP sidecars",
        keycaps: &["E"],
        icon: &icons::EXPORT_OUT,
    },
    PaletteCommand {
        id: "quick_preview",
        label: "Quick preview",
        subtitle: "Toggle aspect-fitted preview overlay",
        keycaps: &["SPACE"],
        icon: &icons::MAXIMIZE,
    },
    PaletteCommand {
        id: "shortcuts",
        label: "Keyboard shortcuts",
        subtitle: "Search and customize keybindings",
        keycaps: &["?"],
        icon: &icons::KEYBOARD,
    },
    PaletteCommand {
        id: "settings",
        label: "Settings",
        subtitle: "Preferences, caches, and diagnostics",
        keycaps: &["CTRL", ","],
        icon: &icons::SETTINGS,
    },
    PaletteCommand {
        id: "clear_cache",
        label: "Clear thumbnail cache",
        subtitle: "Delete cached WebP thumbnails and regenerate on demand",
        keycaps: &[],
        icon: &icons::TRASH,
    },
    PaletteCommand {
        id: "toggle_reject",
        label: "Toggle reject flag",
        subtitle: "Mark or unmark active item as rejected / discard (X or D)",
        keycaps: &["X"],
        icon: &icons::X_CIRCLE,
    },
    PaletteCommand {
        id: "toggle_fav",
        label: "Toggle favorite flag",
        subtitle: "Mark or unmark active item as favorite",
        keycaps: &["SHIFT", "F"],
        icon: &icons::HEART_FILLED,
    },
    PaletteCommand {
        id: "rotate_cw",
        label: "Rotate 90° clockwise",
        subtitle: "Non-destructive rotation stored in SQLite",
        keycaps: &["R"],
        icon: &icons::ROTATE_CW,
    },
    PaletteCommand {
        id: "rotate_reset",
        label: "Reset rotation",
        subtitle: "Restore active item back to 0°",
        keycaps: &[],
        icon: &icons::ROTATE_CW,
    },
    PaletteCommand {
        id: "toggle_mute",
        label: "Mute / unmute video audio",
        subtitle: "Toggle audio output for video playback",
        keycaps: &["M"],
        icon: &icons::VOLUME_OFF,
    },
    PaletteCommand {
        id: "undo",
        label: "Undo last culling action",
        subtitle: "Revert rating, flag, or rotation change",
        keycaps: &["CTRL", "Z"],
        icon: &icons::REFRESH,
    },
    PaletteCommand {
        id: "redo",
        label: "Redo culling action",
        subtitle: "Reapply reverted culling change",
        keycaps: &["CTRL", "SHIFT", "Z"],
        icon: &icons::REFRESH,
    },
];

fn filtered_palette_commands(query: &str) -> Vec<&'static PaletteCommand> {
    let mut scored: Vec<(i32, usize, &'static PaletteCommand)> = PALETTE_COMMANDS
        .iter()
        .enumerate()
        .filter_map(|(idx, cmd)| {
            let s_label = theme::fuzzy_score(query, cmd.label);
            let s_sub = theme::fuzzy_score(query, cmd.subtitle).map(|s| s - 40);
            let s_keys = theme::fuzzy_score(query, &cmd.keycaps.join(" ")).map(|s| s - 20);
            let best = [s_label, s_sub, s_keys].into_iter().flatten().max()?;
            Some((best, idx, cmd))
        })
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    scored.into_iter().map(|(_, _, c)| c).collect()
}

pub fn command_palette_match_count(s: &AppState) -> usize {
    filtered_palette_commands(&s.palette_search.text).len()
}

pub fn execute_selected_command(s: &mut AppState, tx: &mut Tx) {
    let matches = filtered_palette_commands(&s.palette_search.text);
    if matches.is_empty() {
        return;
    }
    let idx = s.palette_selected.min(matches.len() - 1);
    let id = matches[idx].id;
    s.palette_search.clear();
    s.palette_selected = 0;
    s.modal = Modal::None;
    run_palette_command(id, s, tx);
}

fn run_palette_command(id: &str, s: &mut AppState, tx: &mut Tx) {
    match id {
        "rescan" => {
            s.rescan_current_folder();
            s.show_toast("Rescanning folder…", 1.8);
        }
        "open_folder" => {
            tx.open_folder(FileDialogOptions::default(), |s: &mut AppState, res, _| {
                if let Ok(Some(path)) = res {
                    s.open_folder(path);
                }
            });
        }
        "toggle_subfolders" => s.toggle_subfolders(),
        "toggle_pure_grid" => s.toggle_pure_grid(),
        "toggle_layout" => s.toggle_grid_layout(),
        "toggle_sort" => s.toggle_sort_order(),
        "cycle_reject_filter" => {
            s.filter.reject = s.filter.reject.cycle();
            s.rebuild_visible_and_sections();
            s.request_thumbnails_for_viewport();
        }
        "toggle_fav_filter" => {
            s.filter.favorites_only = !s.filter.favorites_only;
            s.rebuild_visible_and_sections();
            s.request_thumbnails_for_viewport();
        }
        "clear_filters" => s.clear_filters(),
        "date_filter" => s.modal = Modal::DateFilter,
        "compare" => match s.view_mode.clone() {
            ViewMode::Gallery => s.enter_compare_from_gallery(),
            ViewMode::Pillarbox => s.fast_compare_from_pillarbox(),
            _ => {}
        },
        "export" => s.modal = Modal::Export,
        "quick_preview" => s.toggle_quick_preview(),
        "shortcuts" => {
            s.shortcuts_search.clear();
            s.modal = Modal::Shortcuts;
            tx.focus_when_shown("shortcuts-search", false);
        }
        "settings" => s.modal = Modal::Settings,
        "clear_cache" => {
            if let Some(ref eng) = s.engine {
                eng.send(viewer_core::engine::CoreCommand::ClearThumbnailCache);
            } else {
                s.show_toast("Thumbnail cache cleared", 2.0);
            }
        }
        "toggle_reject" => s.toggle_reject_active(),
        "toggle_fav" => s.toggle_favorite_active(),
        "rotate_cw" => s.rotate_active(90),
        "rotate_reset" => s.reset_rotation_active(),
        "toggle_mute" => s.toggle_video_mute(),
        "undo" => s.undo(),
        "redo" => s.redo(),
        _ => {}
    }
}

pub fn build_modal(s: &AppState) -> Option<El> {
    let dialog = match s.modal {
        Modal::None => return None,
        Modal::Settings => build_settings_dialog(s),
        Modal::Shortcuts => build_shortcuts_dialog(s),
        Modal::Export => build_export_dialog(s),
        Modal::DateFilter => build_date_filter_dialog(s),
        Modal::QuickPreview => build_quick_preview_dialog(s),
        Modal::CommandPalette => build_command_palette_dialog(s),
    };

    let is_qp = s.modal == Modal::QuickPreview;
    let scrim_pad = if is_qp { 20.0 } else { 24.0 };
    let mut scrim = el()
        .key("modal-scrim")
        .w_full()
        .h_full()
        .px(scrim_pad)
        .py(scrim_pad)
        .absolute(0.0, 0.0)
        .center()
        .fill(theme::bg_scrim());
    if is_qp {
        scrim = scrim
            .transition(rune::Transition::none())
            .instant_changes();
    }
    Some(
        scrim
            .on_press(|s: &mut AppState| {
                s.clear_keyboard_focus();
                if s.modal == Modal::QuickPreview {
                    s.toggle_quick_preview();
                } else {
                    if s.modal == Modal::Shortcuts {
                        s.shortcuts_search.clear();
                    }
                    if s.modal == Modal::CommandPalette {
                        s.palette_search.clear();
                        s.palette_selected = 0;
                    }
                    s.recording_shortcut = None;
                    s.modal = Modal::None;
                }
            })
            .child({
                let mut wrap = el().key("modal-dialog-wrap");
                if s.modal == Modal::QuickPreview {
                    wrap = wrap.w_full().h_full().center();
                }
                wrap.on_press(|_: &mut AppState| { /* stop propagation */ })
                    .child(dialog)
            }),
    )
}

fn build_quick_preview_dialog(s: &AppState) -> El {
    let Some(item) = s.current_item() else {
        return el().key("quick-preview-empty");
    };
    let (card_w, card_h) = s.quick_preview_card_size(item);
    let compact = card_w < 540.0;
    let media_w = card_w;
    let media_h = (card_h - 80.0).max(160.0);

    let dual = format_dual_time(
        item.captured_utc_ms,
        item.tz_offset_min,
        item.timestamp_source,
        s.settings.home_timezone.as_deref(),
    );
    let cam = item
        .camera_display_name()
        .unwrap_or_else(|| "Unknown camera".to_string());
    let loc = item
        .location_label
        .as_deref()
        .filter(|l| !l.is_empty())
        .unwrap_or("No location");

    let media_el = if item.media_type == MediaType::Video {
        if let Some((vk, player)) = s.video_player.as_ref() {
            if vk == &item.media_key {
                let meta_rot = item.exif_summary.video_rotation_deg.unwrap_or(0);
                let mut rot_deg = (meta_rot + item.rotation_deg) % 360;
                if let (Some((nw, nh)), Some((iw, ih))) =
                    (player.natural_size(), item.effective_dimensions())
                {
                    if meta_rot % 180 == 90 && (nw >= nh) == (iw >= ih) {
                        rot_deg = item.rotation_deg % 360;
                    }
                }
                let mut vid = el().key("qp-video").video(player, SurfaceFit::Fit);
                if rot_deg % 180 == 90 {
                    vid = vid
                        .w(media_h)
                        .h(media_w)
                        .rotate((rot_deg as f32).to_radians());
                    el().w_full().h_full().center().child(vid)
                } else {
                    vid = vid.w_full().h_full();
                    if rot_deg != 0 {
                        vid = vid.rotate((rot_deg as f32).to_radians());
                    }
                    vid
                }
            } else {
                qp_fallback_image(s, item, media_w, media_h)
            }
        } else {
            qp_fallback_image(s, item, media_w, media_h)
        }
    } else {
        qp_fallback_image(s, item, media_w, media_h)
    };

    let header = row()
        .w_full()
        .h(42.0)
        .px(12.0)
        .gap(7.0)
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
            el().px(5.0)
                .py(2.0)
                .radius(4.0)
                .fill(theme::bg_elevated())
                .child(
                    text(item.format_badge())
                        .font(theme::caption_style())
                        .color(theme::text_secondary()),
                ),
        )
        .child(if compact {
            el()
        } else {
            text(format!(
                "{} / {}",
                theme::format_thousands(s.active_index + 1),
                theme::format_thousands(s.visible_indices.len().max(1))
            ))
            .font(theme::small_style())
            .color(theme::text_muted())
        })
        .child(
            qp_action_btn(
                "qp-open-inspector",
                None,
                if compact { "Open" } else { "Inspector" },
                "ENTER",
            )
            .on_press(|s: &mut AppState, tx: &mut Tx| {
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
            }),
        )
        .child(
            qp_action_btn(
                "qp-open-fullscreen",
                Some(&icons::MAXIMIZE),
                if compact { "" } else { "Full" },
                "F",
            )
            .on_press(|s: &mut AppState, tx: &mut Tx| {
                s.modal = Modal::None;
                s.view_mode = ViewMode::Fullscreen {
                    return_to: ReturnView::Gallery,
                };
                tx.set_full_screen(true);
                s.request_active_media();
            }),
        )
        .child(
            qp_action_btn(
                "qp-close",
                Some(&icons::CLOSE),
                if compact { "" } else { "Close" },
                "SPACE",
            )
            .on_press(|s: &mut AppState| s.toggle_quick_preview()),
        );

    let mut footer = row()
        .w_full()
        .h(36.0)
        .px(12.0)
        .gap(10.0)
        .items_center()
        .child(
            row()
                .gap(5.0)
                .items_center()
                .child(icons::svg(&icons::CALENDAR, 12.5, theme::text_muted()))
                .child(
                    text(dual.local_line)
                        .font(theme::small_style())
                        .color(theme::text_secondary())
                        .truncate(),
                ),
        )
        .child(
            row()
                .gap(5.0)
                .items_center()
                .child(icons::svg(&icons::MAP_PIN, 12.5, theme::text_muted()))
                .child(
                    text(loc.to_string())
                        .font(theme::small_style())
                        .color(if item.location_label.is_some() {
                            theme::text_secondary()
                        } else {
                            theme::text_muted()
                        })
                        .truncate()
                        .shrink(),
                ),
        );

    if !compact {
        footer = footer.child(
            row()
                .gap(5.0)
                .items_center()
                .child(icons::svg(
                    if item.media_type == MediaType::Video {
                        &icons::VIDEO
                    } else {
                        &icons::CAMERA
                    },
                    12.5,
                    theme::text_muted(),
                ))
                .child(
                    text(cam)
                        .font(theme::small_style())
                        .color(theme::text_muted())
                        .truncate()
                        .shrink(),
                ),
        );
    }

    footer = footer.child(el().grow(1.0));

    if item.rating > 0 {
        footer = footer.child(
            text("★".repeat(item.rating as usize))
                .font(theme::small_style())
                .color(theme::star_gold()),
        );
    }
    if item.is_favorite {
        footer = footer.child(icons::svg(&icons::HEART_FILLED, 13.0, theme::heart_coral()));
    }
    if item.is_rejected {
        footer = footer.child(
            row()
                .gap(4.0)
                .items_center()
                .child(icons::svg(&icons::X_CIRCLE, 13.0, theme::reject_red()))
                .child(
                    text("Rejected")
                        .font(theme::caption_style())
                        .color(theme::reject_red()),
                ),
        );
    }
    if item.media_type == MediaType::Video {
        let playing = s.video_is_playing();
        footer = footer
            .child(
                row()
                    .gap(4.0)
                    .items_center()
                    .child(icons::svg(
                        if playing { &icons::PAUSE } else { &icons::PLAY },
                        12.5,
                        theme::text_secondary(),
                    ))
                    .child(
                        text(if playing { "Playing" } else { "Paused" })
                            .font(theme::caption_style())
                            .color(theme::text_secondary()),
                    ),
            )
            .child(
                theme::interactive_subtle(el().key("qp-mute").px(6.0).py(2.0).radius(4.0))
                    .on_press(|s: &mut AppState| s.toggle_video_mute())
                    .child(icons::svg(
                        if s.settings.muted {
                            &icons::VOLUME_OFF
                        } else {
                            &icons::VOLUME_ON
                        },
                        13.0,
                        theme::text_secondary(),
                    )),
            );
    }

    col()
        .key("quick-preview-modal")
        .w(card_w)
        .h(card_h)
        .frame_motion(rune::Anim::INSTANT)
        .radius(12.0)
        .clip_rounded(12.0)
        .fill(theme::bg_surface())
        .border(1.0, theme::border_strong())
        .child(header)
        .child(el().w_full().h(1.0).fill(theme::border_subtle()))
        .child(
            el().grow(1.0)
                .w_full()
                .min_h(0.0)
                .fill(theme::bg_canvas())
                .child(media_el),
        )
        .child(el().w_full().h(1.0).fill(theme::border_subtle()))
        .child(footer)
}

fn qp_fallback_image(
    s: &AppState,
    item: &viewer_core::model::MediaItem,
    media_w: f32,
    media_h: f32,
) -> El {
    match s.full_for(item) {
        Some((px, baked_rot)) => {
            let rot_delta = (item.rotation_deg as i32 - baked_rot as i32).rem_euclid(360);
            let mut m = el().key("qp-image").pixels_fit(px, SurfaceFit::Fit);
            if rot_delta % 180 == 90 {
                m = m
                    .w(media_h)
                    .h(media_w)
                    .rotate((rot_delta as f32).to_radians());
                el().w_full().h_full().center().child(m)
            } else {
                m = m.w_full().h_full();
                if rot_delta != 0 {
                    m = m.rotate((rot_delta as f32).to_radians());
                }
                m
            }
        }
        None => el()
            .key("qp-loading")
            .w_full()
            .h_full()
            .center()
            .child(
                text("Loading preview…")
                    .font(theme::body_style())
                    .color(theme::text_muted()),
            ),
    }
}

fn qp_action_btn(
    key: &'static str,
    icon: Option<&'static rune::Icon>,
    label: &'static str,
    cap: &'static str,
) -> El {
    let mut r = row().gap(5.0).items_center();
    if let Some(ic) = icon {
        r = r.child(icons::svg(ic, 12.5, theme::text_secondary()));
    }
    if !label.is_empty() {
        r = r.child(
            text(label)
                .font(theme::small_style())
                .color(theme::text_secondary()),
        );
    }
    r = r.child(theme::keycap_inline(cap));

    theme::interactive_surface(
        el().key(key)
            .px(7.0)
            .py(3.5)
            .radius(6.0)
            .fill(theme::bg_elevated())
            .border(1.0, theme::border_subtle()),
        theme::bg_hover(),
        theme::bg_pressed(),
    )
    .child(r)
}

/// GTK4 / Adwaita PreferencesGroup-style Settings dialog with grouped cards, pill switches,
/// and a pinned bottom action bar.
fn build_settings_dialog(s: &AppState) -> El {
    let log_dir = global_log_handle()
        .map(|h| h.log_dir().display().to_string())
        .unwrap_or_else(|| s.paths.logs_dir().display().to_string());
    let latest_log = global_log_handle()
        .map(|h| h.latest_log_path().display().to_string())
        .unwrap_or_else(|| s.paths.log_file_path().display().to_string());
    let log_copied = s.is_log_copied();
    let modal_h = (s.viewport_h - 100.0).clamp(520.0, 760.0);

    let group_library = pref_group(
        "Library & Window",
        vec![
            pref_toggle_row(
                "set-subfolders",
                "Include subfolders by default",
                "Recursively index nested directories when opening a folder",
                s.settings.default_include_subfolders,
                |s| {
                    s.settings.default_include_subfolders = !s.settings.default_include_subfolders;
                    s.apply_settings();
                },
            ),
            pref_row(
                "Default timeline grouping",
                "How photos and videos are bucketed in Gallery View",
                row().gap(4.0).children(TimelineGrouping::ALL.into_iter().map(|g| {
                    let active = s.settings.default_grouping == g;
                    chip(g.label(), active).on_press(move |s: &mut AppState| {
                        s.settings.default_grouping = g;
                        s.set_grouping(g);
                        s.apply_settings();
                    })
                })),
            ),
            pref_row(
                "Default grid layout",
                "Uniform square tiles or aspect-ratio-preserving rows",
                row()
                    .gap(4.0)
                    .child(
                        chip(
                            "Uniform",
                            s.settings.default_grid_layout == GridLayoutMode::Uniform,
                        )
                        .on_press(|s: &mut AppState| {
                            s.settings.default_grid_layout = GridLayoutMode::Uniform;
                            s.set_grid_layout(GridLayoutMode::Uniform);
                            s.apply_settings();
                        }),
                    )
                    .child(
                        chip(
                            "Aspect",
                            s.settings.default_grid_layout == GridLayoutMode::Justified,
                        )
                        .on_press(|s: &mut AppState| {
                            s.settings.default_grid_layout = GridLayoutMode::Justified;
                            s.set_grid_layout(GridLayoutMode::Justified);
                            s.apply_settings();
                        }),
                    ),
            ),
            pref_row(
                "Default sort order",
                "Chronological direction for timeline browsing",
                row()
                    .gap(4.0)
                    .child(
                        chip(
                            "Oldest first",
                            s.settings.default_sort_order == SortOrder::Ascending,
                        )
                        .on_press(|s: &mut AppState| {
                            s.settings.default_sort_order = SortOrder::Ascending;
                            if s.sort_order != SortOrder::Ascending {
                                s.toggle_sort_order();
                            }
                            s.apply_settings();
                        }),
                    )
                    .child(
                        chip(
                            "Newest first",
                            s.settings.default_sort_order == SortOrder::Descending,
                        )
                        .on_press(|s: &mut AppState| {
                            s.settings.default_sort_order = SortOrder::Descending;
                            if s.sort_order != SortOrder::Descending {
                                s.toggle_sort_order();
                            }
                            s.apply_settings();
                        }),
                    ),
            ),
            pref_toggle_row(
                "set-maximized",
                "Remember maximized window state",
                "Restore maximized state on launch",
                s.settings.remember_maximized,
                |s| {
                    s.settings.remember_maximized = !s.settings.remember_maximized;
                    s.apply_settings();
                },
            ),
        ],
    );

    let group_perf = pref_group(
        "Performance & Cache",
        vec![
            pref_row(
                "RAM frame cache budget",
                "Decoded display frames kept in RAM for instant stepping",
                row()
                    .gap(8.0)
                    .items_center()
                    .child(small_btn("ram-dec", "−").on_press(|s: &mut AppState| {
                        s.settings.ram_cache_budget_mb =
                            s.settings.ram_cache_budget_mb.saturating_sub(256).max(256);
                        s.apply_settings();
                    }))
                    .child(
                        text(if s.settings.ram_cache_budget_mb < 1024 {
                            format!("{} MB", s.settings.ram_cache_budget_mb)
                        } else {
                            format!(
                                "{:.1} GB",
                                s.settings.ram_cache_budget_mb as f32 / 1024.0
                            )
                        })
                        .font(theme::body_medium_style())
                        .color(theme::text_primary()),
                    )
                    .child(small_btn("ram-inc", "+").on_press(|s: &mut AppState| {
                        s.settings.ram_cache_budget_mb =
                            (s.settings.ram_cache_budget_mb + 256).min(8192);
                        s.apply_settings();
                    })),
            ),
            pref_row(
                "Disk thumbnail LRU cap",
                "Maximum space used by 640 px WebP thumbnails on disk",
                row()
                    .gap(8.0)
                    .items_center()
                    .child(small_btn("disk-dec", "−").on_press(|s: &mut AppState| {
                        s.settings.disk_thumb_cap_mb =
                            s.settings.disk_thumb_cap_mb.saturating_sub(512).max(512);
                        s.apply_settings();
                    }))
                    .child(
                        text(format!(
                            "{:.1} GB",
                            s.settings.disk_thumb_cap_mb as f32 / 1024.0
                        ))
                        .font(theme::body_medium_style())
                        .color(theme::text_primary()),
                    )
                    .child(small_btn("disk-inc", "+").on_press(|s: &mut AppState| {
                        s.settings.disk_thumb_cap_mb =
                            (s.settings.disk_thumb_cap_mb + 512).min(16384);
                        s.apply_settings();
                    })),
            ),
            pref_row(
                "Background worker threads",
                "Parallel decode workers (lower values reduce memory arenas)",
                row()
                    .gap(8.0)
                    .items_center()
                    .child(small_btn("wrk-dec", "−").on_press(|s: &mut AppState| {
                        s.settings.worker_threads = s.settings.worker_threads.saturating_sub(1).max(1);
                        s.apply_settings();
                    }))
                    .child(
                        text(s.settings.worker_threads.to_string())
                            .font(theme::body_medium_style())
                            .color(theme::text_primary()),
                    )
                    .child(small_btn("wrk-inc", "+").on_press(|s: &mut AppState| {
                        s.settings.worker_threads = (s.settings.worker_threads + 1).min(8);
                        s.apply_settings();
                    })),
            ),
        ],
    );

    let group_display = pref_group(
        "Display & Playback",
        vec![
            pref_row(
                "Home timezone",
                "Secondary reference clock shown in the inspector",
                row().gap(4.0).children(
                    [
                        ("System", None),
                        ("Zurich", Some("Europe/Zurich")),
                        ("Shanghai", Some("Asia/Shanghai")),
                        ("UTC", Some("UTC")),
                    ]
                    .into_iter()
                    .map(|(lbl, val)| {
                        let active = s.settings.home_timezone.as_deref() == val;
                        chip(lbl, active).on_press(move |s: &mut AppState| {
                            s.settings.home_timezone = val.map(Into::into);
                            s.apply_settings();
                        })
                    }),
                ),
            ),
            pref_row(
                "Auto-collapse aspect ratio",
                "Hide sidebars automatically for wide panoramas above this ratio",
                row()
                    .gap(8.0)
                    .items_center()
                    .child(small_btn("ar-dec", "−").on_press(|s: &mut AppState| {
                        s.settings.auto_collapse_aspect_ratio =
                            (s.settings.auto_collapse_aspect_ratio - 0.05).max(1.30);
                        s.apply_settings();
                    }))
                    .child(
                        text(format!("{:.2}", s.settings.auto_collapse_aspect_ratio))
                            .font(theme::body_medium_style())
                            .color(theme::text_primary()),
                    )
                    .child(small_btn("ar-inc", "+").on_press(|s: &mut AppState| {
                        s.settings.auto_collapse_aspect_ratio =
                            (s.settings.auto_collapse_aspect_ratio + 0.05).min(2.50);
                        s.apply_settings();
                    })),
            ),
            pref_toggle_row(
                "set-hud-pill",
                "Fullscreen HUD pill",
                "Briefly show index and filename while stepping in fullscreen",
                s.settings.fullscreen_hud_pill,
                |s| {
                    s.settings.fullscreen_hud_pill = !s.settings.fullscreen_hud_pill;
                    s.apply_settings();
                },
            ),
            pref_toggle_row(
                "set-autoplay-videos",
                "Autoplay videos",
                "Start video playback automatically on open",
                s.settings.autoplay_videos,
                |s| {
                    s.settings.autoplay_videos = !s.settings.autoplay_videos;
                    s.apply_settings();
                },
            ),
        ],
    );

    let group_labs = pref_group(
        "Labs",
        vec![
            pref_toggle_row(
                "set-labs-split-loc",
                "Subdivide days by location",
                "Experimental · insert a divider when city-level location changes within a day",
                s.settings.labs_split_days_by_location,
                |s| {
                    s.settings.labs_split_days_by_location = !s.settings.labs_split_days_by_location;
                    s.apply_settings();
                    s.rebuild_visible_and_sections();
                    s.request_thumbnails_for_viewport();
                },
            ),
            pref_toggle_row(
                "set-labs-rgb-hist",
                "RGB overlay histogram",
                "Experimental · show a debounced RGB histogram at the bottom of the inspector",
                s.settings.labs_rgb_histogram,
                |s| {
                    s.settings.labs_rgb_histogram = !s.settings.labs_rgb_histogram;
                    s.apply_settings();
                    if s.settings.labs_rgb_histogram {
                        s.request_active_media();
                    } else {
                        s.pending_hist = None;
                        s.rgb_hist_cache.clear();
                    }
                },
            ),
        ],
    );

    let group_diag = pref_group(
        "Diagnostics",
        vec![pref_row(
            "Log verbosity",
            "Structured JSONL diagnostic log level",
            row()
                .gap(4.0)
                .child(
                    chip("INFO", s.settings.log_level.eq_ignore_ascii_case("info")).on_press(
                        |s: &mut AppState| {
                            s.settings.log_level = "info".into();
                            s.apply_settings();
                        },
                    ),
                )
                .child(
                    chip("DEBUG", s.settings.log_level.eq_ignore_ascii_case("debug")).on_press(
                        |s: &mut AppState| {
                            s.settings.log_level = "debug".into();
                            s.apply_settings();
                        },
                    ),
                ),
        )],
    );

    let footer = row()
        .w_full()
        .h(52.0)
        .px(20.0)
        .gap(8.0)
        .items_center()
        .fill(theme::bg_surface())
        .child(
            text(format!(
                "Thumbnail cache · {} on disk",
                format_file_size(s.disk_cache_bytes)
            ))
            .font(theme::small_style())
            .color(theme::text_muted())
            .grow(1.0)
            .truncate(),
        )
        .child(
            theme::interactive_surface(
                el().key("btn-clear-thumb-cache")
                    .px(10.0)
                    .py(5.0)
                    .radius(6.0)
                    .fill(theme::reject_soft())
                    .border(1.0, theme::reject_red()),
                theme::reject_soft(),
                theme::bg_pressed(),
            )
            .on_press(|s: &mut AppState| {
                if let Some(ref eng) = s.engine {
                    eng.send(viewer_core::engine::CoreCommand::ClearThumbnailCache);
                } else {
                    s.show_toast("Thumbnail cache cleared", 2.0);
                }
            })
            .child(
                row()
                    .gap(5.0)
                    .items_center()
                    .child(icons::svg(&icons::TRASH, 12.5, theme::reject_red()))
                    .child(
                        text("Clear Cache")
                            .font(theme::small_style())
                            .color(theme::text_primary()),
                    ),
            ),
        )
        .child(
            theme::interactive_surface(
                el().key("btn-open-logs")
                    .px(10.0)
                    .py(5.0)
                    .radius(6.0)
                    .fill(theme::bg_elevated())
                    .border(1.0, theme::border_subtle()),
                theme::bg_hover(),
                theme::bg_pressed(),
            )
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                let url = format!("file://{log_dir}");
                let _ = tx.open_url(&url);
                s.show_toast("Opened log folder", 2.0);
            })
            .child(
                row()
                    .gap(5.0)
                    .items_center()
                    .child(icons::svg(&icons::FOLDER_OPEN, 12.5, theme::text_secondary()))
                    .child(
                        text("Open Logs")
                            .font(theme::small_style())
                            .color(theme::text_primary()),
                    ),
            ),
        )
        .child(
            theme::interactive_surface(
                el().key("btn-copy-log-path")
                    .px(10.0)
                    .py(5.0)
                    .radius(6.0)
                    .fill(theme::bg_elevated())
                    .border(
                        1.0,
                        if log_copied {
                            theme::success_green()
                        } else {
                            theme::border_subtle()
                        },
                    ),
                theme::bg_hover(),
                theme::bg_pressed(),
            )
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                tx.copy(&latest_log);
                s.copied_log_until = Some(s.clock_secs + 1.5);
            })
            .child(
                row()
                    .gap(5.0)
                    .items_center()
                    .child(icons::svg(
                        if log_copied {
                            &icons::CHECK
                        } else {
                            &icons::COPY
                        },
                        12.5,
                        if log_copied {
                            theme::success_green()
                        } else {
                            theme::text_secondary()
                        },
                    ))
                    .child(
                        text(if log_copied { "Copied" } else { "Copy Log Path" })
                            .font(theme::small_style())
                            .color(if log_copied {
                                theme::success_green()
                            } else {
                                theme::text_primary()
                            }),
                    ),
            ),
        );

    let scroll_body = col()
        .gap(16.0)
        .w_full()
        .child(group_library)
        .child(group_perf)
        .child(group_display)
        .child(group_labs)
        .child(group_diag);

    col()
        .key("settings-modal")
        .w(700.0)
        .h(modal_h)
        .radius(12.0)
        .clip_rounded(12.0)
        .fill(theme::bg_surface())
        .border(1.0, theme::border_strong())
        .child(modal_header("Settings"))
        .child(el().w_full().h(1.0).fill(theme::border_subtle()))
        .child(
            col()
                .grow(1.0)
                .w_full()
                .min_h(0.0)
                .px(20.0)
                .py(16.0)
                .scroll(rune::ScrollSpec::default())
                .child(scroll_body),
        )
        .child(el().w_full().h(1.0).fill(theme::border_subtle()))
        .child(footer)
}

enum FixedKeySpec {
    Sequence(&'static [&'static str]),
    Alternatives(&'static [&'static [&'static str]]),
    AlternativeSequences(&'static [&'static [&'static str]]),
}

impl FixedKeySpec {
    fn search_blob(&self) -> String {
        match self {
            Self::Sequence(ks) => ks.join(" ").to_ascii_lowercase(),
            Self::Alternatives(alts) => alts
                .iter()
                .map(|c| c.join("+"))
                .collect::<Vec<_>>()
                .join(" ")
                .to_ascii_lowercase(),
            Self::AlternativeSequences(seqs) => seqs
                .iter()
                .map(|s| s.join(" "))
                .collect::<Vec<_>>()
                .join(" ")
                .to_ascii_lowercase(),
        }
    }

    fn render(&self) -> El {
        match self {
            Self::Sequence(ks) => theme::keycap_sequence(ks),
            Self::Alternatives(alts) => theme::keycap_alternatives(alts),
            Self::AlternativeSequences(seqs) => {
                let mut r = row().gap(5.0).items_center();
                for (i, seq) in seqs.iter().enumerate() {
                    if i > 0 {
                        r = r.child(
                            text("/")
                                .font(theme::small_style())
                                .color(theme::text_muted()),
                        );
                    }
                    r = r.child(theme::keycap_sequence(seq));
                }
                r
            }
        }
    }
}

fn build_shortcuts_dialog(s: &AppState) -> El {
    let query = s.shortcuts_search.text.trim();
    let modal_h = (s.viewport_h - 120.0).clamp(480.0, 740.0);

    let search_bar = row()
        .key("shortcuts-search-wrap")
        .w_full()
        .px(10.0)
        .py(7.0)
        .gap(8.0)
        .items_center()
        .radius(8.0)
        .fill(theme::bg_canvas())
        .border(1.0, theme::border_strong())
        .child(icons::svg(&icons::SEARCH, 14.0, theme::text_muted()))
        .child(
            text_input(&s.shortcuts_search, theme::body_style())
                .key("shortcuts-search")
                .placeholder("Search shortcuts…", theme::text_muted())
                .color(theme::text_primary())
                .single_line()
                .caret_color(theme::accent_bright())
                .selection_color(theme::accent_soft())
                .grow(1.0)
                .on_edit(|s: &mut AppState| &mut s.shortcuts_search),
        )
        .child(if !query.is_empty() {
            theme::interactive_subtle(el().key("shortcuts-search-clear").px(4.0).py(2.0).radius(4.0))
                .on_press(|s: &mut AppState| s.shortcuts_search.clear())
                .child(icons::svg(&icons::CLOSE, 13.0, theme::text_muted()))
        } else {
            theme::keycap_inline("/")
        });

    let plain_d_claimed = KeyAction::ALL.into_iter().any(|a| {
        a != KeyAction::ToggleReject && s.settings.binding_for(a).matches("d", false, false, false)
    });
    let mut custom_scored: Vec<(i32, usize, KeyAction, Vec<String>)> = KeyAction::ALL
        .into_iter()
        .enumerate()
        .filter_map(|(i, action)| {
            let binding = s.settings.binding_for(action);
            let parts = binding.keycap_parts();
            let s_lbl = theme::fuzzy_score(query, action.label());
            let s_k = theme::fuzzy_score(query, &parts.join("+")).map(|v| v - 10);
            let s_ks = theme::fuzzy_score(query, &parts.join(" ")).map(|v| v - 10);
            let s_alias = (action == KeyAction::ToggleReject
                && binding.matches("x", false, false, false)
                && !plain_d_claimed)
                .then(|| theme::fuzzy_score(query, "d discard"))
                .flatten()
                .map(|v| v - 10);
            let score = [s_lbl, s_k, s_ks, s_alias].into_iter().flatten().max()?;
            Some((score, i, action, parts))
        })
        .collect();
    if !query.is_empty() {
        custom_scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    }

    let fixed_rows: &[(&str, FixedKeySpec)] = &[
        (
            "Navigate grid / step media",
            FixedKeySpec::AlternativeSequences(&[&["H", "J", "K", "L"], &["←", "↓", "↑", "→"]]),
        ),
        (
            "Jump to start / end",
            FixedKeySpec::Alternatives(&[&["G"], &["SHIFT", "G"]]),
        ),
        ("Command palette", FixedKeySpec::Alternatives(&[&["CTRL", "SHIFT", "P"]])),
        (
            "Rescan current folder",
            FixedKeySpec::Alternatives(&[&["F5"], &["CTRL", "SHIFT", "R"]]),
        ),
        (
            "Quick preview (Gallery)",
            FixedKeySpec::Sequence(&["SPACE"]),
        ),
        (
            "Open inspector / confirm compare",
            FixedKeySpec::Sequence(&["ENTER"]),
        ),
        ("Step back / dismiss modal", FixedKeySpec::Sequence(&["ESC"])),
        (
            "Step video frame back / forward",
            FixedKeySpec::Alternatives(&[&[","], &["."]]),
        ),
        (
            "Seek video ±5 seconds",
            FixedKeySpec::Alternatives(&[&["SHIFT", "←"], &["SHIFT", "→"]]),
        ),
        (
            "Quit Lumen",
            FixedKeySpec::Alternatives(&[&["CTRL", "Q"]]),
        ),
        (
            "Undo / redo",
            FixedKeySpec::Alternatives(&[&["CTRL", "Z"], &["CTRL", "SHIFT", "Z"]]),
        ),
        ("Hold 1:1 focus loupe", FixedKeySpec::Sequence(&["Z"])),
        (
            "Zoom in / out / reset",
            FixedKeySpec::Alternatives(&[&["+"], &["-"], &["CTRL", "0"]]),
        ),
        (
            "Rate 1–5 / clear rating",
            FixedKeySpec::Alternatives(&[&["1..5"], &["0"]]),
        ),
        (
            "Settings / shortcuts",
            FixedKeySpec::Alternatives(&[&["CTRL", ","], &["?"]]),
        ),
    ];

    let mut fixed_scored: Vec<(i32, usize, &(&str, FixedKeySpec))> = fixed_rows
        .iter()
        .enumerate()
        .filter_map(|(i, row_def)| {
            let s_d = theme::fuzzy_score(query, row_def.0);
            let s_k = theme::fuzzy_score(query, &row_def.1.search_blob()).map(|v| v - 10);
            let score = [s_d, s_k].into_iter().flatten().max()?;
            Some((score, i, row_def))
        })
        .collect();
    if !query.is_empty() {
        fixed_scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    }

    let match_total = custom_scored.len() + fixed_scored.len();
    let no_matches = !query.is_empty() && match_total == 0;

    let mut scroll_content = col().gap(14.0).w_full();

    let custom_header = row()
        .w_full()
        .items_center()
        .gap(12.0)
        .child(
            text("Customizable — click a row to rebind")
                .font(theme::small_style())
                .color(theme::text_secondary())
                .grow(1.0),
        )
        .child(
            theme::interactive_surface(
                el().key("btn-reset-shortcuts")
                    .px(10.0)
                    .py(4.0)
                    .radius(6.0)
                    .fill(theme::bg_elevated())
                    .border(1.0, theme::border_subtle()),
                theme::bg_hover(),
                theme::bg_pressed(),
            )
            .on_press(|s: &mut AppState| {
                s.recording_shortcut = None;
                s.settings.reset_keybindings();
                s.apply_settings();
                s.show_toast("Shortcuts reset to defaults", 2.0);
            })
            .child(
                text("Reset to defaults")
                    .font(theme::small_style())
                    .color(theme::text_secondary()),
            ),
        );

    if !custom_scored.is_empty() {
        let mut custom_card = col()
            .key("shortcuts-custom-card")
            .w_full()
            .radius(10.0)
            .fill(theme::bg_elevated())
            .border(1.0, theme::border_subtle());
        for (row_pos, (_, i, action, parts)) in custom_scored.into_iter().enumerate() {
            let recording = s.recording_shortcut == Some(action);
            if row_pos > 0 {
                custom_card = custom_card.child(el().w_full().h(1.0).fill(theme::border_subtle()));
            }
            let right_el = if recording {
                el().px(8.0)
                    .py(3.0)
                    .radius(4.0)
                    .fill(theme::accent_soft())
                    .border(1.0, theme::accent_bright())
                    .child(
                        text("Press key…")
                            .font(theme::mono_keycap_style())
                            .color(theme::accent_bright()),
                    )
            } else if action == KeyAction::ToggleReject
                && s.settings
                    .binding_for(action)
                    .matches("x", false, false, false)
                && !plain_d_claimed
            {
                theme::keycap_alternatives(&[&["X"], &["D"]])
            } else {
                theme::keycap_chord(&parts)
            };
            custom_card = custom_card.child(
                row()
                    .key(format!("shortcut-row-{i}"))
                    .w_full()
                    .px(14.0)
                    .py(8.0)
                    .items_center()
                    .cursor(Cursor::Pointer)
                    .fill(if recording {
                        theme::accent_soft()
                    } else {
                        Color::TRANSPARENT
                    })
                    .hover_fill(if recording {
                        theme::accent_soft()
                    } else {
                        Color::srgba_u8(255, 255, 255, 10)
                    })
                    .on_press(move |s: &mut AppState| {
                        s.recording_shortcut = if s.recording_shortcut == Some(action) {
                            None
                        } else {
                            Some(action)
                        };
                    })
                    .child(
                        text(action.label())
                            .font(theme::body_style())
                            .color(theme::text_primary())
                            .grow(1.0),
                    )
                    .child(right_el),
            );
        }
        scroll_content = scroll_content
            .child(custom_header.key("shortcuts-custom-hdr"))
            .child(custom_card);
    }

    if !fixed_scored.is_empty() {
        let mut fixed_card = col()
            .key("shortcuts-fixed-card")
            .w_full()
            .radius(10.0)
            .fill(theme::bg_elevated())
            .border(1.0, theme::border_subtle());
        for (i, (_, _, (desc, spec))) in fixed_scored.iter().enumerate() {
            if i > 0 {
                fixed_card = fixed_card.child(el().w_full().h(1.0).fill(theme::border_subtle()));
            }
            fixed_card = fixed_card.child(
                row()
                    .w_full()
                    .px(14.0)
                    .py(8.0)
                    .items_center()
                    .child(
                        text(*desc)
                            .font(theme::body_style())
                            .color(theme::text_secondary())
                            .grow(1.0),
                    )
                    .child(spec.render()),
            );
        }
        scroll_content = scroll_content
            .child(
                text("Navigation & System")
                    .key("shortcuts-fixed-hdr")
                    .font(theme::small_style())
                    .color(theme::text_secondary()),
            )
            .child(fixed_card);
    }

    if no_matches {
        scroll_content = scroll_content.child(
            el().key("shortcuts-empty").w_full().py(32.0).center().child(
                text(format!("No shortcuts match \"{query}\""))
                    .font(theme::body_style())
                    .color(theme::text_muted()),
            ),
        );
    }

    let footer = row()
        .w_full()
        .h(38.0)
        .px(20.0)
        .gap(12.0)
        .items_center()
        .child(
            text(format!("{match_total} shortcuts"))
                .font(theme::small_style())
                .color(theme::text_muted())
                .grow(1.0),
        )
        .child(
            text("/ to search  ·  Esc to close")
                .font(theme::small_style())
                .color(theme::text_muted()),
        );

    col()
        .key("shortcuts-modal")
        .w(680.0)
        .h(modal_h)
        .radius(12.0)
        .clip_rounded(12.0)
        .fill(theme::bg_surface())
        .border(1.0, theme::border_strong())
        .child(modal_header("Keyboard Shortcuts"))
        .child(el().w_full().h(1.0).fill(theme::border_subtle()))
        .child(el().w_full().px(20.0).py(12.0).child(search_bar))
        .child(
            col()
                .grow(1.0)
                .w_full()
                .min_h(0.0)
                .px(20.0)
                .pb(14.0)
                .scroll(rune::ScrollSpec::default())
                .child(scroll_content),
        )
        .child(el().w_full().h(1.0).fill(theme::border_subtle()))
        .child(footer)
}

fn build_command_palette_dialog(s: &AppState) -> El {
    let query = s.palette_search.text.trim();
    let matches = filtered_palette_commands(query);
    let selected = if matches.is_empty() {
        0
    } else {
        s.palette_selected.min(matches.len() - 1)
    };
    let modal_h = (s.viewport_h - 140.0).clamp(360.0, 460.0);

    let search_bar = row()
        .key("palette-search-wrap")
        .w_full()
        .px(12.0)
        .py(8.0)
        .gap(8.0)
        .items_center()
        .radius(8.0)
        .fill(theme::bg_canvas())
        .border(1.0, theme::border_strong())
        .child(icons::svg(&icons::TERMINAL, 14.0, theme::accent_bright()))
        .child(
            text_input(&s.palette_search, theme::body_style())
                .key("palette-search")
                .placeholder("Type a command…", theme::text_muted())
                .color(theme::text_primary())
                .single_line()
                .caret_color(theme::accent_bright())
                .selection_color(theme::accent_soft())
                .grow(1.0)
                .on_edit(|s: &mut AppState| {
                    s.palette_selected = 0;
                    &mut s.palette_search
                }),
        )
        .child(theme::keycap_inline("ESC"));

    let mut list = col().w_full().gap(2.0);
    if matches.is_empty() {
        list = list.child(
            el().w_full().py(32.0).center().child(
                text(format!("No commands match \"{query}\""))
                    .font(theme::body_style())
                    .color(theme::text_muted()),
            ),
        );
    } else {
        for (i, cmd) in matches.iter().enumerate() {
            let is_sel = i == selected;
            let cmd_id = cmd.id;
            let owned_keys: Vec<String> = cmd.keycaps.iter().map(|k| (*k).to_string()).collect();
            let row_el = row()
                .key(format!("palette-row-{cmd_id}"))
                .w_full()
                .px(12.0)
                .py(8.0)
                .gap(10.0)
                .radius(7.0)
                .items_center()
                .cursor(Cursor::Pointer)
                .fill(if is_sel {
                    theme::accent_soft()
                } else {
                    Color::TRANSPARENT
                })
                .border(
                    1.0,
                    if is_sel {
                        theme::accent()
                    } else {
                        Color::TRANSPARENT
                    },
                )
                .hover_fill(if is_sel {
                    theme::accent_soft()
                } else {
                    theme::bg_elevated()
                })
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    s.palette_search.clear();
                    s.palette_selected = 0;
                    s.modal = Modal::None;
                    run_palette_command(cmd_id, s, tx);
                })
                .child(icons::svg(
                    cmd.icon,
                    14.0,
                    if is_sel {
                        theme::accent_bright()
                    } else {
                        theme::text_muted()
                    },
                ))
                .child(
                    col()
                        .gap(1.0)
                        .grow(1.0)
                        .min_w(0.0)
                        .child(
                            text(cmd.label)
                                .font(theme::body_medium_style())
                                .color(theme::text_primary())
                                .truncate(),
                        )
                        .child(
                            text(cmd.subtitle)
                                .font(theme::small_style())
                                .color(theme::text_muted())
                                .truncate(),
                        ),
                )
                .child(if owned_keys.is_empty() {
                    el()
                } else {
                    theme::keycap_chord(&owned_keys)
                });
            list = list.child(row_el);
        }
    }

    col()
        .key("command-palette-modal")
        .w(560.0)
        .h(modal_h)
        .radius(12.0)
        .clip_rounded(12.0)
        .fill(theme::bg_surface())
        .border(1.0, theme::border_strong())
        .child(el().w_full().px(14.0).pt(14.0).pb(10.0).child(search_bar))
        .child(el().w_full().h(1.0).fill(theme::border_subtle()))
        .child(
            col()
                .grow(1.0)
                .w_full()
                .min_h(0.0)
                .px(10.0)
                .py(8.0)
                .scroll(rune::ScrollSpec::default())
                .child(list),
        )
        .child(el().w_full().h(1.0).fill(theme::border_subtle()))
        .child(
            row()
                .w_full()
                .h(34.0)
                .px(14.0)
                .items_center()
                .child(
                    text(format!("{} commands", matches.len()))
                        .font(theme::small_style())
                        .color(theme::text_muted())
                        .grow(1.0),
                )
                .child(
                    text("↑↓ navigate  ·  Enter run  ·  Esc close")
                        .font(theme::small_style())
                        .color(theme::text_muted()),
                ),
        )
}

fn build_export_dialog(s: &AppState) -> El {
    let ed = &s.export_dialog;
    let matching_count = s
        .all_items
        .iter()
        .filter(|it| {
            let mut f = ed.filter.clone();
            if f.respect_date_filter {
                f.date = s.filter.date.clone();
            }
            f.matches(it)
        })
        .count();

    let mut content = col()
        .gap(14.0)
        .child(section_header("Export Format"))
        .child(
            row()
                .gap(8.0)
                .child(
                    chip("File List (.txt)", ed.format == ExportFormat::Txt).on_press(
                        |s: &mut AppState| {
                            s.export_dialog.format = ExportFormat::Txt;
                            s.export_dialog.output_path = "/tmp/lumen_export.txt".into();
                        },
                    ),
                )
                .child(
                    chip("CSV (.csv)", ed.format == ExportFormat::Csv).on_press(
                        |s: &mut AppState| {
                            s.export_dialog.format = ExportFormat::Csv;
                            s.export_dialog.output_path = "/tmp/lumen_export.csv".into();
                        },
                    ),
                )
                .child(
                    chip("XMP Sidecars (.xmp)", ed.format == ExportFormat::Xmp).on_press(
                        |s: &mut AppState| {
                            s.export_dialog.format = ExportFormat::Xmp;
                            s.export_dialog.output_path = "/tmp/lumen_xmp".into();
                        },
                    ),
                ),
        )
        .child(section_header("Composable Filters"))
        .child(setting_toggle(
            "exp-keepers",
            "Keepers only (not rejected)",
            ed.filter.keepers_only,
            |s| {
                s.export_dialog.filter.keepers_only = !s.export_dialog.filter.keepers_only;
                if s.export_dialog.filter.keepers_only {
                    s.export_dialog.filter.rejected_only = false;
                }
            },
        ))
        .child(setting_toggle(
            "exp-rejected",
            "Rejected only",
            ed.filter.rejected_only,
            |s| {
                s.export_dialog.filter.rejected_only = !s.export_dialog.filter.rejected_only;
                if s.export_dialog.filter.rejected_only {
                    s.export_dialog.filter.keepers_only = false;
                }
            },
        ))
        .child(setting_toggle(
            "exp-favs",
            "Favorites only",
            ed.filter.favorites_only,
            |s| s.export_dialog.filter.favorites_only = !s.export_dialog.filter.favorites_only,
        ))
        .child(setting_toggle(
            "exp-refocus",
            "Out of focus (refocus) only",
            ed.filter.refocus_only,
            |s| s.export_dialog.filter.refocus_only = !s.export_dialog.filter.refocus_only,
        ))
        .child(setting_toggle(
            "exp-rot",
            "Rotated items only",
            ed.filter.rotated_only,
            |s| s.export_dialog.filter.rotated_only = !s.export_dialog.filter.rotated_only,
        ))
        .child(setting_row(
            "Minimum star rating",
            row().gap(4.0).children(
                [None, Some(1), Some(2), Some(3), Some(4), Some(5)]
                    .into_iter()
                    .map(|r| {
                        let lbl = match r {
                            None => "Any",
                            Some(1) => "1★+",
                            Some(2) => "2★+",
                            Some(3) => "3★+",
                            Some(4) => "4★+",
                            _ => "5★",
                        };
                        chip(lbl, ed.filter.min_rating == r).on_press(move |s: &mut AppState| {
                            s.export_dialog.filter.min_rating = r;
                        })
                    }),
            ),
        ));

    if ed.format == ExportFormat::Xmp {
        content = content
            .child(setting_toggle(
                "exp-xmp-alongside",
                "Write sidecars alongside original media files",
                ed.xmp_alongside_originals,
                |s| {
                    s.export_dialog.xmp_alongside_originals =
                        !s.export_dialog.xmp_alongside_originals;
                },
            ))
            .child(if ed.xmp_alongside_originals {
                setting_toggle(
                    "exp-xmp-confirm",
                    "I confirm creating .xmp sidecars in original media folders",
                    ed.xmp_alongside_confirmed,
                    |s| {
                        s.export_dialog.xmp_alongside_confirmed =
                            !s.export_dialog.xmp_alongside_confirmed;
                    },
                )
            } else {
                el()
            });
    } else {
        content = content.child(setting_toggle(
            "exp-rel-paths",
            "Use folder-relative paths",
            ed.relative_paths,
            |s| s.export_dialog.relative_paths = !s.export_dialog.relative_paths,
        ));
    }

    content = content
        .child(
            row()
                .w_full()
                .gap(8.0)
                .items_center()
                .px(10.0)
                .py(10.0)
                .radius(6.0)
                .fill(theme::bg_elevated())
                .border(1.0, theme::border_subtle())
                .child(
                    text(format!("Destination: {}", ed.output_path))
                        .font(theme::small_style())
                        .color(theme::text_secondary())
                        .truncate()
                        .shrink()
                        .grow(1.0),
                )
                .child(
                    text(format!("{} matching", theme::format_thousands(matching_count)))
                        .font(theme::micro_style())
                        .color(theme::accent_bright()),
                ),
        )
        .child(
            row()
                .w_full()
                .gap(10.0)
                .items_center()
                .justify_end()
                .child(
                    ed.last_status
                        .as_ref()
                        .map(|st| {
                            text(st.clone())
                                .font(theme::small_style())
                                .color(theme::success_green())
                        })
                        .unwrap_or_else(el),
                )
                .child(el().grow(1.0))
                .child(
                    theme::interactive_surface(
                        el().key("btn-export-run")
                            .px(16.0)
                            .py(8.0)
                            .radius(7.0)
                            .fill(theme::accent())
                            .border(1.0, theme::accent_bright()),
                        theme::accent_hover(),
                        theme::accent_hover(),
                    )
                    .on_press(|s: &mut AppState| s.trigger_export())
                    .child(
                        text(if ed.running {
                            "Exporting…"
                        } else {
                            "Run Export"
                        })
                        .font(theme::body_medium_style())
                        .color(theme::text_primary()),
                    ),
                ),
        );

    modal_shell(
        "export-modal",
        "Smart Export (e) — Non-Destructive",
        580.0,
        content,
    )
}

fn build_date_filter_dialog(s: &AppState) -> El {
    let bounds_label = match s.date_bounds() {
        Some((lo, hi)) => {
            let l = chrono::DateTime::from_timestamp_millis(lo)
                .map(|d| d.format("%Y-%m-%d").to_string())
                .unwrap_or_default();
            let h = chrono::DateTime::from_timestamp_millis(hi)
                .map(|d| d.format("%Y-%m-%d").to_string())
                .unwrap_or_default();
            format!("Folder range: {l}  →  {h}")
        }
        None => "No dated items in folder".to_string(),
    };

    let content = col()
        .gap(14.0)
        .child(
            text(bounds_label)
                .font(theme::small_style())
                .color(theme::text_secondary()),
        )
        .child(setting_toggle(
            "date-single-mode",
            "Single-day picker mode",
            s.date_filter_ui.single_day_mode,
            |s| {
                s.date_filter_ui.single_day_mode = !s.date_filter_ui.single_day_mode;
                s.apply_date_range_slider();
            },
        ))
        .child(setting_row(
            &format!("Start position ({:.0}%)", s.date_filter_ui.start_norm * 100.0),
            row()
                .gap(8.0)
                .child(small_btn("ds-dec", "−").on_press(|s: &mut AppState| {
                    s.date_filter_ui.start_norm = (s.date_filter_ui.start_norm - 0.1).max(0.0);
                    s.apply_date_range_slider();
                }))
                .child(small_btn("ds-inc", "+").on_press(|s: &mut AppState| {
                    s.date_filter_ui.start_norm =
                        (s.date_filter_ui.start_norm + 0.1).min(s.date_filter_ui.end_norm);
                    s.apply_date_range_slider();
                })),
        ))
        .child(setting_row(
            &format!("End position ({:.0}%)", s.date_filter_ui.end_norm * 100.0),
            row()
                .gap(8.0)
                .child(small_btn("de-dec", "−").on_press(|s: &mut AppState| {
                    s.date_filter_ui.end_norm =
                        (s.date_filter_ui.end_norm - 0.1).max(s.date_filter_ui.start_norm);
                    s.apply_date_range_slider();
                }))
                .child(small_btn("de-inc", "+").on_press(|s: &mut AppState| {
                    s.date_filter_ui.end_norm = (s.date_filter_ui.end_norm + 0.1).min(1.0);
                    s.apply_date_range_slider();
                })),
        ))
        .child(
            row().gap(8.0).justify_end().child(
                chip("Reset Date Filter", false).on_press(|s: &mut AppState| {
                    s.date_filter_ui.start_norm = 0.0;
                    s.date_filter_ui.end_norm = 1.0;
                    s.apply_date_range_slider();
                }),
            ),
        );

    modal_shell("date-filter-modal", "Date Range Filter (Alt+d)", 460.0, content)
}

fn modal_header(title: &'static str) -> El {
    row()
        .w_full()
        .h(48.0)
        .px(20.0)
        .items_center()
        .child(
            text(title)
                .font(theme::title_style())
                .color(theme::text_primary())
                .grow(1.0),
        )
        .child(
            theme::interactive_surface(
                el().key("modal-close-btn")
                    .px(9.0)
                    .py(4.0)
                    .radius(5.0)
                    .fill(theme::bg_elevated())
                    .border(1.0, theme::border_subtle()),
                theme::bg_hover(),
                theme::bg_pressed(),
            )
            .on_press(|s: &mut AppState| {
                if s.modal == Modal::Shortcuts {
                    s.shortcuts_search.clear();
                }
                if s.modal == Modal::CommandPalette {
                    s.palette_search.clear();
                    s.palette_selected = 0;
                }
                s.recording_shortcut = None;
                s.modal = Modal::None;
            })
            .child(
                text("Esc")
                    .font(theme::micro_style())
                    .color(theme::text_secondary()),
            ),
        )
}

fn modal_shell(key: &'static str, title: &'static str, width: f32, body: El) -> El {
    col()
        .key(key)
        .w(width)
        .max_h(740.0)
        .radius(12.0)
        .clip_rounded(12.0)
        .fill(theme::bg_surface())
        .border(1.0, theme::border_strong())
        .child(modal_header(title))
        .child(el().w_full().h(1.0).fill(theme::border_subtle()))
        .child(
            col()
                .w_full()
                .min_h(0.0)
                .px(20.0)
                .pt(16.0)
                .pb(20.0)
                .scroll(rune::ScrollSpec::default())
                .child(col().w_full().pb(12.0).child(body)),
        )
}

/// GTK4 / Adwaita PreferencesGroup: heading over a rounded elevated card with hairline dividers.
fn pref_group(title: &'static str, rows: Vec<El>) -> El {
    let mut card = col()
        .w_full()
        .radius(10.0)
        .clip_rounded(10.0)
        .fill(theme::bg_elevated())
        .border(1.0, theme::border_subtle());
    for (i, r) in rows.into_iter().enumerate() {
        if i > 0 {
            card = card.child(el().w_full().h(1.0).fill(theme::border_subtle()));
        }
        card = card.child(r);
    }
    col()
        .w_full()
        .gap(6.0)
        .child(
            el().pl(4.0).child(
                text(title)
                    .font(theme::small_style())
                    .color(theme::text_secondary()),
            ),
        )
        .child(card)
}

fn pref_row(title: &str, subtitle: &str, control: El) -> El {
    row()
        .w_full()
        .px(14.0)
        .py(10.0)
        .gap(14.0)
        .items_center()
        .child(
            col()
                .gap(2.0)
                .grow(1.0)
                .min_w(0.0)
                .child(
                    text(title.to_string())
                        .font(theme::body_medium_style())
                        .color(theme::text_primary())
                        .truncate(),
                )
                .child(
                    text(subtitle.to_string())
                        .font(theme::small_style())
                        .color(theme::text_muted())
                        .truncate(),
                ),
        )
        .child(control)
}

fn pref_toggle_row(
    key: &'static str,
    title: &str,
    subtitle: &str,
    on: bool,
    on_flip: fn(&mut AppState),
) -> El {
    row()
        .key(key)
        .w_full()
        .px(14.0)
        .py(10.0)
        .gap(14.0)
        .items_center()
        .cursor(Cursor::Pointer)
        .hover_fill(Color::srgba_u8(255, 255, 255, 10))
        .on_press(on_flip)
        .child(
            col()
                .gap(2.0)
                .grow(1.0)
                .min_w(0.0)
                .child(
                    text(title.to_string())
                        .font(theme::body_medium_style())
                        .color(theme::text_primary())
                        .truncate(),
                )
                .child(
                    text(subtitle.to_string())
                        .font(theme::small_style())
                        .color(theme::text_muted())
                        .truncate(),
                ),
        )
        .child(pill_switch(on))
}

fn pill_switch(on: bool) -> El {
    el().w(38.0)
        .h(20.0)
        .radius(10.0)
        .fill(if on {
            theme::accent()
        } else {
            theme::bg_active()
        })
        .border(
            1.0,
            if on {
                theme::accent_bright()
            } else {
                theme::border_strong()
            },
        )
        .child(
            el().size(14.0, 14.0)
                .radius(7.0)
                .absolute(if on { 20.0 } else { 2.0 }, 2.0)
                .fill(theme::text_primary()),
        )
}

fn section_header(label: &str) -> El {
    text(label.to_ascii_uppercase())
        .font(theme::micro_style())
        .color(theme::accent_bright())
}

fn setting_row(label: &str, control: El) -> El {
    row()
        .w_full()
        .items_center()
        .gap(12.0)
        .child(
            text(label.to_string())
                .font(theme::body_style())
                .color(theme::text_primary())
                .grow(1.0)
                .truncate()
                .shrink(),
        )
        .child(control)
}

fn setting_toggle(
    key: &'static str,
    label: &str,
    on: bool,
    on_flip: fn(&mut AppState),
) -> El {
    row()
        .key(key)
        .w_full()
        .items_center()
        .gap(12.0)
        .cursor(Cursor::Pointer)
        .on_press(on_flip)
        .child(
            text(label.to_string())
                .font(theme::body_style())
                .color(theme::text_primary())
                .grow(1.0),
        )
        .child(pill_switch(on))
}

fn chip(label: &'static str, active: bool) -> El {
    theme::interactive_surface(
        el().px(10.0)
            .py(5.0)
            .radius(6.0)
            .fill(if active {
                theme::bg_active()
            } else {
                theme::bg_surface()
            })
            .border(
                1.0,
                if active {
                    theme::border_strong()
                } else {
                    theme::border_subtle()
                },
            ),
        if active {
            theme::bg_active_hover()
        } else {
            theme::bg_hover()
        },
        theme::bg_pressed(),
    )
    .hover_border(theme::border_strong())
    .child(
        text(label)
            .font(theme::small_style())
            .color(if active {
                theme::text_primary()
            } else {
                theme::text_secondary()
            }),
    )
}

fn small_btn(key: &'static str, label: &'static str) -> El {
    theme::interactive_surface(
        el().key(key)
            .size(26.0, 26.0)
            .radius(5.0)
            .center()
            .fill(theme::bg_surface())
            .border(1.0, theme::border_subtle()),
        theme::bg_hover(),
        theme::bg_pressed(),
    )
    .hover_border(theme::border_strong())
    .child(
        text(label)
            .font(theme::body_medium_style())
            .color(theme::text_primary()),
    )
}
