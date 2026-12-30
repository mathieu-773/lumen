//! Content-addressed disk LRU thumbnail cache (`$XDG_CACHE_HOME/lumen/thumbs/v4/<prefix>/<key>.webp`).

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

use walkdir::WalkDir;

use crate::model::MediaKey;

pub const THUMB_CACHE_VERSION: &str = "v5";
const MTIME_TOUCH_INTERVAL: std::time::Duration = std::time::Duration::from_secs(6 * 3600);

pub struct DiskThumbCache {
    root_dir: PathBuf,
    cap_bytes: AtomicU64,
}

impl DiskThumbCache {
    pub fn new(base_dir: PathBuf, cap_mb: u64) -> Self {
        cleanup_legacy_cache_dirs(&base_dir);
        let root_dir = base_dir.join(THUMB_CACHE_VERSION);
        let _ = fs::create_dir_all(&root_dir);
        Self {
            root_dir,
            cap_bytes: AtomicU64::new(cap_mb.saturating_mul(1024 * 1024)),
        }
    }

    pub fn root_dir(&self) -> &Path {
        &self.root_dir
    }

    pub fn set_cap_mb(&self, cap_mb: u64) {
        self.cap_bytes
            .store(cap_mb.saturating_mul(1024 * 1024), Ordering::Relaxed);
    }

    pub fn path_for(&self, key: &MediaKey) -> PathBuf {
        let prefix = key
            .as_str()
            .split('_')
            .nth(1)
            .and_then(|h| h.get(0..2))
            .unwrap_or("00");
        self.root_dir
            .join(prefix)
            .join(format!("{}.webp", key.as_str()))
    }

    pub fn get(&self, key: &MediaKey) -> Option<Vec<u8>> {
        let path = self.path_for(key);
        let bytes = fs::read(&path).ok()?;
        // Only update mtime for LRU tracking when older than 6 hours to avoid metadata write churn on scroll.
        let should_touch = fs::metadata(&path)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|mt| SystemTime::now().duration_since(mt).ok())
            .is_some_and(|age| age >= MTIME_TOUCH_INTERVAL);
        if should_touch {
            let _ = touch_mtime(&path);
        }
        Some(bytes)
    }

    pub fn contains(&self, key: &MediaKey) -> bool {
        self.path_for(key).is_file()
    }

    pub fn put(&self, key: &MediaKey, webp_bytes: &[u8]) -> io::Result<()> {
        let path = self.path_for(key);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension("webp.tmp");
        fs::write(&tmp, webp_bytes)?;
        fs::rename(&tmp, &path)?;
        Ok(())
    }

    /// Calculate total bytes currently used by cached WebP thumbnails.
    pub fn total_bytes(&self) -> u64 {
        WalkDir::new(&self.root_dir)
            .into_iter()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_type().is_file())
            .filter_map(|e| e.metadata().ok())
            .map(|m| m.len())
            .sum()
    }

    /// Prune oldest-modified thumbnails until total size is at or below `cap_bytes`.
    /// Returns number of deleted files.
    pub fn prune_lru(&self) -> usize {
        let cap = self.cap_bytes.load(Ordering::Relaxed);
        let mut entries: Vec<(SystemTime, u64, PathBuf)> = WalkDir::new(&self.root_dir)
            .into_iter()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_type().is_file())
            .filter_map(|e| {
                let p = e.path().to_path_buf();
                if p.extension().and_then(|s| s.to_str()) != Some("webp") {
                    return None;
                }
                let meta = e.metadata().ok()?;
                let mtime = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
                Some((mtime, meta.len(), p))
            })
            .collect();

        let mut total: u64 = entries.iter().map(|(_, sz, _)| *sz).sum();
        if total <= cap {
            return 0;
        }

        // Oldest first.
        entries.sort_by_key(|(mtime, _, _)| *mtime);
        let mut removed = 0usize;
        for (_, sz, path) in entries {
            if total <= cap {
                break;
            }
            if fs::remove_file(&path).is_ok() {
                total = total.saturating_sub(sz);
                removed += 1;
            }
        }
        removed
    }

    /// Delete a single cached thumbnail (e.g., when the source file was deleted from disk).
    pub fn remove(&self, key: &MediaKey) -> bool {
        let path = self.path_for(key);
        fs::remove_file(path).is_ok()
    }

    /// Delete every cached thumbnail file.
    pub fn clear_all(&self) -> io::Result<()> {
        if self.root_dir.exists() {
            fs::remove_dir_all(&self.root_dir)?;
        }
        fs::create_dir_all(&self.root_dir)?;
        Ok(())
    }
}

fn touch_mtime(path: &Path) -> io::Result<()> {
    let f = fs::File::options().write(true).open(path)?;
    f.set_modified(SystemTime::now())?;
    Ok(())
}

/// Remove legacy unversioned v1 `<2-hex>/`, v2 (400 px), v3 (600 px), and v4 (HDR race) cache
/// directories while leaving `v5/` and unrelated directories untouched.
fn cleanup_legacy_cache_dirs(base_dir: &Path) {
    let Ok(entries) = fs::read_dir(base_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if !ft.is_dir() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let is_v1_hex = name.len() == 2 && name.bytes().all(|b| b.is_ascii_hexdigit());
        if is_v1_hex || matches!(name, "v2" | "v3" | "v4") {
            let _ = fs::remove_dir_all(&path);
        }
    }
}
