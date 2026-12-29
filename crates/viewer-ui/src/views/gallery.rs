//! Gallery View (default startup view): toolbar, quick filters, Compare Selection Mode banner,
//! sectioned virtualized grid (`El::virtual_grid_sections`), right-edge date scrubber, and empty state.

use std::borrow::Cow;

use rune::{
    El, FileDialogOptions, GridSection, GridSectionItem, SurfaceFit, Tx, col, el, row, text,
};
use viewer_core::model::{MediaType, RejectFilter, TimelineGrouping};

use crate::state::{AppState, GalleryFocusRegion, Modal, ViewMode};
use crate::theme;

const CELL_W: f32 = 224.0;
const CELL_H: f32 = 178.0;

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

    // Main body: sectioned virtual grid + slim right-edge date scrubber.
    let grid_area = if s.visible_indices.is_empty() {
        build_empty_state(s)
    } else {
        row()
            .key("gallery-body")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .child(build_sectioned_grid(s))
            .child(build_date_scrubber(s))
    };

    root.child(grid_area)
}

fn build_toolbar(s: &AppState) -> El {
    let focused = s.gallery_focus == GalleryFocusRegion::Toolbar;
    let folder_name = s
        .current_folder
        .as_ref()
        .map(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .map(|n| format!("{}  ({})", n, p.display()))
                .unwrap_or_else(|| p.display().to_string())
        })
        .unwrap_or_else(|| "No folder selected".to_string());

    let open_btn = toolbar_btn("btn-open", "Open Folder", false).on_press(|_s: &mut AppState, tx: &mut Tx| {
        tx.open_folder(
            FileDialogOptions::default(),
            |s: &mut AppState, res, _| {
                if let Ok(Some(path)) = res {
                    s.open_folder(path);
                }
            },
        );
    });

    let subfolder_btn = toolbar_btn(
        "btn-subfolders",
        if s.include_subfolders {
            "Subfolders: On"
        } else {
            "Subfolders: Off"
        },
        s.include_subfolders,
    )
    .on_press(|s: &mut AppState| s.toggle_subfolders());

    // Timeline grouping selector (Day / Week / Month / Year)
    let mut group_row = row()
        .key("grouping-selector")
        .gap(2.0)
        .px(2.0).py(2.0)
        .radius(7.0)
        .fill(theme::bg_elevated())
        .border(1.0, theme::border_subtle());
    for g in TimelineGrouping::ALL {
        let active = s.grouping == g;
        let btn = el()
            .key(format!("grp-{}", g.label()))
            .px(9.0)
            .py(4.0)
            .radius(5.0)
            .fill(if active {
                theme::bg_active()
            } else {
                rune::Color::TRANSPARENT
            })
            .on_press(move |s: &mut AppState| {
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

    let sort_btn = el()
        .key("btn-sort-order")
        .px(10.0)
        .py(5.0)
        .radius(6.0)
        .fill(theme::bg_elevated())
        .border(1.0, theme::border_subtle())
        .on_press(|s: &mut AppState| s.toggle_sort_order())
        .child(
            text(s.sort_order.label())
                .font(theme::small_style())
                .color(theme::text_secondary()),
        );

    let select_btn = toolbar_btn(
        "btn-select",
        if s.selection_mode {
            "Done"
        } else {
            "Select"
        },
        s.selection_mode,
    )
    .on_press(|s: &mut AppState| {
        s.selection_mode = !s.selection_mode;
        if !s.selection_mode {
            s.selected_keys.clear();
        }
    });

    let compare_cap = s.settings.binding_for(viewer_core::model::KeyAction::Compare).keycap_parts().join("+");
    let export_cap = s.settings.binding_for(viewer_core::model::KeyAction::Export).keycap_parts().join("+");

    let compare_btn = toolbar_btn_keycap("btn-compare", "Compare", &compare_cap, s.compare_select_mode).on_press(
        |s: &mut AppState| {
            if s.compare_select_mode {
                s.compare_select_mode = false;
                s.selected_keys.clear();
            } else {
                s.enter_compare_from_gallery();
            }
        },
    );

    let export_btn = toolbar_btn_keycap("btn-export", "Export", &export_cap, false).on_press(|s: &mut AppState| {
        s.modal = Modal::Export;
    });
    let shortcuts_btn = toolbar_btn("btn-shortcuts", "?", false).on_press(|s: &mut AppState| {
        s.modal = Modal::Shortcuts;
    });
    let settings_btn = toolbar_btn("btn-settings", "Settings", false).on_press(|s: &mut AppState| {
        s.modal = Modal::Settings;
    });

    row()
        .key("gallery-toolbar")
        .w_full()
        .h(48.0)
        .px(14.0)
        .gap(8.0)
        .items_center()
        .fill(theme::bg_surface())
        .border(
            if focused { 1.0 } else { 0.0 },
            if focused {
                theme::border_focus()
            } else {
                theme::border_subtle()
            },
        )
        .child(
            row()
                .gap(8.0)
                .items_center()
                .child(
                    text("LUMEN")
                        .font(theme::title_style())
                        .color(theme::text_primary()),
                )
                .child(
                    el().w(1.0).h(16.0).fill(theme::border_subtle()),
                ),
        )
        .child(open_btn)
        .child(
            text(folder_name)
                .font(theme::small_style())
                .color(theme::text_secondary())
                .truncate()
                .shrink()
                .grow(1.0),
        )
        .child(subfolder_btn)
        .child(sort_btn)
        .child(group_row)
        .child(select_btn)
        .child(compare_btn)
        .child(export_btn)
        .child(shortcuts_btn)
        .child(settings_btn)
}

fn build_filter_bar(s: &AppState) -> El {
    let focused = s.gallery_focus == GalleryFocusRegion::Filters;
    let is_all = s.filter.is_all();
    let hide_rej = s.filter.reject == RejectFilter::HideRejected;
    let only_rej = s.filter.reject == RejectFilter::RejectedOnly;
    let favs = s.filter.favorites_only;
    let unrated = s.filter.unrated_only;
    let r3 = s.filter.min_rating == Some(3);
    let r4 = s.filter.min_rating == Some(4);
    let r5 = s.filter.min_rating == Some(5);
    let date_on = s.filter.date.is_active();

    let count_label = if s.scanning {
        format!("Scanning... · {} items", s.visible_indices.len())
    } else {
        format!("{} / {} items", s.visible_indices.len(), s.all_items.len())
    };

    row()
        .key("gallery-filter-bar")
        .w_full()
        .h(38.0)
        .px(14.0)
        .gap(6.0)
        .items_center()
        .fill(theme::bg_surface())
        .border(
            1.0,
            if focused {
                theme::border_focus()
            } else {
                theme::border_subtle()
            },
        )
        .child(
            filter_pill("flt-all", "All", is_all).on_press(|s: &mut AppState| s.clear_filters()),
        )
        .child(
            filter_pill("flt-hide-rej", "Hide Rejected", hide_rej).on_press(|s: &mut AppState| {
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
            filter_pill("flt-only-rej", "Rejected Only", only_rej).on_press(|s: &mut AppState| {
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
            filter_pill("flt-fav", "Favorites", favs).on_press(|s: &mut AppState| {
                s.filter.favorites_only = !s.filter.favorites_only;
                s.rebuild_visible_and_sections();
                s.request_thumbnails_for_viewport();
            }),
        )
        .child(
            filter_pill("flt-r3", "3+ Stars", r3).on_press(|s: &mut AppState| {
                s.filter.min_rating = if s.filter.min_rating == Some(3) {
                    None
                } else {
                    Some(3)
                };
                s.filter.unrated_only = false;
                s.rebuild_visible_and_sections();
                s.request_thumbnails_for_viewport();
            }),
        )
        .child(
            filter_pill("flt-r4", "4+ Stars", r4).on_press(|s: &mut AppState| {
                s.filter.min_rating = if s.filter.min_rating == Some(4) {
                    None
                } else {
                    Some(4)
                };
                s.filter.unrated_only = false;
                s.rebuild_visible_and_sections();
                s.request_thumbnails_for_viewport();
            }),
        )
        .child(
            filter_pill("flt-r5", "5 Stars", r5).on_press(|s: &mut AppState| {
                s.filter.min_rating = if s.filter.min_rating == Some(5) {
                    None
                } else {
                    Some(5)
                };
                s.filter.unrated_only = false;
                s.rebuild_visible_and_sections();
                s.request_thumbnails_for_viewport();
            }),
        )
        .child(
            filter_pill("flt-unrated", "Unrated", unrated).on_press(|s: &mut AppState| {
                s.filter.unrated_only = !s.filter.unrated_only;
                if s.filter.unrated_only {
                    s.filter.min_rating = None;
                }
                s.rebuild_visible_and_sections();
                s.request_thumbnails_for_viewport();
            }),
        )
        .child(
            el().key("flt-date")
                .px(9.0)
                .py(3.5)
                .radius(12.0)
                .fill(if date_on {
                    theme::accent_soft()
                } else {
                    theme::bg_elevated()
                })
                .border(
                    1.0,
                    if date_on {
                        theme::accent()
                    } else {
                        theme::border_subtle()
                    },
                )
                .on_press(|s: &mut AppState| {
                    s.modal = Modal::DateFilter;
                })
                .child(
                    row().gap(5.0).items_center()
                        .child(
                            text("Date Range")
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
        )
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
                "Compare Selection Mode — Select 2 to 4 still images ({count} / 4 selected). Videos are disabled."
            ))
            .font(theme::body_medium_style())
            .color(theme::text_primary())
            .grow(1.0)
            .truncate()
            .shrink(),
        )
        .child(
            el().key("btn-compare-confirm")
                .px(12.0)
                .py(5.0)
                .radius(6.0)
                .fill(theme::accent())
                .on_press(|s: &mut AppState| s.confirm_compare_selection())
                .child(
                    row().gap(6.0).items_center()
                        .child(
                            text("Compare")
                                .font(theme::small_style())
                                .color(theme::text_primary()),
                        )
                        .child(theme::keycap_inline("ENTER")),
                ),
        )
        .child(
            toolbar_btn_keycap("btn-compare-cancel", "Cancel", "ESC", false).on_press(|s: &mut AppState| {
                s.compare_select_mode = false;
                s.selected_keys.clear();
            }),
        )
}

fn build_sectioned_grid(s: &AppState) -> El {
    let grid_child = if s.grouping == TimelineGrouping::None {
        el().key("gallery-grid")
            .w_full()
            .h_fit()
            .on_layout_bounds(|s: &mut AppState, rect, _bounds| {
                if rect[2] > 100.0 {
                    let cols = (rect[2] / CELL_W).floor().max(1.0) as usize;
                    if cols != s.gallery_cols || (s.gallery_grid_w - rect[2]).abs() > 2.0 {
                        s.gallery_cols = cols;
                        s.gallery_grid_w = rect[2];
                    }
                }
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
                |s: &AppState, vis_idx: usize| build_tile(s, vis_idx),
            )
    } else {
        let grid_sections: Vec<GridSection> = s
            .sections
            .iter()
            .map(|sec| GridSection::new(sec.indices.len()).header_height(36.0).sticky())
            .collect();

        el().key("gallery-grid")
            .w_full()
            .h_fit()
            .on_layout_bounds(|s: &mut AppState, rect, _bounds| {
                if rect[2] > 100.0 {
                    let cols = (rect[2] / CELL_W).floor().max(1.0) as usize;
                    if cols != s.gallery_cols || (s.gallery_grid_w - rect[2]).abs() > 2.0 {
                        s.gallery_cols = cols;
                        s.gallery_grid_w = rect[2];
                    }
                }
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
                        build_tile(s, vis_idx)
                    }
                },
            )
    };

    col()
        .key("gallery-scroll")
        .grow(1.0)
        .h_full()
        .min_h(0.0)
        .px(14.0)
        .py(8.0)
        .justify_start()
        .scroll(rune::ScrollSpec::default())
        .on_scroll_offset_state(|s: &mut AppState, pos: rune::ScrollPos, tx: &mut Tx| {
            if pos.viewport[1] > 100.0 {
                s.gallery_viewport_h = pos.viewport[1];
            }
            if let Some(restore_y) = s.pending_gallery_scroll {
                let clamped = restore_y.min(pos.max[1].max(0.0));
                if pos.max[1] > 0.0 || restore_y <= 0.5 || (pos.offset[1] - clamped).abs() <= 1.0 {
                    tx.scroll_to_instant("gallery-scroll", 0.0, clamped);
                    s.gallery_scroll_y = clamped;
                    s.pending_gallery_scroll = None;
                }
            } else {
                s.gallery_scroll_y = pos.offset[1].max(0.0);
            }
            s.request_thumbnails_for_viewport();
        })
        .child(grid_child)
}

fn build_section_header(s: &AppState, sec_idx: usize) -> El {
    let Some(sec) = s.sections.get(sec_idx) else {
        return el().h(36.0).w_full();
    };
    row()
        .w_full()
        .h(36.0)
        .px(4.0)
        .items_center()
        .gap(10.0)
        .fill(theme::bg_canvas())
        .child(
            text(sec.label.clone())
                .font(theme::section_style())
                .color(theme::text_primary())
                .truncate()
                .shrink(),
        )
        .child(
            text(format!("{} items", sec.indices.len()))
                .font(theme::small_style())
                .color(theme::text_muted()),
        )
}

fn build_tile(s: &AppState, vis_idx: usize) -> El {
    let Some(item) = s.item_at_visible(vis_idx) else {
        return el().size(CELL_W, CELL_H);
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

    // Thumbnail visual or skeleton placeholder
    let media_el = match s.thumb_for(item) {
        Some((px, baked_rot)) => {
            let mut img = el()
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
        .w(CELL_W - 14.0)
        .h(CELL_H - 14.0)
        .radius(8.0)
        .clip_rounded(8.0)
        .fill(theme::bg_elevated())
        .border(border_w, border_col)
        .opacity(if compare_disabled { 0.35 } else { 1.0 })
        .child(media_el);

    // Top-left: selection checkbox (when in selection or compare-select mode)
    if show_checkbox {
        let cb = el()
            .size(20.0, 20.0)
            .radius(10.0)
            .absolute(8.0, 8.0)
            .center()
            .fill(if is_selected {
                theme::accent()
            } else {
                theme::bg_hud_pill()
            })
            .border(1.5, if is_selected { theme::text_primary() } else { theme::border_strong() })
            .child(
                text(if is_selected { "✓" } else { "" })
                    .font(theme::micro_style())
                    .color(theme::text_primary()),
            );
        card = card.child(cb);
    }

    // Top-right: crisp red ✕ badge when rejected (never auto-hidden unless filtered)
    if item.is_rejected {
        card = card.child(
            row()
                .w_full()
                .absolute(0.0, 0.0)
                .justify_end()
                .px(8.0)
                .py(8.0)
                .child(
                    el().size(22.0, 22.0)
                        .radius(11.0)
                        .center()
                        .fill(theme::reject_red())
                        .child(
                            text("✕")
                                .font(theme::micro_style())
                                .color(theme::text_primary()),
                        ),
                ),
        );
    }

    // Bottom-left: star rating & favorite heart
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

    // Bottom-right: video duration pill and/or non-destructive rotation badge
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

    // Outer halo ring on active tile makes hjkl selection unmistakable over bright photos.
    let mut cell = el()
        .size(CELL_W, CELL_H)
        .center()
        .on_press(move |s: &mut AppState, tx: &mut Tx| {
            let mods = tx.mods();
            if s.compare_select_mode || s.selection_mode {
                if mods.shift {
                    s.select_range_to(click_idx_val(vis_idx));
                } else {
                    s.toggle_selection_at(click_idx_val(vis_idx));
                }
                s.active_index = vis_idx;
            } else if mods.ctrl || mods.cmd {
                s.toggle_selection_at(vis_idx);
                s.active_index = vis_idx;
            } else if mods.shift {
                s.select_range_to(vis_idx);
                s.active_index = vis_idx;
            } else {
                s.active_index = vis_idx;
                s.view_mode = ViewMode::Pillarbox;
                s.pending_filmstrip_center = true;
                s.pending_filmstrip_instant = true;
                s.request_active_media();
            }
        });

    if is_active {
        let halo = el()
            .w(CELL_W - 6.0)
            .h(CELL_H - 6.0)
            .radius(11.0)
            .fill(theme::accent_halo())
            .center()
            .child(card);
        cell = cell.child(halo);
    } else {
        cell = cell.child(card);
    }
    cell
}

#[inline]
fn click_idx_val(v: usize) -> usize {
    v
}

fn build_date_scrubber(s: &AppState) -> El {
    let mut rail = col()
        .key("date-scrubber")
        .w(54.0)
        .h_full()
        .py(10.0)
        .gap(4.0)
        .items_center()
        .justify_center()
        .fill(theme::bg_surface())
        .border(1.0, theme::border_subtle());

    let n = s.sections.len();
    if n == 0 {
        return rail;
    }

    // Evenly sample up to 22 date pills while always preserving first and last section.
    let max_pills = 22usize;
    let sampled: Vec<usize> = if n <= max_pills {
        (0..n).collect()
    } else {
        (0..max_pills)
            .map(|i| (i * (n - 1)) / (max_pills - 1))
            .collect()
    };
    let active_sec = s.active_section_index().unwrap_or(0);

    for sec_idx in sampled {
        let sec = &s.sections[sec_idx];
        let first_idx = sec.indices.first().copied().unwrap_or(0);
        let first_tile_key = s
            .item_at_visible(first_idx)
            .map(|it| format!("tile-{}", it.media_key.as_str()));
        let is_cur = sec_idx == active_sec
            || (n > max_pills && sec_idx.abs_diff(active_sec) <= n / (max_pills * 2));
        let short: String = sec.key.chars().skip(5).collect();
        let dot = el()
            .key(format!("scrub-{}", sec.key))
            .w(44.0)
            .h(18.0)
            .radius(4.0)
            .center()
            .fill(if is_cur {
                theme::accent()
            } else {
                theme::bg_elevated()
            })
            .border(
                1.0,
                if is_cur {
                    theme::accent_bright()
                } else {
                    theme::border_subtle()
                },
            )
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                s.active_index = first_idx;
                let target_y = s.section_scroll_y(sec_idx);
                s.gallery_scroll_y = target_y;
                tx.scroll_to_y("gallery-scroll", target_y);
                if let Some(ref tk) = first_tile_key {
                    tx.scroll_into_view_in("gallery-scroll", tk.clone());
                }
                s.request_thumbnails_for_viewport();
            })
            .child(
                text(if short.is_empty() {
                    "•".to_string()
                } else {
                    short
                })
                .font(tiny_text_style())
                .color(if is_cur {
                    theme::text_primary()
                } else {
                    theme::text_secondary()
                }),
            );
        rail = rail.child(dot);
    }
    rail
}

fn tiny_text_style() -> rune::TextStyle {
    rune::TextStyle::new(9.0, 600.0)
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
            el().key("btn-clear-filters")
                .px(16.0)
                .py(8.0)
                .radius(7.0)
                .fill(theme::accent())
                .on_press(|s: &mut AppState| s.clear_filters())
                .child(
                    row().gap(6.0).items_center()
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

pub fn toolbar_btn(key: &'static str, label: &'static str, active: bool) -> El {
    el().key(key)
        .px(10.0)
        .py(5.0)
        .radius(6.0)
        .fill(if active {
            theme::bg_active()
        } else {
            theme::bg_elevated()
        })
        .border(1.0, if active { theme::accent() } else { theme::border_subtle() })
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

fn toolbar_btn_keycap(key: &'static str, label: &'static str, cap: &str, active: bool) -> El {
    el().key(key)
        .px(8.0)
        .py(4.0)
        .radius(6.0)
        .fill(if active {
            theme::bg_active()
        } else {
            theme::bg_elevated()
        })
        .border(1.0, if active { theme::accent() } else { theme::border_subtle() })
        .child(
            row().gap(5.0).items_center()
                .child(
                    text(label)
                        .font(theme::small_style())
                        .color(if active {
                            theme::text_primary()
                        } else {
                            theme::text_secondary()
                        }),
                )
                .child(theme::keycap_inline(cap)),
        )
}

fn filter_pill(key: &'static str, label: &'static str, active: bool) -> El {
    el().key(key)
        .px(9.0)
        .py(4.0)
        .radius(12.0)
        .fill(if active {
            theme::accent_soft()
        } else {
            theme::bg_elevated()
        })
        .border(1.0, if active { theme::accent() } else { theme::border_subtle() })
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
