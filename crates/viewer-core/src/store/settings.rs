//! Atomic JSON persistence for `AppSettings` and `WindowState`.

use std::fs;
use std::io;
use std::path::Path;

use serde::{Serialize, de::DeserializeOwned};

use crate::model::{AppSettings, WindowState};

pub fn load_settings(path: &Path) -> AppSettings {
    load_json(path).unwrap_or_default()
}

pub fn save_settings(path: &Path, settings: &AppSettings) -> io::Result<()> {
    save_json_atomic(path, settings)
}

pub fn load_window_state(path: &Path) -> WindowState {
    load_json(path).unwrap_or_default()
}

pub fn save_window_state(path: &Path, state: &WindowState) -> io::Result<()> {
    save_json_atomic(path, state)
}

fn load_json<T: DeserializeOwned>(path: &Path) -> Option<T> {
    let text = fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

fn save_json_atomic<T: Serialize>(path: &Path, value: &T) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("json.tmp");
    let data = serde_json::to_vec_pretty(value)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    fs::write(&tmp, data)?;
    fs::rename(&tmp, path)?;
    Ok(())
}
