//! Centered modal overlays: Settings (`Ctrl+,`), searchable Keyboard Shortcuts (`?`),
//! Smart Export (`e`), Date Filter popover (`Alt+d`), and Sushi-style Quick Preview (`Space`).

use rune::{Color, Cursor, El, SurfaceFit, Tx, col, el, row, text, text_input};
use viewer_core::logging::global_log_handle;
use viewer_core::metadata::timestamp::format_dual_time;
use viewer_core::model::{
    ExportFormat, GridLayoutMode, KeyAction, MediaType, SortOrder, TimelineGrouping,
    format_file_size,
};

use crate::icons;
use crate::state::{AppState, Modal, ReturnView, ViewMode};
use crate::theme;

pub fn build_modal(s: &AppState) -> Option<El> {
    let dialog = match s.modal {
        Modal::None => return None,
        Modal::Settings => build_settings_dialog(s),
        Modal::Shortcuts => build_shortcuts_dialog(s),
        Modal::Export => build_export_dialog(s),
        Modal::DateFilter => build_date_filter_dialog(s),
        Modal::QuickPreview => build_quick_preview_dialog(s),
    };

    Some(
        el().key("modal-scrim")
            .w_full()
            .h_full()
            .px(24.0)
            .py(24.0)
            .absolute(0.0, 0.0)
            .center()
            .fill(theme::bg_scrim())
            .on_press(|s: &mut AppState| {
                s.clear_keyboard_focus();
                if s.modal == Modal::QuickPreview {
                    s.toggle_quick_preview();
                } else {
                    if s.modal == Modal::Shortcuts {
                        s.shortcuts_search.clear();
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
    let dual = format_dual_time(
        item.captured_utc_ms,
        item.tz_offset_min,
        item.timestamp_source,
        s.settings.home_timezone.as_deref(),
    );
    let cam = match (item.camera_make.as_deref(), item.camera_model.as_deref()) {
        (Some(mk), Some(md))
            if md.to_ascii_lowercase().starts_with(&mk.to_ascii_lowercase()) =>
        {
            md.to_string()
        }
        (Some(mk), Some(md)) => format!("{mk} {md}"),
        (Some(mk), None) => mk.to_string(),
        (None, Some(md)) => md.to_string(),
        (None, None) => "Unknown camera".to_string(),
    };
    let loc = item
        .location_label
        .as_deref()
        .filter(|l| !l.is_empty())
        .unwrap_or("No location");

    let media_el = match s.full_for(item) {
        Some((px, baked_rot)) => {
            let mut m = el()
                .key("qp-image")
                .w_full()
                .h_full()
                .pixels_fit(px, SurfaceFit::Fit);
            let rot_delta = (item.rotation_deg as i32 - baked_rot as i32).rem_euclid(360);
            if rot_delta != 0 {
                m = m.rotate((rot_delta as f32).to_radians());
            }
            m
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
    };

    let header = row()
        .w_full()
        .px(14.0)
        .py(10.0)
        .gap(8.0)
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
                        .font(theme::micro_style())
                        .color(theme::text_secondary()),
                ),
        )
        .child(
            text(format!(
                "{} / {}",
                theme::format_thousands(s.active_index + 1),
                theme::format_thousands(s.visible_indices.len().max(1))
            ))
            .font(theme::small_style())
            .color(theme::text_muted()),
        )
        .child(
            qp_action_btn("qp-open-inspector", None, "Inspector", "ENTER").on_press(
                |s: &mut AppState, tx: &mut Tx| {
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
                },
            ),
        )
        .child(
            qp_action_btn("qp-open-fullscreen", Some(&icons::MAXIMIZE), "Full", "F").on_press(
                |s: &mut AppState, tx: &mut Tx| {
                    s.modal = Modal::None;
                    s.view_mode = ViewMode::Fullscreen {
                        return_to: ReturnView::Gallery,
                    };
                    tx.set_full_screen(true);
                    s.request_active_media();
                },
            ),
        )
        .child(
            qp_action_btn("qp-close", Some(&icons::CLOSE), "Close", "SPACE")
                .on_press(|s: &mut AppState| s.toggle_quick_preview()),
        );

    let mut footer = row()
        .w_full()
        .px(14.0)
        .py(9.0)
        .gap(12.0)
        .items_center()
        .child(
            row()
                .gap(5.0)
                .items_center()
                .child(icons::svg(&icons::CALENDAR, 12.5, theme::text_muted()))
                .child(
                    text(dual.local_line)
                        .font(theme::small_style())
                        .color(theme::text_secondary()),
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
        )
        .child(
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
        )
        .child(el().grow(1.0));

    if item.rating > 0 {
        footer = footer.child(
            text("★".repeat(item.rating as usize))
                .font(theme::small_style())
                .color(theme::star_gold()),
        );
    }
    if item.is_favorite {
        footer = footer.child(icons::svg(&icons::HEART, 13.0, theme::heart_coral()));
    }
    if item.is_rejected {
        footer = footer.child(
            row()
                .gap(4.0)
                .items_center()
                .child(icons::svg(&icons::X_CIRCLE, 13.0, theme::reject_red()))
                .child(
                    text("Rejected")
                        .font(theme::micro_style())
                        .color(theme::reject_red()),
                ),
        );
    }
    if item.media_type == MediaType::Video {
        let playing = s.video.playing;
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
                            .font(theme::micro_style())
                            .color(theme::text_secondary()),
                    ),
            )
            .child(
                theme::interactive_subtle(
                    el().key("qp-mute")
                        .px(6.0)
                        .py(2.0)
                        .radius(4.0),
                )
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
        .w_full()
        .max_w(1240.0)
        .h_full()
        .max_h(820.0)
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
    r = r
        .child(
            text(label)
                .font(theme::small_style())
                .color(theme::text_secondary()),
        )
        .child(theme::keycap_inline(cap));

    theme::interactive_surface(
        el().key(key)
            .px(8.0)
            .py(4.0)
            .radius(6.0)
            .fill(theme::bg_elevated())
            .border(1.0, theme::border_subtle()),
        theme::bg_hover(),
        theme::bg_pressed(),
    )
    .child(r)
}

fn build_settings_dialog(s: &AppState) -> El {
    let log_dir = global_log_handle()
        .map(|h| h.log_dir().display().to_string())
        .unwrap_or_else(|| s.paths.logs_dir().display().to_string());
    let latest_log = global_log_handle()
        .map(|h| h.latest_log_path().display().to_string())
        .unwrap_or_else(|| s.paths.log_file_path().display().to_string());
    let log_copied = s.is_log_copied();

    let content = col()
        .gap(16.0)
        // 1. Library & Window
        .child(section_header("Library & Window"))
        .child(setting_toggle(
            "set-subfolders",
            "Include subfolders by default",
            s.settings.default_include_subfolders,
            |s| {
                s.settings.default_include_subfolders = !s.settings.default_include_subfolders;
                s.apply_settings();
            },
        ))
        .child(setting_row(
            "Default timeline grouping",
            row().gap(4.0).children(TimelineGrouping::ALL.into_iter().map(|g| {
                let active = s.settings.default_grouping == g;
                chip(g.label(), active).on_press(move |s: &mut AppState| {
                    s.settings.default_grouping = g;
                    s.set_grouping(g);
                    s.apply_settings();
                })
            })),
        ))
        .child(setting_row(
            "Default grid layout",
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
        ))
        .child(setting_row(
            "Default sort order",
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
        ))
        .child(setting_toggle(
            "set-maximized",
            "Remember maximized window state on Wayland",
            s.settings.remember_maximized,
            |s| {
                s.settings.remember_maximized = !s.settings.remember_maximized;
                s.apply_settings();
            },
        ))
        // 2. Performance & Cache
        .child(section_header("Performance & Cache"))
        .child(setting_row(
            "Viewer RAM frame cache budget",
            row()
                .gap(8.0)
                .items_center()
                .child(small_btn("ram-dec", "−").on_press(|s: &mut AppState| {
                    s.settings.ram_cache_budget_mb =
                        s.settings.ram_cache_budget_mb.saturating_sub(256).max(256);
                    s.apply_settings();
                }))
                .child(
                    text(format!(
                        "{:.1} GB",
                        s.settings.ram_cache_budget_mb as f32 / 1024.0
                    ))
                    .font(theme::body_medium_style())
                    .color(theme::text_primary()),
                )
                .child(small_btn("ram-inc", "+").on_press(|s: &mut AppState| {
                    s.settings.ram_cache_budget_mb =
                        (s.settings.ram_cache_budget_mb + 256).min(8192);
                    s.apply_settings();
                })),
        ))
        .child(setting_row(
            "Disk thumbnail LRU cap",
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
        ))
        .child(setting_row(
            &format!(
                "Background worker threads (used: {})",
                format_file_size(s.disk_cache_bytes)
            ),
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
                }))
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
                        text("Clear Thumbnail Cache")
                            .font(theme::small_style())
                            .color(theme::text_primary()),
                    ),
                ),
        ))
        // 3. Display & Metadata
        .child(section_header("Display & Metadata"))
        .child(setting_row(
            "Home timezone",
            row().gap(4.0).children(
                [
                    ("System", None),
                    ("Europe/Zurich", Some("Europe/Zurich")),
                    ("Asia/Shanghai", Some("Asia/Shanghai")),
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
        ))
        .child(setting_row(
            "Auto-collapse aspect ratio threshold",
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
        ))
        .child(setting_toggle(
            "set-hud-pill",
            "Show brief HUD pill in True Fullscreen",
            s.settings.fullscreen_hud_pill,
            |s| {
                s.settings.fullscreen_hud_pill = !s.settings.fullscreen_hud_pill;
                s.apply_settings();
            },
        ))
        .child(setting_toggle(
            "set-autoplay-videos",
            "Autoplay videos when opened",
            s.settings.autoplay_videos,
            |s| {
                s.settings.autoplay_videos = !s.settings.autoplay_videos;
                s.apply_settings();
            },
        ))
        // 4. Diagnostics
        .child(section_header("Diagnostics"))
        .child(setting_row(
            "Log verbosity",
            row()
                .gap(6.0)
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
        ))
        .child(
            row()
                .gap(8.0)
                .child(
                    theme::interactive_surface(
                        el().key("btn-open-logs")
                            .px(10.0)
                            .py(6.0)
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
                            .child(icons::svg(
                                &icons::FOLDER_OPEN,
                                13.0,
                                theme::text_secondary(),
                            ))
                            .child(
                                text("Open Log Folder")
                                    .font(theme::small_style())
                                    .color(theme::text_primary()),
                            ),
                    ),
                )
                .child(
                    theme::interactive_surface(
                        el().key("btn-copy-log-path")
                            .px(10.0)
                            .py(6.0)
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
                                13.0,
                                if log_copied {
                                    theme::success_green()
                                } else {
                                    theme::text_secondary()
                                },
                            ))
                            .child(
                                text(if log_copied {
                                    "Copied Log Path"
                                } else {
                                    "Copy Latest Log Path"
                                })
                                .font(theme::small_style())
                                .color(if log_copied {
                                    theme::success_green()
                                } else {
                                    theme::text_primary()
                                }),
                            ),
                    ),
                ),
        );

    modal_shell("settings-modal", "Settings (Ctrl+,)", 680.0, content)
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
    let query = s.shortcuts_search.text.trim().to_ascii_lowercase();

    let search_bar = row()
        .key("shortcuts-search-wrap")
        .w_full()
        .px(10.0)
        .py(6.0)
        .gap(8.0)
        .items_center()
        .radius(7.0)
        .fill(theme::bg_canvas())
        .border(1.0, theme::border_strong())
        .child(icons::svg(&icons::SEARCH, 14.0, theme::text_muted()))
        .child(
            text_input(&s.shortcuts_search, theme::body_style())
                .key("shortcuts-search")
                .placeholder("Search shortcuts...", theme::text_muted())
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
            el()
        });

    let custom_header = row()
        .w_full()
        .items_center()
        .gap(12.0)
        .pb(2.0)
        .child(
            text("Click any customizable row to record a new shortcut")
                .font(theme::small_style())
                .color(theme::text_secondary())
                .grow(1.0),
        )
        .child(
            theme::interactive_surface(
                el().key("btn-reset-shortcuts")
                    .px(10.0)
                    .py(5.0)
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

    let custom_matches: Vec<(usize, KeyAction, Vec<String>)> = KeyAction::ALL
        .into_iter()
        .enumerate()
        .filter_map(|(i, action)| {
            let parts = s.settings.binding_for(action).keycap_parts();
            if query.is_empty()
                || action.label().to_ascii_lowercase().contains(&query)
                || parts.join(" ").to_ascii_lowercase().contains(&query)
                || parts.join("+").to_ascii_lowercase().contains(&query)
            {
                Some((i, action, parts))
            } else {
                None
            }
        })
        .collect();

    let fixed_rows: &[(&str, FixedKeySpec)] = &[
        (
            "Navigate grid / step media",
            FixedKeySpec::AlternativeSequences(&[&["H", "J", "K", "L"], &["←", "↓", "↑", "→"]]),
        ),
        (
            "Jump to start / end",
            FixedKeySpec::Alternatives(&[&["G"], &["SHIFT", "G"]]),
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

    let fixed_matches: Vec<&(&str, FixedKeySpec)> = fixed_rows
        .iter()
        .filter(|(desc, spec)| {
            query.is_empty()
                || desc.to_ascii_lowercase().contains(&query)
                || spec.search_blob().contains(&query)
        })
        .collect();

    let no_matches = !query.is_empty() && custom_matches.is_empty() && fixed_matches.is_empty();

    let mut content = col().gap(12.0).child(search_bar).child(custom_header);

    if !custom_matches.is_empty() {
        let mut custom_card = col()
            .w_full()
            .radius(8.0)
            .fill(theme::bg_elevated())
            .border(1.0, theme::border_subtle());
        for (row_pos, (i, action, parts)) in custom_matches.into_iter().enumerate() {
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
            } else {
                theme::keycap_chord(&parts)
            };
            custom_card = custom_card.child(
                row()
                    .key(format!("shortcut-row-{i}"))
                    .w_full()
                    .px(14.0)
                    .py(7.0)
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
        content = content
            .child(section_header("Customizable"))
            .child(custom_card);
    }

    if !fixed_matches.is_empty() {
        let mut fixed_card = col()
            .w_full()
            .radius(8.0)
            .fill(theme::bg_elevated())
            .border(1.0, theme::border_subtle());
        for (i, (desc, spec)) in fixed_matches.iter().enumerate() {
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
        content = content
            .child(section_header("Navigation & System"))
            .child(fixed_card);
    }

    if no_matches {
        content = content.child(
            el().w_full().py(24.0).center().child(
                text(format!("No shortcuts match \"{}\"", s.shortcuts_search.text.trim()))
                    .font(theme::body_style())
                    .color(theme::text_muted()),
            ),
        );
    }

    modal_shell("shortcuts-modal", "Keyboard Shortcuts", 680.0, content)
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

fn modal_shell(key: &'static str, title: &'static str, width: f32, body: El) -> El {
    col()
        .key(key)
        .w(width)
        .max_h(740.0)
        .radius(12.0)
        .clip_rounded(12.0)
        .fill(theme::bg_surface())
        .border(1.0, theme::border_strong())
        .child(
            row()
                .w_full()
                .px(20.0)
                .py(12.0)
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
                        s.recording_shortcut = None;
                        s.modal = Modal::None;
                    })
                    .child(
                        text("Esc")
                            .font(theme::micro_style())
                            .color(theme::text_secondary()),
                    ),
                ),
        )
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
        .child(
            el().px(10.0)
                .py(3.0)
                .radius(12.0)
                .fill(if on {
                    theme::accent()
                } else {
                    theme::bg_elevated()
                })
                .border(
                    1.0,
                    if on {
                        theme::accent_bright()
                    } else {
                        theme::border_subtle()
                    },
                )
                .child(
                    text(if on { "ON" } else { "OFF" })
                        .font(theme::micro_style())
                        .color(theme::text_primary()),
                ),
        )
}

fn chip(label: &'static str, active: bool) -> El {
    theme::interactive_surface(
        el().px(10.0)
            .py(5.0)
            .radius(6.0)
            .fill(if active {
                theme::accent_soft()
            } else {
                theme::bg_elevated()
            })
            .border(
                1.0,
                if active {
                    theme::accent()
                } else {
                    theme::border_subtle()
                },
            ),
        if active {
            theme::accent_soft()
        } else {
            theme::bg_hover()
        },
        theme::bg_pressed(),
    )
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
            .fill(theme::bg_elevated())
            .border(1.0, theme::border_subtle()),
        theme::bg_hover(),
        theme::bg_pressed(),
    )
    .child(
        text(label)
            .font(theme::body_medium_style())
            .color(theme::text_primary()),
    )
}
