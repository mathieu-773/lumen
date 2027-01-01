//! Crisp 24x24 Lucide/Adwaita-style vector SVG icons rendered natively via `rune::icon`.

use rune::{Color, El, Icon};

pub fn svg(ic: &'static Icon, size: f32, col: Color) -> El {
    rune::icon(ic, size).color(col)
}

pub static FOLDER_OPEN: Icon = Icon {
    name: "lumen-folder-open",
    view: 24.0,
    body: r#"<path d="M2 6a2 2 0 0 1 2-2h5l2 2h9a2 2 0 0 1 2 2v2H2V6z" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linejoin="round"/><path d="M2 10h20l-2 9a2 2 0 0 1-2 1H6a2 2 0 0 1-2-1L2 10z" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linejoin="round"/>"#,
};

pub static FOLDER_TREE: Icon = Icon {
    name: "lumen-folder-tree",
    view: 24.0,
    body: r#"<path d="M4 4v14a2 2 0 0 0 2 2h4" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round"/><path d="M4 9h6" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round"/><rect x="10" y="6" width="10" height="6" rx="1.5" fill="none" stroke="currentColor" stroke-width="1.75"/><rect x="10" y="15" width="10" height="5" rx="1.5" fill="none" stroke="currentColor" stroke-width="1.75"/>"#,
};

pub static SORT_ASC: Icon = Icon {
    name: "lumen-sort-asc",
    view: 24.0,
    body: r#"<path d="M7 19V5M7 5L3.5 8.5M7 5l3.5 3.5" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"/><path d="M13 8h7M13 13h5M13 18h3" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round"/>"#,
};

pub static SORT_DESC: Icon = Icon {
    name: "lumen-sort-desc",
    view: 24.0,
    body: r#"<path d="M7 5v14M7 19l-3.5-3.5M7 19l3.5-3.5" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"/><path d="M13 8h3M13 13h5M13 18h7" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round"/>"#,
};

pub static GRID_UNIFORM: Icon = Icon {
    name: "lumen-grid-uniform",
    view: 24.0,
    body: r#"<rect x="3" y="3" width="7" height="7" rx="1.5" fill="none" stroke="currentColor" stroke-width="1.75"/><rect x="14" y="3" width="7" height="7" rx="1.5" fill="none" stroke="currentColor" stroke-width="1.75"/><rect x="3" y="14" width="7" height="7" rx="1.5" fill="none" stroke="currentColor" stroke-width="1.75"/><rect x="14" y="14" width="7" height="7" rx="1.5" fill="none" stroke="currentColor" stroke-width="1.75"/>"#,
};

pub static GRID_JUSTIFIED: Icon = Icon {
    name: "lumen-grid-justified",
    view: 24.0,
    body: r#"<rect x="3" y="3" width="11" height="7" rx="1.5" fill="none" stroke="currentColor" stroke-width="1.75"/><rect x="17" y="3" width="4" height="7" rx="1.5" fill="none" stroke="currentColor" stroke-width="1.75"/><rect x="3" y="13" width="6" height="8" rx="1.5" fill="none" stroke="currentColor" stroke-width="1.75"/><rect x="12" y="13" width="9" height="8" rx="1.5" fill="none" stroke="currentColor" stroke-width="1.75"/>"#,
};

pub static CHECK_SQUARE: Icon = Icon {
    name: "lumen-check-square",
    view: 24.0,
    body: r#"<rect x="3" y="3" width="18" height="18" rx="3" fill="none" stroke="currentColor" stroke-width="1.75"/><path d="M8 12.5l2.8 2.8L16.5 9.5" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

pub static COLUMNS_2: Icon = Icon {
    name: "lumen-columns-2",
    view: 24.0,
    body: r#"<rect x="3" y="4" width="18" height="16" rx="2" fill="none" stroke="currentColor" stroke-width="1.75"/><path d="M12 4v16" fill="none" stroke="currentColor" stroke-width="1.75"/>"#,
};

pub static EXPORT_OUT: Icon = Icon {
    name: "lumen-export",
    view: 24.0,
    body: r#"<path d="M12 15V4M12 4l-4 4M12 4l4 4" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"/><path d="M4 14v4a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2v-4" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round"/>"#,
};

pub static KEYBOARD: Icon = Icon {
    name: "lumen-keyboard",
    view: 24.0,
    body: r#"<rect x="2" y="5" width="20" height="14" rx="2" fill="none" stroke="currentColor" stroke-width="1.75"/><path d="M6 9h2M11 9h2M16 9h2M6 13h2M11 13h2M16 13h2M8 16h8" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round"/>"#,
};

pub static SETTINGS: Icon = Icon {
    name: "lumen-settings",
    view: 24.0,
    body: r#"<circle cx="12" cy="12" r="3" fill="none" stroke="currentColor" stroke-width="1.75"/><path d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 1 1-2.83 2.83l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 1 1-4 0v-.09a1.65 1.65 0 0 0-1-1.51 1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 1 1-2.83-2.83l.06-.06a1.65 1.65 0 0 0 .33-1.82 1.65 1.65 0 0 0-1.51-1H3a2 2 0 1 1 0-4h.09a1.65 1.65 0 0 0 1.51-1 1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 1 1 2.83-2.83l.06.06a1.65 1.65 0 0 0 1.82.33h.01a1.65 1.65 0 0 0 1-1.51V3a2 2 0 1 1 4 0v.09a1.65 1.65 0 0 0 1 1.51h.01a1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 1 1 2.83 2.83l-.06.06a1.65 1.65 0 0 0-.33 1.82v.01a1.65 1.65 0 0 0 1.51 1H21a2 2 0 1 1 0 4h-.09a1.65 1.65 0 0 0-1.51 1z" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linejoin="round"/>"#,
};

pub static STAR: Icon = Icon {
    name: "lumen-star",
    view: 24.0,
    body: r#"<path d="M12 3l2.7 5.5 6.1.9-4.4 4.3 1 6.1L12 16.9 6.6 19.8l1-6.1-4.4-4.3 6.1-.9L12 3z" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linejoin="round"/>"#,
};

pub static HEART: Icon = Icon {
    name: "lumen-heart",
    view: 24.0,
    body: r#"<path d="M20.8 5.6a5 5 0 0 0-7.1 0L12 7.3l-1.7-1.7a5 5 0 0 0-7.1 7.1l1.7 1.7L12 21l7.1-6.6 1.7-1.7a5 5 0 0 0 0-7.1z" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linejoin="round"/>"#,
};

pub static X_CIRCLE: Icon = Icon {
    name: "lumen-x-circle",
    view: 24.0,
    body: r#"<circle cx="12" cy="12" r="9" fill="none" stroke="currentColor" stroke-width="1.75"/><path d="M9 9l6 6M15 9l-6 6" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round"/>"#,
};

pub static CALENDAR: Icon = Icon {
    name: "lumen-calendar",
    view: 24.0,
    body: r#"<rect x="3" y="5" width="18" height="16" rx="2" fill="none" stroke="currentColor" stroke-width="1.75"/><path d="M16 3v4M8 3v4M3 10h18" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round"/>"#,
};

pub static MAP_PIN: Icon = Icon {
    name: "lumen-map-pin",
    view: 24.0,
    body: r#"<path d="M12 21s7-6.1 7-11a7 7 0 1 0-14 0c0 4.9 7 11 7 11z" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linejoin="round"/><circle cx="12" cy="10" r="2.5" fill="none" stroke="currentColor" stroke-width="1.75"/>"#,
};

pub static CAMERA: Icon = Icon {
    name: "lumen-camera",
    view: 24.0,
    body: r#"<path d="M4 8h3l1.5-2.5h7L17 8h3a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2v-8a2 2 0 0 1 2-2z" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linejoin="round"/><circle cx="12" cy="13.5" r="3.5" fill="none" stroke="currentColor" stroke-width="1.75"/>"#,
};

pub static VIDEO: Icon = Icon {
    name: "lumen-video",
    view: 24.0,
    body: r#"<rect x="2" y="6" width="14" height="12" rx="2" fill="none" stroke="currentColor" stroke-width="1.75"/><path d="M16 10l6-3v10l-6-3v-4z" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linejoin="round"/>"#,
};

pub static COPY: Icon = Icon {
    name: "lumen-copy",
    view: 24.0,
    body: r#"<rect x="9" y="9" width="11" height="11" rx="2" fill="none" stroke="currentColor" stroke-width="1.75"/><path d="M5 15H4a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h8a2 2 0 0 1 2 2v1" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round"/>"#,
};

pub static CHECK: Icon = Icon {
    name: "lumen-check",
    view: 24.0,
    body: r#"<path d="M5 12.5l4.5 4.5L19 7.5" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

pub static ROTATE_CW: Icon = Icon {
    name: "lumen-rotate-cw",
    view: 24.0,
    body: r#"<path d="M20 4v6h-6" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"/><path d="M18.5 14A7.5 7.5 0 1 1 19 9.5L20 10" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round"/>"#,
};

pub static SEARCH: Icon = Icon {
    name: "lumen-search",
    view: 24.0,
    body: r#"<circle cx="11" cy="11" r="7" fill="none" stroke="currentColor" stroke-width="1.75"/><path d="M20 20l-3.8-3.8" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round"/>"#,
};

pub static PLAY: Icon = Icon {
    name: "lumen-play",
    view: 24.0,
    body: r#"<path d="M7 5l12 7-12 7V5z" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linejoin="round"/>"#,
};

pub static PAUSE: Icon = Icon {
    name: "lumen-pause",
    view: 24.0,
    body: r#"<rect x="6" y="5" width="4" height="14" rx="1" fill="none" stroke="currentColor" stroke-width="1.75"/><rect x="14" y="5" width="4" height="14" rx="1" fill="none" stroke="currentColor" stroke-width="1.75"/>"#,
};

pub static VOLUME_ON: Icon = Icon {
    name: "lumen-volume-on",
    view: 24.0,
    body: r#"<path d="M11 5L6 9H3v6h3l5 4V5z" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linejoin="round"/><path d="M15.5 8.5a5 5 0 0 1 0 7M18.5 5.5a9 9 0 0 1 0 13" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round"/>"#,
};

pub static VOLUME_OFF: Icon = Icon {
    name: "lumen-volume-off",
    view: 24.0,
    body: r#"<path d="M11 5L6 9H3v6h3l5 4V5z" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linejoin="round"/><path d="M16 9l5 6M21 9l-5 6" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round"/>"#,
};

pub static MAXIMIZE: Icon = Icon {
    name: "lumen-maximize",
    view: 24.0,
    body: r#"<path d="M8 3H3v5M16 3h5v5M21 16v5h-5M8 21H3v-5" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

pub static CLOSE: Icon = Icon {
    name: "lumen-close",
    view: 24.0,
    body: r#"<path d="M6 6l12 12M18 6L6 18" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round"/>"#,
};

pub static FILTER_X: Icon = Icon {
    name: "lumen-filter-x",
    view: 24.0,
    body: r#"<path d="M3 5h18l-7 8v6l-4-2v-4L3 5z" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linejoin="round"/>"#,
};

pub static HEART_FILLED: Icon = Icon {
    name: "lumen-heart-filled",
    view: 24.0,
    body: r#"<path d="M20.8 5.6a5 5 0 0 0-7.1 0L12 7.3l-1.7-1.7a5 5 0 0 0-7.1 7.1l1.7 1.7L12 21l7.1-6.6 1.7-1.7a5 5 0 0 0 0-7.1z" fill="currentColor" stroke="currentColor" stroke-width="1.75" stroke-linejoin="round"/>"#,
};

pub static TRASH: Icon = Icon {
    name: "lumen-trash",
    view: 24.0,
    body: r#"<path d="M3 6h18M8 6V4h8v2M6 6l1 14h10l1-14M10 11v6M14 11v6" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

pub static REFRESH: Icon = Icon {
    name: "lumen-refresh",
    view: 24.0,
    body: r#"<path d="M21 12a9 9 0 1 1-2.64-6.36L21 8" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"/><path d="M21 3v5h-5" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

pub static TERMINAL: Icon = Icon {
    name: "lumen-terminal",
    view: 24.0,
    body: r#"<path d="M5 7l5 5-5 5M12 17h7" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

/// Focus-brackets with blurred inner circle and diagonal slash ("subject out of focus / needs refocus").
pub static FOCUS_OFF: Icon = Icon {
    name: "lumen-focus-off",
    view: 24.0,
    body: r#"<path d="M4 9V6a2 2 0 0 1 2-2h3M15 4h3a2 2 0 0 1 2 2v3M20 15v3a2 2 0 0 1-2 2h-3M9 20H6a2 2 0 0 1-2-2v-3" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"/><circle cx="12" cy="12" r="3" fill="none" stroke="currentColor" stroke-width="1.75" stroke-dasharray="2 2"/><path d="M5 5l14 14" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round"/>"#,
};
