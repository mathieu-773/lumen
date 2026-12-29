//! XDG-compliant filesystem paths for Lumen (all mutable state lives on internal NVMe).

use std::path::{Path, PathBuf};

const APP_DIR: &str = "lumen";

#[derive(Debug, Clone)]
pub struct LumenPaths {
    pub data_dir: PathBuf,
    pub cache_dir: PathBuf,
    pub state_dir: PathBuf,
    pub config_dir: PathBuf,
}

impl LumenPaths {
    /// Resolve paths from XDG Base Directory environment variables, falling back to `~/.local/*`,
    /// `~/.cache`, and `~/.config`.
    pub fn from_env() -> Self {
        let base_dirs = directories::BaseDirs::new();
        let home = base_dirs
            .as_ref()
            .map(|b| b.home_dir().to_path_buf())
            .or_else(|| std::env::var_os("HOME").map(PathBuf::from))
            .unwrap_or_else(|| PathBuf::from("/tmp"));

        let data_home = xdg_var("XDG_DATA_HOME").unwrap_or_else(|| home.join(".local/share"));
        let cache_home = xdg_var("XDG_CACHE_HOME").unwrap_or_else(|| home.join(".cache"));
        let state_home = xdg_var("XDG_STATE_HOME").unwrap_or_else(|| home.join(".local/state"));
        let config_home = xdg_var("XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config"));

        Self {
            data_dir: data_home.join(APP_DIR),
            cache_dir: cache_home.join(APP_DIR),
            state_dir: state_home.join(APP_DIR),
            config_dir: config_home.join(APP_DIR),
        }
    }

    /// Build isolated paths rooted under `root` (useful for unit/integration tests and headless runs).
    pub fn from_root(root: impl AsRef<Path>) -> Self {
        let r = root.as_ref();
        Self {
            data_dir: r.join("data").join(APP_DIR),
            cache_dir: r.join("cache").join(APP_DIR),
            state_dir: r.join("state").join(APP_DIR),
            config_dir: r.join("config").join(APP_DIR),
        }
    }

    pub fn db_path(&self) -> PathBuf {
        self.data_dir.join("library.sqlite")
    }

    pub fn thumbs_dir(&self) -> PathBuf {
        self.cache_dir.join("thumbs")
    }

    /// Deterministic sharded path for a thumbnail WebP file.
    pub fn thumb_path(&self, media_key: &str) -> PathBuf {
        let prefix = media_key
            .split('_')
            .nth(1)
            .and_then(|h| h.get(0..2))
            .unwrap_or("00");
        self.thumbs_dir()
            .join(prefix)
            .join(format!("{media_key}.webp"))
    }

    pub fn logs_dir(&self) -> PathBuf {
        self.state_dir.join("logs")
    }

    pub fn log_file_path(&self) -> PathBuf {
        self.logs_dir().join("lumen.jsonl")
    }

    pub fn window_state_path(&self) -> PathBuf {
        self.state_dir.join("window_state.json")
    }

    pub fn settings_path(&self) -> PathBuf {
        self.config_dir.join("settings.json")
    }

    /// Ensure all XDG subdirectories exist.
    pub fn ensure_dirs(&self) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.data_dir)?;
        std::fs::create_dir_all(self.thumbs_dir())?;
        std::fs::create_dir_all(self.logs_dir())?;
        std::fs::create_dir_all(&self.config_dir)?;
        Ok(())
    }
}

fn xdg_var(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
}
