//! Recursive directory scanner and content-addressed BLAKE3 media fingerprinting.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use walkdir::WalkDir;

use crate::model::{MediaKey, MediaType};

/// Size of each edge chunk hashed for partial BLAKE3 fingerprinting (64 KiB).
pub const PARTIAL_HASH_CHUNK: u64 = 64 * 1024;
/// Threshold below which the entire file is hashed (`128 KiB`).
pub const FULL_HASH_THRESHOLD: u64 = PARTIAL_HASH_CHUNK * 2;

#[derive(Debug, Clone)]
pub struct DiscoveredFile {
    pub path: PathBuf,
    pub media_type: MediaType,
    pub file_size: u64,
    pub mtime_ms: Option<i64>,
}

/// Classify a file path by case-insensitive extension.
pub fn classify_media_path(path: &Path) -> Option<MediaType> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "heic" | "heif" | "avif" | "jpg" | "jpeg" | "webp" | "png" | "tif" | "tiff" => {
            Some(MediaType::Image)
        }
        "mp4" | "mov" => Some(MediaType::Video),
        _ => None,
    }
}

/// Compute content-addressed identity:
/// `MediaKey = (file_size_bytes, BLAKE3(first 64 KiB || last 64 KiB))`.
/// Files smaller than 128 KiB are hashed in full. Never writes anything to the media folder.
pub fn compute_media_key(path: &Path) -> io::Result<(MediaKey, u64)> {
    let mut file = File::open(path)?;
    let size = file.metadata()?.len();
    let mut hasher = blake3::Hasher::new();

    if size < FULL_HASH_THRESHOLD {
        let mut buf = Vec::with_capacity(size as usize);
        file.read_to_end(&mut buf)?;
        hasher.update(&buf);
    } else {
        let mut chunk = vec![0u8; PARTIAL_HASH_CHUNK as usize];
        file.read_exact(&mut chunk)?;
        hasher.update(&chunk);

        file.seek(SeekFrom::End(-(PARTIAL_HASH_CHUNK as i64)))?;
        file.read_exact(&mut chunk)?;
        hasher.update(&chunk);
    }

    let hex = hasher.finalize().to_hex();
    Ok((MediaKey(format!("{size}_{hex}")), size))
}

/// Recursively (or non-recursively) discover supported media files under `root`, skipping hidden
/// dotfiles and dot-directories.
pub fn scan_folder(root: &Path, include_subfolders: bool) -> Vec<DiscoveredFile> {
    let mut walker = WalkDir::new(root).follow_links(false);
    if !include_subfolders {
        walker = walker.max_depth(1);
    }

    let mut out = Vec::new();
    for entry in walker.into_iter().filter_entry(|e| {
        if e.depth() == 0 {
            return true;
        }
        !e.file_name()
            .to_str()
            .map(|n| n.starts_with('.'))
            .unwrap_or(false)
    }) {
        let Ok(entry) = entry else { continue };
        if !entry.file_type().is_file() {
            continue;
        }
        let path = entry.path();
        let Some(media_type) = classify_media_path(path) else {
            continue;
        };
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        let mtime_ms = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as i64);
        out.push(DiscoveredFile {
            path: path.to_path_buf(),
            media_type,
            file_size: meta.len(),
            mtime_ms,
        });
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
}
