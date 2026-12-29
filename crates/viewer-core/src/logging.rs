//! Structured rolling JSONL logging and mandatory degraded-path event helpers.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use chrono::Utc;
use tracing_subscriber::filter::EnvFilter;
use tracing_subscriber::prelude::*;
use tracing_subscriber::reload;

const MAX_LOG_BYTES: u64 = 10 * 1024 * 1024; // 10 MiB
const MAX_ROTATED_FILES: usize = 5;

/// Canonical event codes required by specification §10.1.
pub mod event_code {
    pub const VIDEO_VAAPI_FALLBACK_SW: &str = "video.vaapi_fallback_sw";
    pub const EXIF_XIAOMI_OFFSET_FALLBACK: &str = "exif.xiaomi_offset_fallback";
    pub const METADATA_TIMESTAMP_FALLBACK: &str = "metadata.timestamp_fallback";
    pub const COLOR_ICC_TRANSFORM_FAILED: &str = "color.icc_transform_failed";
    pub const DECODE_SLOW_FRAME: &str = "decode.slow_frame";
    pub const GPU_TEXTURE_UPLOAD_ERROR: &str = "gpu.texture_upload_error";
    pub const STORE_SQLITE_ERROR: &str = "store.sqlite_error";
}

/// Handle allowing runtime log verbosity updates (`INFO` / `DEBUG`) from Settings.
#[derive(Clone)]
pub struct LogHandle {
    reload: reload::Handle<EnvFilter, tracing_subscriber::Registry>,
    log_dir: PathBuf,
}

impl LogHandle {
    pub fn set_level(&self, level: &str) -> Result<(), String> {
        let normalized = match level.to_ascii_lowercase().as_str() {
            "debug" => "debug",
            "trace" => "trace",
            "warn" => "warn",
            "error" => "error",
            _ => "info",
        };
        let filter = EnvFilter::try_new(normalized).map_err(|e| e.to_string())?;
        self.reload.reload(filter).map_err(|e| e.to_string())
    }

    pub fn log_dir(&self) -> &Path {
        &self.log_dir
    }

    /// Return the path to the most recently modified `lumen*.jsonl` file in the log directory.
    pub fn latest_log_path(&self) -> PathBuf {
        let mut candidates: Vec<(std::time::SystemTime, PathBuf)> = fs::read_dir(&self.log_dir)
            .into_iter()
            .flatten()
            .filter_map(|e| e.ok())
            .filter_map(|e| {
                let p = e.path();
                let name = p.file_name()?.to_str()?;
                if name.starts_with("lumen") && name.ends_with(".jsonl") {
                    let mtime = e.metadata().ok()?.modified().ok()?;
                    Some((mtime, p))
                } else {
                    None
                }
            })
            .collect();
        candidates.sort_by(|a, b| b.0.cmp(&a.0));
        candidates
            .into_iter()
            .next()
            .map(|(_, p)| p)
            .unwrap_or_else(|| self.log_dir.join("lumen.jsonl"))
    }
}

static LOG_HANDLE: OnceLock<LogHandle> = OnceLock::new();

pub fn global_log_handle() -> Option<LogHandle> {
    LOG_HANDLE.get().cloned()
}

/// Initialize global `tracing` subscriber writing rolling JSONL logs to `log_dir/lumen.jsonl`
/// and human-readable output to stderr. Safe to call multiple times (subsequent calls return the
/// existing handle without panicking).
pub fn init_logging(log_dir: &Path, default_level: &str) -> io::Result<LogHandle> {
    if let Some(existing) = LOG_HANDLE.get() {
        return Ok(existing.clone());
    }
    fs::create_dir_all(log_dir)?;

    let env_filter = EnvFilter::try_from_default_env()
        .or_else(|_| EnvFilter::try_new(default_level))
        .unwrap_or_else(|_| EnvFilter::new("info"));
    let (filter_layer, reload_handle) = reload::Layer::new(env_filter);

    let writer = RollingJsonlWriter::new(log_dir.to_path_buf(), MAX_LOG_BYTES, MAX_ROTATED_FILES)?;
    let make_writer = SharedWriter(Arc::new(Mutex::new(writer)));

    let file_layer = tracing_subscriber::fmt::layer()
        .json()
        .with_current_span(false)
        .with_span_list(false)
        .with_target(true)
        .with_thread_ids(false)
        .with_writer(make_writer);

    let stderr_layer = tracing_subscriber::fmt::layer()
        .with_target(true)
        .with_writer(io::stderr);

    let subscriber = tracing_subscriber::registry()
        .with(filter_layer)
        .with(file_layer)
        .with(stderr_layer);

    let handle = LogHandle {
        reload: reload_handle,
        log_dir: log_dir.to_path_buf(),
    };

    if tracing::subscriber::set_global_default(subscriber).is_ok() {
        let _ = LOG_HANDLE.set(handle.clone());
    }
    Ok(handle)
}

#[derive(Clone)]
struct SharedWriter(Arc<Mutex<RollingJsonlWriter>>);

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for SharedWriter {
    type Writer = SharedWriterGuard;

    fn make_writer(&'a self) -> Self::Writer {
        SharedWriterGuard(Arc::clone(&self.0))
    }
}

struct SharedWriterGuard(Arc<Mutex<RollingJsonlWriter>>);

impl Write for SharedWriterGuard {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut guard = self
            .0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        let mut guard = self
            .0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.flush()
    }
}

/// Rolling JSONL writer rotating daily or when the active file reaches `max_bytes`, keeping at
/// most `max_rotated` archived files.
pub struct RollingJsonlWriter {
    dir: PathBuf,
    active_path: PathBuf,
    file: File,
    current_bytes: u64,
    current_day: String,
    max_bytes: u64,
    max_rotated: usize,
}

impl RollingJsonlWriter {
    pub fn new(dir: PathBuf, max_bytes: u64, max_rotated: usize) -> io::Result<Self> {
        fs::create_dir_all(&dir)?;
        let active_path = dir.join("lumen.jsonl");
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&active_path)?;
        let current_bytes = file.metadata().map(|m| m.len()).unwrap_or(0);
        let current_day = Utc::now().format("%Y-%m-%d").to_string();
        Ok(Self {
            dir,
            active_path,
            file,
            current_bytes,
            current_day,
            max_bytes,
            max_rotated,
        })
    }

    fn maybe_rotate(&mut self, incoming: usize) -> io::Result<()> {
        let today = Utc::now().format("%Y-%m-%d").to_string();
        let day_changed = today != self.current_day;
        let size_exceeded = self.current_bytes > 0
            && self.current_bytes.saturating_add(incoming as u64) > self.max_bytes;

        if !day_changed && !size_exceeded {
            return Ok(());
        }

        let _ = self.file.flush();
        let stamp = Utc::now().format("%Y%m%d-%H%M%S-%3f").to_string();
        let rotated = self.dir.join(format!("lumen-{stamp}.jsonl"));
        if self.active_path.exists() {
            let _ = fs::rename(&self.active_path, &rotated);
        }
        self.file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.active_path)?;
        self.current_bytes = 0;
        self.current_day = today;
        self.prune_old();
        Ok(())
    }

    fn prune_old(&self) {
        let mut archives: Vec<(std::time::SystemTime, PathBuf)> = fs::read_dir(&self.dir)
            .into_iter()
            .flatten()
            .filter_map(|e| e.ok())
            .filter_map(|e| {
                let p = e.path();
                let name = p.file_name()?.to_str()?;
                if name.starts_with("lumen-") && name.ends_with(".jsonl") {
                    let mtime = e.metadata().ok()?.modified().ok()?;
                    Some((mtime, p))
                } else {
                    None
                }
            })
            .collect();
        archives.sort_by(|a, b| b.0.cmp(&a.0));
        for (_, old_path) in archives.into_iter().skip(self.max_rotated) {
            let _ = fs::remove_file(old_path);
        }
    }
}

impl Write for RollingJsonlWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let _ = self.maybe_rotate(buf.len());
        let n = self.file.write(buf)?;
        self.current_bytes = self.current_bytes.saturating_add(n as u64);
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

/// Emit a structured WARN event with the required `event_code`, `file_path`, and `reason` fields.
pub fn log_warn_event(code: &str, file_path: &Path, reason: &str) {
    tracing::warn!(
        event_code = code,
        file_path = %file_path.display(),
        reason = reason,
        "{code}: {reason}"
    );
}

/// Emit a structured ERROR event with the required `event_code`, `file_path`, and `reason` fields.
pub fn log_error_event(code: &str, file_path: &Path, reason: &str) {
    tracing::error!(
        event_code = code,
        file_path = %file_path.display(),
        reason = reason,
        "{code}: {reason}"
    );
}
