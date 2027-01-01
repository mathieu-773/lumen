//! Gallery View (default startup view): GTK-styled icon toolbar, 2-line folder header,
//! quick filters, Compare Selection Mode banner, Uniform & Justified (aspect-ratio) virtualized
//! grids with stable keyed tiles, adaptive Immich/Google-Photos-style timeline scrollbar, and
//! transient keyboard-only focus hairline.

use std::borrow::Cow;

use rune::{
    Color, Cursor, Drag, El, FileDialogOptions, GridSection, GridSectionItem, Phase, PointerEvent,
    SurfaceFit, Tx, col, el, row, text,
};
use viewer_core::model::{GridLayoutMode, KeyAction, MediaType, RejectFilter, TimelineGrouping};

use crate::icons;
use crate::state::{
    AppState, GalleryFocusRegion, JUSTIFIED_GAP, JUSTIFIED_TARGET_H, JustifiedRow, Modal,
    SECTION_HDR_H, ViewMode,
};
use crate::theme;

const CELL_W: f32 = 224.0;
const CELL_H: f32 = 178.0;
const SCRUBBER_W: f32 = 64.0;

pub fn build_gallery(s: &AppState) -> El {
    let mut root = col()
        .key("gallery-root")
        .w_full()
        .h_full()
        .min_h(0.0)
        .fill(theme::bg_canvas());

    root = root.child(build_toolbar(s));
    root = root.child(build_filter_bar(s));

    if s.compare_select_mode {
        root = root.child(build_compare_banner(s));
    }

    let grid_area = if s.visible_indices.is_empty() {
        build_empty_state(s)
    } else {
        let mut body_wrap = el()
            .key("gallery-body-wrap")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .child(
                row()
                    .key("gallery-body")
                    .w_full()
                    .h_full()
                    .min_h(0.0)
                    .child(build_grid(s))
                    .child(build_smart_scrubber(s)),
            );

        if let Some(hfrac) = s.scrubber_hover_frac {
            if let Some(label) = s.scrubber_label_at_frac(hfrac) {
                let rail_h = s.scrubber_rail_h.max(200.0);
                let pill_y = (hfrac * rail_h - 15.0).clamp(8.0, (rail_h - 38.0).max(8.0));
                body_wrap = body_wrap.child(
                    el().key("scrubber-tooltip-wrap")
                        .w_full()
                        .absolute(0.0, pill_y)
                        .child(
                            row()
                                .w_full()
                                .justify_end()
                                .pr(SCRUBBER_W + 10.0)
                                .child(
                                    col()
                                        .key("scrubber-tooltip")
                                        .radius(7.0)
                                        .clip_rounded(7.0)
                                        .fill(theme::bg_hud_pill())
                                        .border(1.0, theme::border_strong())
                                        .child(
                                            el().px(11.0).py(5.0).child(
                                                text(label)
                                                    .font(theme::small_style())
                                                    .color(theme::text_primary()),
                                            ),
                                        ),
                                ),
                        ),
                );
            }
        }
        body_wrap
    };

    root.child(grid_area)
}

fn focus_border(active: bool, alpha: f32) -> (f32, Color) {
    if active && alpha > 0.01 {
        (1.5, theme::border_focus_alpha(alpha))
    } else {
        (1.5, Color::TRANSPARENT)
    }
}

fn build_toolbar(s: &AppState) -> El {
    let focused = s.gallery_focus == GalleryFocusRegion::Toolbar;
    let focus_alpha = s.keyboard_focus_alpha();
    let (fb_w, fb_col) = focus_border(focused, focus_alpha);

    let (folder_title, folder_path) = match s.current_folder.as_ref() {
        Some(p) => {
            let name = p
                .file_name()
                .and_then(|n| n.to_str())
                .map(str::to_string)
                .unwrap_or_else(|| p.display().to_string());
            (name, p.display().to_string())
        }
        None => ("No folder selected".to_string(), "Open a folder to browse media".to_string()),
    };

    let open_btn = toolbar_icon_btn("btn-open", &icons::FOLDER_OPEN, Some("Open"), false).on_press(
        |s: &mut AppState, tx: &mut Tx| {
            s.clear_keyboard_focus();
            tx.open_folder(
                FileDialogOptions::default(),
                |s: &mut AppState, res, _| {
                    if let Ok(Some(path)) = res {
                        s.open_folder(path);
                    }
                },
            );
        },
    );

    let subfolder_btn = toolbar_icon_btn(
        "btn-subfolders",
        &icons::FOLDER_TREE,
        Some(if s.include_subfolders {
            "Subfolders: On"
        } else {
            "Subfolders: Off"
        }),
        s.include_subfolders,
    )
    .on_press(|s: &mut AppState| {
        s.clear_keyboard_focus();
        s.toggle_subfolders();
    });

    // Timeline grouping selector (Day / Week / Month / Year / Grid)
    let mut group_row = row()
        .key("grouping-selector")
        .gap(2.0)
        .px(2.0)
        .py(2.0)
        .radius(7.0)
        .fill(theme::bg_elevated())
        .border(1.0, theme::border_subtle());
    for g in TimelineGrouping::ALL {
        let active = s.grouping == g;
        let btn = theme::interactive_surface(
            el().key(format!("grp-{}", g.label()))
                .px(8.0)
                .py(4.0)
                .radius(5.0)
                .fill(if active {
                    theme::bg_active()
                } else {
                    Color::TRANSPARENT
                })
                .border(1.0, Color::TRANSPARENT),
            if active {
                theme::bg_active()
            } else {
                theme::bg_hover()
            },
            theme::bg_pressed(),
        )
        .on_press(move |s: &mut AppState| {
            s.clear_keyboard_focus();
            s.set_grouping(g);
        })
        .child(
            text(g.label())
                .font(theme::small_style())
                .color(if active {
                    theme::text_primary()
                } else {
                    theme::text_secondary()
                }),
        );
        group_row = group_row.child(btn);
    }

    // Uniform / Aspect (Justified) grid layout toggle
    let is_justified = s.grid_layout == GridLayoutMode::Justified;
    let layout_btn = toolbar_icon_btn(
        "btn-grid-layout",
        if is_justified {
            &icons::GRID_JUSTIFIED
        } else {
            &icons::GRID_UNIFORM
        },
        Some(s.grid_layout.label()),
        is_justified,
    )
    .on_press(|s: &mut AppState| {
        s.clear_keyboard_focus();
        s.toggle_grid_layout();
    });

    let sort_icon = match s.sort_order {
        viewer_core::model::SortOrder::Ascending => &icons::SORT_ASC,
        viewer_core::model::SortOrder::Descending => &icons::SORT_DESC,
    };
    let sort_short = match s.sort_order {
        viewer_core::model::SortOrder::Ascending => "Oldest",
        viewer_core::model::SortOrder::Descending => "Newest",
    };
    let sort_btn = toolbar_icon_btn("btn-sort-order", sort_icon, Some(sort_short), false).on_press(
        |s: &mut AppState| {
            s.clear_keyboard_focus();
            s.toggle_sort_order();
        },
    );

    let select_btn = toolbar_icon_btn(
        "btn-select",
        &icons::CHECK_SQUARE,
        Some(if s.selection_mode { "Done" } else { "Select" }),
        s.selection_mode,
    )
    .on_press(|s: &mut AppState| {
        s.clear_keyboard_focus();
        s.selection_mode = !s.selection_mode;
        if !s.selection_mode {
            s.selected_keys.clear();
        }
    });

    let compare_cap = s.settings.binding_for(KeyAction::Compare).keycap_parts().join("+");
    let export_cap = s.settings.binding_for(KeyAction::Export).keycap_parts().join("+");

    let compare_btn = toolbar_icon_keycap_btn(
        "btn-compare",
        &icons::COLUMNS_2,
        "Compare",
        &compare_cap,
        s.compare_select_mode,
    )
    .on_press(|s: &mut AppState| {
        s.clear_keyboard_focus();
        if s.compare_select_mode {
            s.compare_select_mode = false;
            s.selected_keys.clear();
        } else {
            s.enter_compare_from_gallery();
        }
    });

    let export_btn =
        toolbar_icon_keycap_btn("btn-export", &icons::EXPORT_OUT, "Export", &export_cap, false)
            .on_press(|s: &mut AppState| {
                s.clear_keyboard_focus();
                s.modal = Modal::Export;
            });

    let shortcuts_btn = toolbar_icon_btn("btn-shortcuts", &icons::KEYBOARD, None, false).on_press(
        |s: &mut AppState, tx: &mut Tx| {
            s.clear_keyboard_focus();
            s.shortcuts_search.clear();
            s.modal = Modal::Shortcuts;
            tx.focus_when_shown("shortcuts-search", false);
        },
    );

    let settings_btn = toolbar_icon_btn("btn-settings", &icons::SETTINGS, None, false).on_press(
        |s: &mut AppState| {
            s.clear_keyboard_focus();
            s.modal = Modal::Settings;
        },
    );

    col()
        .key("gallery-toolbar")
        .w_full()
        .fill(theme::bg_surface())
        .border(fb_w, fb_col)
        .child(
            row()
                .w_full()
                .h(50.0)
                .px(12.0)
                .gap(6.0)
                .items_center()
                .child(
                    row()
                        .gap(8.0)
                        .items_center()
                        .child(
                            text("LUMEN")
                                .font(theme::title_style())
                                .color(theme::text_primary()),
                        )
                        .child(el().w(1.0).h(18.0).fill(theme::border_subtle())),
                )
                .child(open_btn)
                .child(
                    col()
                        .gap(1.0)
                        .grow(1.0)
                        .min_w(120.0)
                        .shrink()
                        .px(4.0)
                        .child(
                            text(folder_title)
                                .font(theme::folder_title_style())
                                .color(theme::text_primary())
                                .truncate(),
                        )
                        .child(
                            text(folder_path)
                                .font(theme::folder_path_style())
                                .color(theme::text_muted())
                                .truncate(),
                        ),
                )
                .child(subfolder_btn)
                .child(sort_btn)
                .child(layout_btn)
                .child(group_row)
                .child(select_btn)
                .child(compare_btn)
                .child(export_btn)
                .child(shortcuts_btn)
                .child(settings_btn),
        )
        .child(el().w_full().h(1.0).fill(theme::border_subtle()))
}

fn build_filter_bar(s: &AppState) -> El {
    let focused = s.gallery_focus == GalleryFocusRegion::Filters;
    let focus_alpha = s.keyboard_focus_alpha();
    let (fb_w, fb_col) = focus_border(focused, focus_alpha);
    let is_all = s.filter.is_all();
    let hide_rej = s.filter.reject == RejectFilter::HideRejected;
    let only_rej = s.filter.reject == RejectFilter::RejectedOnly;
    let favs = s.filter.favorites_only;
    let refocus = s.filter.refocus_only;
    let unrated = s.filter.unrated_only;
    let r3 = s.filter.min_rating == Some(3);
    let r4 = s.filter.min_rating == Some(4);
    let r5 = s.filter.min_rating == Some(5);
    let date_on = s.filter.date.is_active();

    let count_label = if s.scanning {
        format!(
            "Scanning… · {}",
            theme::format_thousands(s.visible_indices.len())
        )
    } else {
        format!(
            "{} / {}",
            theme::format_thousands(s.visible_indices.len()),
            theme::format_thousands(s.all_items.len())
        )
    };

    col()
        .key("gallery-filter-bar")
        .w_full()
        .fill(theme::bg_surface())
        .border(fb_w, fb_col)
        .child(
            row()
                .w_full()
                .h(38.0)
                .px(12.0)
                .gap(5.0)
                .items_center()
                .child(filter_pill("flt-all", None, "All", is_all).on_press(
                    |s: &mut AppState| {
                        s.clear_keyboard_focus();
                        s.clear_filters();
                    },
                ))
                .child(
                    filter_pill(
                        "flt-hide-rej",
                        Some(&icons::FILTER_X),
                        "Hide Rejected",
                        hide_rej,
                    )
                    .on_press(|s: &mut AppState| {
                        s.clear_keyboard_focus();
                        s.filter.reject = if s.filter.reject == RejectFilter::HideRejected {
                            RejectFilter::ShowAll
                        } else {
                            RejectFilter::HideRejected
                        };
                        s.rebuild_visible_and_sections();
                        s.request_thumbnails_for_viewport();
                    }),
                )
                .child(
                    filter_pill(
                        "flt-only-rej",
                        Some(&icons::X_CIRCLE),
                        "Rejected",
                        only_rej,
                    )
                    .on_press(|s: &mut AppState| {
                        s.clear_keyboard_focus();
                        s.filter.reject = if s.filter.reject == RejectFilter::RejectedOnly {
                            RejectFilter::ShowAll
                        } else {
                            RejectFilter::RejectedOnly
                        };
                        s.rebuild_visible_and_sections();
                        s.request_thumbnails_for_viewport();
                    }),
                )
                .child(
                    filter_pill("flt-fav", Some(&icons::HEART), "Favorites", favs).on_press(
                        |s: &mut AppState| {
                            s.clear_keyboard_focus();
                            s.filter.favorites_only = !s.filter.favorites_only;
                            s.rebuild_visible_and_sections();
                            s.request_thumbnails_for_viewport();
                        },
                    ),
                )
                .child(
                    filter_pill("flt-refocus", Some(&icons::FOCUS_OFF), "Refocus", refocus)
                        .on_press(|s: &mut AppState| {
                            s.clear_keyboard_focus();
                            s.filter.refocus_only = !s.filter.refocus_only;
                            s.rebuild_visible_and_sections();
                            s.request_thumbnails_for_viewport();
                        }),
                )
                .child(
                    filter_pill("flt-r3", Some(&icons::STAR), "3+", r3).on_press(
                        |s: &mut AppState| {
                            s.clear_keyboard_focus();
                            s.filter.min_rating = if s.filter.min_rating == Some(3) {
                                None
                            } else {
                                Some(3)
                            };
                            s.filter.unrated_only = false;
                            s.rebuild_visible_and_sections();
                            s.request_thumbnails_for_viewport();
                        },
                    ),
                )
                .child(
                    filter_pill("flt-r4", Some(&icons::STAR), "4+", r4).on_press(
                        |s: &mut AppState| {
                            s.clear_keyboard_focus();
                            s.filter.min_rating = if s.filter.min_rating == Some(4) {
                                None
                            } else {
                                Some(4)
                            };
                            s.filter.unrated_only = false;
                            s.rebuild_visible_and_sections();
                            s.request_thumbnails_for_viewport();
                        },
                    ),
                )
                .child(
                    filter_pill("flt-r5", Some(&icons::STAR), "5", r5).on_press(
                        |s: &mut AppState| {
                            s.clear_keyboard_focus();
                            s.filter.min_rating = if s.filter.min_rating == Some(5) {
                                None
                            } else {
                                Some(5)
                            };
                            s.filter.unrated_only = false;
                            s.rebuild_visible_and_sections();
                            s.request_thumbnails_for_viewport();
                        },
                    ),
                )
                .child(
                    filter_pill("flt-unrated", None, "Unrated", unrated).on_press(
                        |s: &mut AppState| {
                            s.clear_keyboard_focus();
                            s.filter.unrated_only = !s.filter.unrated_only;
                            if s.filter.unrated_only {
                                s.filter.min_rating = None;
                            }
                            s.rebuild_visible_and_sections();
                            s.request_thumbnails_for_viewport();
                        },
                    ),
                )
                .child(
                    theme::interactive_surface(
                        el().key("flt-date")
                            .px(9.0)
                            .py(3.5)
                            .radius(12.0)
                            .fill(if date_on {
                                theme::bg_active()
                            } else {
                                theme::bg_elevated()
                            })
                            .border(
                                1.0,
                                if date_on {
                                    theme::border_strong()
                                } else {
                                    theme::border_subtle()
                                },
                            ),
                        if date_on {
                            theme::bg_active_hover()
                        } else {
                            theme::bg_hover()
                        },
                        theme::bg_pressed(),
                    )
                    .on_press(|s: &mut AppState| {
                        s.clear_keyboard_focus();
                        s.modal = Modal::DateFilter;
                    })
                    .child(
                        row()
                            .gap(5.0)
                            .items_center()
                            .child(icons::svg(
                                &icons::CALENDAR,
                                12.5,
                                if date_on {
                                    theme::text_primary()
                                } else {
                                    theme::text_secondary()
                                },
                            ))
                            .child(
                                text("Dates")
                                    .font(theme::small_style())
                                    .color(if date_on {
                                        theme::text_primary()
                                    } else {
                                        theme::text_secondary()
                                    }),
                            )
                            .child(theme::keycap_inline("ALT+D")),
                    ),
                )
                .child(el().grow(1.0))
                .child(
                    text(count_label)
                        .font(theme::small_style())
                        .color(theme::text_muted()),
                ),
        )
        .child(el().w_full().h(1.0).fill(theme::border_subtle()))
}

fn build_compare_banner(s: &AppState) -> El {
    let count = s.selected_keys.len();
    row()
        .key("compare-select-banner")
        .w_full()
        .h(38.0)
        .px(16.0)
        .gap(12.0)
        .items_center()
        .fill(theme::accent_soft())
        .border(1.0, theme::accent())
        .child(
            text(format!(
                "Compare Selection — Select 2 to 4 still images ({count} / 4 selected). Videos are disabled."
            ))
            .font(theme::body_medium_style())
            .color(theme::text_primary())
            .grow(1.0)
            .truncate()
            .shrink(),
        )
        .child(
            theme::interactive_surface(
                el().key("btn-compare-confirm")
                    .px(12.0)
                    .py(5.0)
                    .radius(6.0)
                    .fill(theme::accent())
                    .border(1.0, theme::accent_bright()),
                theme::accent_hover(),
                theme::accent_hover(),
            )
            .on_press(|s: &mut AppState| {
                s.clear_keyboard_focus();
                s.confirm_compare_selection();
            })
            .child(
                row()
                    .gap(6.0)
                    .items_center()
                    .child(
                        text("Compare")
                            .font(theme::small_style())
                            .color(theme::text_primary()),
                    )
                    .child(theme::keycap_inline("ENTER")),
            ),
        )
        .child(
            toolbar_icon_keycap_btn("btn-compare-cancel", &icons::CLOSE, "Cancel", "ESC", false)
                .on_press(|s: &mut AppState| {
                    s.clear_keyboard_focus();
                    s.compare_select_mode = false;
                    s.selected_keys.clear();
                }),
        )
}

fn build_grid(s: &AppState) -> El {
    let grid_child = if s.grid_layout == GridLayoutMode::Justified {
        let header_indices: Vec<usize> = s
            .justified_rows
            .iter()
            .enumerate()
            .filter_map(|(i, r)| matches!(r, JustifiedRow::Header { .. }).then_some(i))
            .collect();

        col().key("gallery-grid-justified")
            .w_full()
            .h_fit()
            .on_layout_bounds_tx(|s: &mut AppState, rect, _bounds, tx: &mut Tx| {
                if rect[2] > 120.0 && (s.gallery_grid_w - rect[2]).abs() > 4.0 {
                    s.gallery_cols = (rect[2] / CELL_W).floor().max(1.0) as usize;
                    s.gallery_grid_w = rect[2];
                    s.rebuild_justified_rows();
                } else {
                    tx.live_only();
                }
            })
            .virtual_rows(
                s.justified_rows.len(),
                JUSTIFIED_TARGET_H + JUSTIFIED_GAP,
                |s: &AppState, row_idx: usize| match s.justified_rows.get(row_idx) {
                    Some(JustifiedRow::Header { sec_idx, .. }) => {
                        let k = s
                            .sections
                            .get(*sec_idx)
                            .map(|d| format!("jsec-hdr-{}", d.key))
                            .unwrap_or_else(|| format!("jsec-hdr-{sec_idx}"));
                        Cow::Owned(k)
                    }
                    Some(JustifiedRow::Media { items, .. }) => {
                        let first_key = items
                            .first()
                            .and_then(|(vi, _)| s.item_at_visible(*vi))
                            .map(|it| it.media_key.as_str())
                            .unwrap_or("empty");
                        Cow::Owned(format!("jrow-{row_idx}-{first_key}"))
                    }
                    None => Cow::Owned(format!("jrow-{row_idx}")),
                },
                |s: &AppState, row_idx: usize| build_justified_row(s, row_idx),
            )
            .virtual_row_heights(|s: &AppState, i: usize| {
                s.justified_rows.get(i).map(|r| r.height())
            })
            .virtual_row_heights_version(s.justified_version)
            .virtual_sticky_headers(header_indices)
    } else if s.grouping == TimelineGrouping::None {
        el().key("gallery-grid")
            .w_full()
            .h_fit()
            .on_layout_bounds_tx(|s: &mut AppState, rect, _bounds, tx: &mut Tx| {
                if rect[2] > 100.0 {
                    let cols = (rect[2] / CELL_W).floor().max(1.0) as usize;
                    if cols != s.gallery_cols || (s.gallery_grid_w - rect[2]).abs() > 2.0 {
                        s.gallery_cols = cols;
                        s.gallery_grid_w = rect[2];
                        s.rebuild_scrubber_cache();
                        return;
                    }
                }
                tx.live_only();
            })
            .virtual_grid(
                s.visible_indices.len(),
                (CELL_W, CELL_H),
                |s: &AppState, vis_idx: usize| {
                    let k = s
                        .item_at_visible(vis_idx)
                        .map(|it| format!("tile-{}", it.media_key.as_str()))
                        .unwrap_or_else(|| format!("tile-{vis_idx}"));
                    Cow::Owned(k)
                },
                |s: &AppState, vis_idx: usize| build_uniform_tile(s, vis_idx),
            )
    } else {
        let grid_sections: Vec<GridSection> = s
            .sections
            .iter()
            .map(|sec| {
                GridSection::new(sec.indices.len())
                    .header_height(SECTION_HDR_H)
                    .sticky()
            })
            .collect();

        el().key("gallery-grid")
            .w_full()
            .h_fit()
            .on_layout_bounds_tx(|s: &mut AppState, rect, _bounds, tx: &mut Tx| {
                if rect[2] > 100.0 {
                    let cols = (rect[2] / CELL_W).floor().max(1.0) as usize;
                    if cols != s.gallery_cols || (s.gallery_grid_w - rect[2]).abs() > 2.0 {
                        s.gallery_cols = cols;
                        s.gallery_grid_w = rect[2];
                        s.rebuild_scrubber_cache();
                        return;
                    }
                }
                tx.live_only();
            })
            .virtual_grid_sections(
                grid_sections,
                (CELL_W, CELL_H),
                |s: &AppState, gi: GridSectionItem| match gi {
                    GridSectionItem::Header(sec) => {
                        let k = s
                            .sections
                            .get(sec)
                            .map(|d| format!("sec-hdr-{}", d.key))
                            .unwrap_or_else(|| format!("sec-hdr-{sec}"));
                        Cow::Owned(k)
                    }
                    GridSectionItem::Tile { section, index } => {
                        let vis_idx = s
                            .sections
                            .get(section)
                            .and_then(|d| d.indices.get(index))
                            .copied()
                            .unwrap_or(0);
                        let k = s
                            .item_at_visible(vis_idx)
                            .map(|it| format!("tile-{}", it.media_key.as_str()))
                            .unwrap_or_else(|| format!("tile-{section}-{index}"));
                        Cow::Owned(k)
                    }
                },
                |s: &AppState, gi: GridSectionItem| match gi {
                    GridSectionItem::Header(sec) => build_section_header(s, sec),
                    GridSectionItem::Tile { section, index } => {
                        let vis_idx = s
                            .sections
                            .get(section)
                            .and_then(|d| d.indices.get(index))
                            .copied()
                            .unwrap_or(0);
                        build_uniform_tile(s, vis_idx)
                    }
                },
            )
    };

    col()
        .key("gallery-scroll")
        .grow(1.0)
        .h_full()
        .min_h(0.0)
        .px(12.0)
        .py(8.0)
        .justify_start()
        .scroll(rune::ScrollSpec::default())
        .on_scroll_offset_state(|s: &mut AppState, pos: rune::ScrollPos, tx: &mut Tx| {
            if pos.viewport[1] > 100.0 {
                s.gallery_viewport_h = pos.viewport[1];
            }
            let mut restored_scroll = false;
            if let Some(restore_y) = s.pending_gallery_scroll {
                let clamped = restore_y.min(pos.max[1].max(0.0));
                if pos.max[1] > 0.0 || restore_y <= 0.5 || (pos.offset[1] - clamped).abs() <= 1.0 {
                    tx.scroll_to_instant("gallery-scroll", 0.0, clamped);
                    s.gallery_scroll_y = clamped;
                    s.pending_gallery_scroll = None;
                    restored_scroll = true;
                }
            } else {
                s.gallery_scroll_y = pos.offset[1].max(0.0);
            }
            s.sync_scrubber_thumb_live();
            if restored_scroll
                || (s.gallery_scroll_y - s.last_thumb_scroll_y).abs() >= 120.0
                || s.last_thumb_req_sig.is_none()
            {
                s.last_thumb_scroll_y = s.gallery_scroll_y;
                s.request_thumbnails_for_viewport();
            }
            tx.live_only();
        })
        .on_scroll_end_state(|s: &mut AppState, pos: rune::ScrollPos, tx: &mut Tx| {
            if pos.viewport[1] > 100.0 {
                s.gallery_viewport_h = pos.viewport[1];
            }
            if s.pending_gallery_scroll.is_none() {
                s.gallery_scroll_y = pos.offset[1].max(0.0);
            }
            s.sync_scrubber_thumb_live();
            s.last_thumb_scroll_y = s.gallery_scroll_y;
            s.request_thumbnails_for_viewport();
            tx.live_only();
        })
        .child(grid_child)
}

fn build_location_pill(label: &str) -> El {
    row()
        .px(8.0)
        .py(2.5)
        .radius(10.0)
        .gap(4.0)
        .items_center()
        .shrink()
        .fill(theme::bg_elevated())
        .border(1.0, theme::border_subtle())
        .child(icons::svg(&icons::MAP_PIN, 11.5, theme::text_muted()))
        .child(
            text(label.to_string())
                .font(theme::small_style())
                .color(theme::text_secondary())
                .truncate()
                .shrink(),
        )
}

fn build_section_header(s: &AppState, sec_idx: usize) -> El {
    let Some(sec) = s.sections.get(sec_idx) else {
        return el().h(SECTION_HDR_H).w_full();
    };
    let count_str = if sec.indices.len() == 1 {
        "1 item".to_string()
    } else {
        format!("{} items", theme::format_thousands(sec.indices.len()))
    };
    if sec.is_location_subdivider {
        return row()
            .w_full()
            .h(SECTION_HDR_H)
            .px(4.0)
            .items_center()
            .gap(8.0)
            .fill(theme::bg_canvas())
            .child(build_location_pill(&sec.label))
            .child(el().grow(1.0).h(1.0).fill(theme::border_subtle()))
            .child(
                text(count_str)
                    .font(theme::small_style())
                    .color(theme::text_muted()),
            );
    }

    let mut hdr = row()
        .w_full()
        .h(SECTION_HDR_H)
        .px(4.0)
        .items_center()
        .gap(8.0)
        .fill(theme::bg_canvas())
        .child(
            text(sec.label.clone())
                .font(theme::section_style())
                .color(theme::text_primary())
                .truncate()
                .shrink(),
        );
    for pill in &sec.location_pills {
        hdr = hdr.child(build_location_pill(pill));
    }
    if sec.extra_locations_count > 0 {
        hdr = hdr.child(
            el().px(7.0)
                .py(2.5)
                .radius(10.0)
                .fill(theme::bg_elevated())
                .border(1.0, theme::border_subtle())
                .child(
                    text(format!("+{}", sec.extra_locations_count))
                        .font(theme::small_style())
                        .color(theme::text_muted()),
                ),
        );
    }
    if let Some(n) = sec.split_locations_count {
        hdr = hdr.child(
            text(format!("· {n} locations"))
                .font(theme::small_style())
                .color(theme::text_muted()),
        );
    }
    hdr.child(
        text(count_str)
            .font(theme::small_style())
            .color(theme::text_muted()),
    )
}

fn build_justified_row(s: &AppState, row_idx: usize) -> El {
    let Some(jrow) = s.justified_rows.get(row_idx) else {
        return el().w_full().h(JUSTIFIED_TARGET_H);
    };
    match jrow {
        JustifiedRow::Header { sec_idx, .. } => build_section_header(s, *sec_idx),
        JustifiedRow::Media { items, height, .. } => {
            let tile_h = (*height - JUSTIFIED_GAP).max(80.0);
            let mut r = row()
                .w_full()
                .h(*height)
                .gap(JUSTIFIED_GAP)
                .items_start();
            for &(vis_idx, tile_w) in items {
                let key = s
                    .item_at_visible(vis_idx)
                    .map(|it| format!("tile-{}", it.media_key.as_str()))
                    .unwrap_or_else(|| format!("jtile-{vis_idx}"));
                r = r.child(
                    build_tile_inner(s, vis_idx, tile_w, tile_h, tile_w, tile_h, tile_w, tile_h, 4.0)
                        .key(key),
                );
            }
            r
        }
    }
}

fn build_uniform_tile(s: &AppState, vis_idx: usize) -> El {
    build_tile_inner(
        s,
        vis_idx,
        CELL_W,
        CELL_H,
        CELL_W - 6.0,
        CELL_H - 6.0,
        CELL_W - 14.0,
        CELL_H - 14.0,
        8.0,
    )
}

#[allow(clippy::too_many_arguments)]
fn build_tile_inner(
    s: &AppState,
    vis_idx: usize,
    outer_w: f32,
    outer_h: f32,
    halo_w: f32,
    halo_h: f32,
    card_w: f32,
    card_h: f32,
    radius: f32,
) -> El {
    let Some(item) = s.item_at_visible(vis_idx) else {
        return el().size(outer_w, outer_h);
    };

    let is_active = s.active_index == vis_idx;
    let is_selected = s.selected_keys.contains(&item.media_key);
    let is_video = item.media_type == MediaType::Video;
    let compare_disabled = s.compare_select_mode
        && (is_video || (!is_selected && s.selected_keys.len() >= 4));
    let show_checkbox = s.selection_mode
        || (s.compare_select_mode && !is_video && (is_selected || s.selected_keys.len() < 4));

    let border_col = if is_active {
        theme::accent_bright()
    } else if is_selected {
        theme::accent()
    } else {
        theme::border_subtle()
    };
    let border_w = if is_active {
        3.0
    } else if is_selected {
        2.5
    } else {
        1.0
    };

    // Stable keyed media child
    let media_el = match s.thumb_for(item) {
        Some((px, baked_rot)) => {
            let mut img = el()
                .key("tile-media")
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
            .key("tile-media")
            .w_full()
            .h_full()
            .fill(theme::bg_skeleton())
            .center()
            .child(
                text(item.format_badge())
                    .font(theme::micro_style())
                    .color(theme::text_muted()),
            ),
    };

    let mut card = el()
        .key("tile-card")
        .w(card_w)
        .h(card_h)
        .radius(radius)
        .clip_rounded(radius)
        .fill(theme::bg_elevated())
        .border(border_w, border_col)
        .opacity(if compare_disabled { 0.35 } else { 1.0 })
        .child(media_el);

    // Every overlay badge carries a stable key so toggling selection mode never morphs or jumps badges.
    if show_checkbox {
        let cb = el()
            .key("tile-checkbox")
            .size(20.0, 20.0)
            .radius(10.0)
            .absolute(8.0, 8.0)
            .center()
            .fill(if is_selected {
                theme::accent()
            } else {
                theme::bg_hud_pill()
            })
            .border(
                1.5,
                if is_selected {
                    theme::text_primary()
                } else {
                    theme::border_strong()
                },
            )
            .child(
                text(if is_selected { "✓" } else { "" })
                    .font(theme::micro_style())
                    .color(theme::text_primary()),
            );
        card = card.child(cb);
    }

    if item.is_rejected {
        card = card.child(
            row()
                .key("tile-reject")
                .w_full()
                .absolute(0.0, 0.0)
                .justify_end()
                .px(8.0)
                .py(8.0)
                .child(
                    el().size(20.0, 20.0)
                        .radius(10.0)
                        .center()
                        .fill(theme::reject_red())
                        .child(icons::svg(&icons::CLOSE, 12.0, theme::text_primary())),
                ),
        );
    }

    if item.rating > 0 || item.is_favorite {
        let mut badge_row = row()
            .gap(4.0)
            .px(6.0)
            .py(2.0)
            .radius(5.0)
            .items_center()
            .fill(theme::bg_hud_pill());
        if item.rating > 0 {
            let stars: String = "★".repeat(item.rating as usize);
            badge_row = badge_row.child(
                text(stars)
                    .font(theme::micro_style())
                    .color(theme::star_gold()),
            );
        }
        if item.is_favorite {
            badge_row = badge_row.child(
                text("♥")
                    .font(theme::micro_style())
                    .color(theme::heart_coral()),
            );
        }
        card = card.child(
            col()
                .key("tile-rating")
                .w_full()
                .h_full()
                .absolute(0.0, 0.0)
                .justify_end()
                .items_start()
                .px(8.0)
                .py(8.0)
                .child(badge_row),
        );
    }

    if is_video || item.rotation_deg != 0 {
        let mut br = row()
            .gap(4.0)
            .px(6.0)
            .py(2.0)
            .radius(5.0)
            .items_center()
            .fill(theme::bg_hud_pill());
        if item.rotation_deg != 0 {
            br = br.child(
                text(format!("{}°", item.rotation_deg))
                    .font(theme::micro_style())
                    .color(theme::text_primary()),
            );
        }
        if let Some(dur) = item.format_duration() {
            br = br.child(
                text(dur)
                    .font(theme::micro_style())
                    .color(theme::text_primary()),
            );
        }
        card = card.child(
            col()
                .key("tile-br")
                .w_full()
                .h_full()
                .absolute(0.0, 0.0)
                .justify_end()
                .items_end()
                .px(8.0)
                .py(8.0)
                .child(br),
        );
    }

    // Always keep `cell -> halo -> card` topology identical whether active or inactive
    // to eliminate Rune diff swaps and grey thumbnail flashes during rapid `h/j/k/l` navigation.
    let halo = el()
        .key("tile-halo")
        .w(halo_w)
        .h(halo_h)
        .radius(radius + 3.0)
        .fill(if is_active {
            theme::accent_halo()
        } else {
            Color::TRANSPARENT
        })
        .center()
        .child(card);

    el().size(outer_w, outer_h)
        .center()
        .cursor(Cursor::Pointer)
        .control_click_presses()
        .on_press(move |s: &mut AppState, tx: &mut Tx| {
            s.clear_keyboard_focus();
            let mods = tx.mods();
            if s.compare_select_mode || s.selection_mode {
                if mods.shift {
                    s.select_range_to(vis_idx);
                } else {
                    s.toggle_selection_at(vis_idx);
                }
                s.active_index = vis_idx;
            } else if mods.ctrl || mods.cmd {
                s.selection_mode = true;
                s.toggle_selection_at(vis_idx);
                s.active_index = vis_idx;
            } else if mods.shift {
                s.selection_mode = true;
                s.select_range_to(vis_idx);
                s.active_index = vis_idx;
            } else {
                s.active_index = vis_idx;
                s.view_mode = ViewMode::Pillarbox;
                s.pending_filmstrip_center = true;
                s.pending_filmstrip_instant = true;
                s.request_active_media();
            }
        })
        .child(halo)
}

/// Seamless Immich / Google-Photos-style content-density timeline scrollbar rail.
fn build_smart_scrubber(s: &AppState) -> El {
    let ticks = &s.scrubber_cache.major_ticks;
    let bins = &s.scrubber_cache.bins;
    let rail_h = s.scrubber_rail_h.max(200.0);

    let mut rail = el()
        .key("date-scrubber")
        .w(SCRUBBER_W)
        .h_full()
        .fill(Color::TRANSPARENT)
        .cursor(Cursor::Pointer)
        .on_layout_bounds_tx(|s: &mut AppState, rect, _bounds, tx: &mut Tx| {
            if rect[3] > 60.0 && (s.scrubber_rail_h - rect[3]).abs() > 2.0 {
                s.scrubber_rail_h = rect[3];
                s.rebuild_scrubber_cache();
            } else {
                tx.live_only();
            }
        })
        .on_hover_change(|s: &mut AppState, hovered: bool, tx: &mut Tx| {
            if !hovered && !s.scrubber_dragging {
                s.scrubber_hover_frac = None;
                tx.instant();
            }
        })
        .on_pointer_move_local(|s: &mut AppState, ev: PointerEvent, tx: &mut Tx| {
            if ev.h > 1.0 {
                let next_frac = (ev.y / ev.h).clamp(0.0, 1.0);
                if s.scrubber_hover_frac
                    .is_some_and(|prev| (prev - next_frac).abs() < 0.002)
                {
                    tx.live_only();
                    return;
                }
                s.scrubber_hover_frac = Some(next_frac);
                tx.instant();
            }
        })
        .on_drag(|s: &mut AppState, drag: &mut Drag, tx: &mut Tx| {
            let frac = (drag.y / drag.h.max(1.0)).clamp(0.0, 1.0);
            match drag.phase {
                Phase::Down => {
                    s.clear_keyboard_focus();
                    s.scrubber_dragging = true;
                    s.scrubber_hover_frac = Some(frac);
                    let y = s.scroll_y_for_scrubber_frac(frac);
                    s.gallery_scroll_y = y;
                    s.last_thumb_scroll_y = y;
                    s.sync_scrubber_thumb_live();
                    tx.scroll_to_instant("gallery-scroll", 0.0, y);
                    tx.instant();
                    s.request_thumbnails_for_viewport();
                }
                Phase::Move => {
                    s.scrubber_hover_frac = Some(frac);
                    let y = s.scroll_y_for_scrubber_frac(frac);
                    s.gallery_scroll_y = y;
                    s.sync_scrubber_thumb_live();
                    tx.scroll_to_instant("gallery-scroll", 0.0, y);
                    tx.instant();
                    // Throttle thumbnail decode churn during fast drags; flush immediately on Up.
                    if (y - s.last_thumb_scroll_y).abs() >= 180.0 {
                        s.last_thumb_scroll_y = y;
                        s.request_thumbnails_for_viewport();
                    }
                }
                Phase::Up => {
                    s.scrubber_dragging = false;
                    s.last_thumb_scroll_y = s.gallery_scroll_y;
                    tx.instant();
                    s.request_thumbnails_for_viewport();
                }
            }
        });

    // Subtle 72-bin content-density histogram ruler ticks blended over canvas background.
    let bin_count = bins.len();
    if bin_count > 0 {
        for (bi, &density) in bins.iter().enumerate() {
            if density <= 0.01 {
                continue;
            }
            let by = ((bi as f32 + 0.5) / bin_count as f32) * (rail_h - 8.0) + 4.0;
            let bar_w = 3.0 + density * 14.0;
            let alpha = (28.0 + density * 64.0).round().clamp(24.0, 96.0) as u8;
            rail = rail.child(
                el().key(format!("scrub-bin-{bi}"))
                    .w(bar_w)
                    .h(2.0)
                    .radius(1.0)
                    .absolute(SCRUBBER_W - 6.0 - bar_w, by)
                    .fill(Color::srgba_u8(220, 224, 232, alpha)),
            );
        }
    }

    // Adaptive non-overlapping major year/month/week labels.
    for (ti, tick) in ticks.iter().enumerate() {
        let top = (tick.frac * (rail_h - 18.0)).clamp(2.0, (rail_h - 18.0).max(2.0));
        if let Some(ref lbl) = tick.label {
            rail = rail.child(
                row()
                    .key(format!("scrub-maj-{ti}"))
                    .w(SCRUBBER_W - 22.0)
                    .absolute(0.0, top)
                    .justify_end()
                    .items_center()
                    .child(
                        text(lbl.clone())
                            .font(theme::caption_style())
                            .color(theme::text_muted())
                            .truncate(),
                    ),
            );
        }
    }

    // Crisp hover/drag pointer marker aligned directly with tooltip pill.
    if let Some(hfrac) = s.scrubber_hover_frac {
        let hy = (hfrac * (rail_h - 3.5)).clamp(0.0, (rail_h - 3.5).max(0.0));
        rail = rail.child(
            el().key("scrubber-hover-mark")
                .w(16.0)
                .h(3.5)
                .radius(1.75)
                .absolute(SCRUBBER_W - 22.0, hy)
                .fill(theme::accent_bright()),
        );
    }

    // Current scroll position marker updated directly via Live offset (zero scroll rebuilds).
    rail.child(
        el().key("scrubber-thumb")
            .w(12.0)
            .h(3.0)
            .radius(1.5)
            .absolute(SCRUBBER_W - 18.0, 0.0)
            .live_offset(&s.scrubber_thumb_offset)
            .fill(theme::accent()),
    )
}

fn build_empty_state(s: &AppState) -> El {
    let msg = if s.all_items.is_empty() {
        "Open a folder to start browsing your photos and videos."
    } else {
        "No items match active filters"
    };
    let show_clear = !s.all_items.is_empty() && !s.filter.is_all();

    let mut box_col = col()
        .key("gallery-empty-state")
        .grow(1.0)
        .h_full()
        .center()
        .gap(14.0)
        .child(
            text(msg)
                .font(theme::title_style())
                .color(theme::text_secondary()),
        );

    if show_clear {
        box_col = box_col.child(
            theme::interactive_surface(
                el().key("btn-clear-filters")
                    .px(16.0)
                    .py(8.0)
                    .radius(7.0)
                    .fill(theme::accent())
                    .border(1.0, theme::accent_bright()),
                theme::accent_hover(),
                theme::accent_hover(),
            )
            .on_press(|s: &mut AppState| {
                s.clear_keyboard_focus();
                s.clear_filters();
            })
            .child(
                row()
                    .gap(6.0)
                    .items_center()
                    .child(
                        text("Clear Filters")
                            .font(theme::body_medium_style())
                            .color(theme::text_primary()),
                    )
                    .child(theme::keycap_inline("ALT+0")),
            ),
        );
    }
    box_col
}

pub fn toolbar_icon_btn(
    key: &'static str,
    icon: &'static rune::Icon,
    label: Option<&str>,
    active: bool,
) -> El {
    let fg = if active {
        theme::text_primary()
    } else {
        theme::text_secondary()
    };
    let mut inner = row().gap(5.0).items_center().child(icons::svg(icon, 14.0, fg));
    if let Some(lbl) = label {
        inner = inner.child(
            text(lbl.to_string())
                .font(theme::small_style())
                .color(fg),
        );
    }
    theme::interactive_surface(
        el().key(key)
            .px(if label.is_some() { 9.0 } else { 7.0 })
            .py(5.0)
            .radius(6.0)
            .fill(if active {
                theme::bg_active()
            } else {
                theme::bg_elevated()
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
    .child(inner)
}

fn toolbar_icon_keycap_btn(
    key: &'static str,
    icon: &'static rune::Icon,
    label: &'static str,
    cap: &str,
    active: bool,
) -> El {
    let fg = if active {
        theme::text_primary()
    } else {
        theme::text_secondary()
    };
    theme::interactive_surface(
        el().key(key)
            .px(8.0)
            .py(4.0)
            .radius(6.0)
            .fill(if active {
                theme::bg_active()
            } else {
                theme::bg_elevated()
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
    .child(
        row()
            .gap(5.0)
            .items_center()
            .child(icons::svg(icon, 13.5, fg))
            .child(text(label).font(theme::small_style()).color(fg))
            .child(theme::keycap_inline(cap)),
    )
}

fn filter_pill(
    key: &'static str,
    icon: Option<&'static rune::Icon>,
    label: &'static str,
    active: bool,
) -> El {
    let fg = if active {
        theme::text_primary()
    } else {
        theme::text_secondary()
    };
    let mut inner = row().gap(4.0).items_center();
    if let Some(ic) = icon {
        inner = inner.child(icons::svg(ic, 12.0, fg));
    }
    inner = inner.child(text(label).font(theme::small_style()).color(fg));
    theme::interactive_surface(
        el().key(key)
            .px(9.0)
            .py(3.5)
            .radius(12.0)
            .fill(if active {
                theme::bg_active()
            } else {
                theme::bg_elevated()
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
    .child(inner)
}
