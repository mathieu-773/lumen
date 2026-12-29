//! View builders for Lumen's view modes and modal overlays.

pub mod compare;
pub mod gallery;
pub mod modals;
pub mod pillarbox;

use rune::{Cx, El, el, text};

use crate::state::{AppState, ViewMode};
use crate::theme;

/// Root view function passed to Rune (`fn view(&AppState, &mut Cx<AppState>) -> El`).
pub fn view(s: &AppState, _cx: &mut Cx<AppState>) -> El {
    let base = match &s.view_mode {
        ViewMode::Gallery => gallery::build_gallery(s),
        ViewMode::Pillarbox => pillarbox::build_pillarbox(s),
        ViewMode::Fullscreen { .. } => pillarbox::build_fullscreen(s),
        ViewMode::Compare {
            keys,
            focused_pane,
            show_inspector,
            ..
        } => compare::build_compare(s, keys, *focused_pane, *show_inspector),
    };

    let mut root = el()
        .key("lumen-root")
        .w_full()
        .h_full()
        .min_h(0.0)
        .fill(theme::bg_canvas())
        .child(base);

    if let Some(modal) = modals::build_modal(s) {
        root = root.child(modal);
    }

    if let Some(ref toast) = s.toast {
        root = root.child(
            el().key("lumen-toast")
                .w_full()
                .h_full()
                .absolute(0.0, 0.0)
                .items_end()
                .justify_center()
                .pb(26.0)
                .child(
                    el().px(16.0)
                        .py(9.0)
                        .radius(10.0)
                        .fill(theme::bg_hud_pill())
                        .border(1.0, theme::border_strong())
                        .child(
                            text(toast.text.clone())
                                .font(theme::body_medium_style())
                                .color(theme::text_primary()),
                        ),
                ),
        );
    }

    root
}
