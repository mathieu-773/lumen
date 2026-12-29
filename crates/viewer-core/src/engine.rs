//! Asynchronous `CoreEngine` decoupling all filesystem I/O, hashing, decoding, SQLite writes,
//! and exports from the Rune UI thread over bounded `flume` channels.

use std::collections::{HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
};
use std::thread::{self, JoinHandle};

use flume::{Receiver, Sender};

use crate::cache::disk::DiskThumbCache;
use crate::cache::ram::{NavDirection, RamFrameCache};
use crate::decode::decode_image_full;
use crate::decode::thumb::get_or_generate_thumbnail;
use crate::ingest::{compute_media_key, scan_folder};
use crate::logging::global_log_handle;
use crate::metadata::build_media_item;
use crate::model::{
    AppSettings, CullingField, CullingMutation, DecodedImage, ExportRequest, ExportSummary,
    MediaItem, MediaKey, MediaType, WindowState,
};
use crate::paths::LumenPaths;
use crate::store::db::LibraryStore;
use crate::store::export::run_export;
use crate::store::settings::{load_settings, load_window_state, save_settings, save_window_state};
use crate::store::undo::UndoStack;
use crate::video::audio::AudioSink;
use crate::video::{VideoDecoder, extract_first_keyframe};
use crate::worker::lower_thread_priority;

#[derive(Debug, Clone)]
pub enum CoreCommand {
    OpenFolder {
        path: PathBuf,
        include_subfolders: bool,
    },
    RequestThumbnails {
        /// Prioritized list (visible rows + 1 screen ahead first).
        items: Vec<(MediaKey, PathBuf, MediaType)>,
    },
    RequestFullFrame {
        key: MediaKey,
        path: PathBuf,
        media_type: MediaType,
        /// Optional prefetch items ordered by priority (current, ahead, behind).
        prefetch: Vec<(MediaKey, PathBuf, MediaType)>,
        direction: NavDirection,
    },
    VideoOpen {
        key: MediaKey,
        path: PathBuf,
        autoplay: bool,
    },
    VideoSetPlaying(bool),
    VideoSeek {
        target_ms: u64,
        throttle: bool,
    },
    VideoSetMuted(bool),
    VideoClose,
    SetCulling {
        key: MediaKey,
        field: CullingField,
        new_value: i64,
    },
    Undo,
    Redo,
    UpdateSettings(AppSettings),
    SaveWindowState(WindowState),
    ClearThumbnailCache,
    RunExport(ExportRequest),
    Shutdown,
}

#[derive(Debug, Clone)]
pub enum CoreEvent {
    FolderScanStarted {
        path: PathBuf,
    },
    FolderItemsBatch {
        path: PathBuf,
        items: Vec<MediaItem>,
    },
    FolderScanComplete {
        path: PathBuf,
        total_items: usize,
        duration_ms: u64,
    },
    ThumbnailReady {
        key: MediaKey,
        image: Arc<DecodedImage>,
    },
    FullFrameReady {
        key: MediaKey,
        image: Arc<DecodedImage>,
    },
    VideoFrame {
        key: MediaKey,
        image: Arc<DecodedImage>,
        pts_ms: u64,
        duration_ms: u64,
        playing: bool,
    },
    FrameEvicted(MediaKey),
    ItemUpdated(MediaItem),
    UndoRedoState {
        can_undo: bool,
        can_redo: bool,
    },
    CacheCleared {
        freed_bytes: u64,
    },
    CacheStats {
        disk_bytes: u64,
        ram_bytes: usize,
    },
    ExportComplete(Result<ExportSummary, String>),
    Toast(String),
    Error(String),
}

struct DecodeJob {
    generation: u64,
    is_full: bool,
    key: MediaKey,
    path: PathBuf,
    media_type: MediaType,
}

struct SharedQueue {
    high_thumbs: VecDeque<DecodeJob>,
    full_frames: VecDeque<DecodeJob>,
    in_flight_thumbs: HashSet<MediaKey>,
    in_flight_full: HashSet<MediaKey>,
    shutdown: bool,
}

pub struct CoreEngine {
    cmd_tx: Sender<CoreCommand>,
    event_rx: Receiver<CoreEvent>,
    paths: LumenPaths,
    threads: Vec<JoinHandle<()>>,
}

impl CoreEngine {
    /// Start the background coordinator and throttled decode worker pool.
    /// `wake_cb` is invoked whenever a new `CoreEvent` is pushed so Rune wakes event-driven
    /// with zero idle polling.
    pub fn start(paths: LumenPaths, wake_cb: Arc<dyn Fn() + Send + Sync>) -> Self {
        let _ = paths.ensure_dirs();
        let settings = load_settings(&paths.settings_path());
        let worker_count = settings.worker_threads.clamp(1, 4);

        let (cmd_tx, cmd_rx) = flume::bounded::<CoreCommand>(256);
        let (event_tx, event_rx) = flume::bounded::<CoreEvent>(512);

        let disk_cache = Arc::new(DiskThumbCache::new(
            paths.thumbs_dir(),
            settings.disk_thumb_cap_mb,
        ));
        let ram_cache = Arc::new(Mutex::new(RamFrameCache::new(settings.ram_cache_budget_mb)));
        let generation = Arc::new(AtomicU64::new(0));
        let queue = Arc::new(Mutex::new(SharedQueue {
            high_thumbs: VecDeque::new(),
            full_frames: VecDeque::new(),
            in_flight_thumbs: HashSet::new(),
            in_flight_full: HashSet::new(),
            shutdown: false,
        }));
        let condvar = Arc::new(std::sync::Condvar::new());

        let emit = {
            let event_tx = event_tx.clone();
            let wake_cb = Arc::clone(&wake_cb);
            Arc::new(move |ev: CoreEvent| {
                if event_tx.send(ev).is_ok() {
                    wake_cb();
                }
            })
        };

        let mut threads = Vec::new();

        // Spawn dedicated video playback/scrubbing thread (idle/parked when paused or closed).
        enum VideoMsg {
            Open {
                key: MediaKey,
                path: PathBuf,
                autoplay: bool,
            },
            SetPlaying(bool),
            Seek {
                target_ms: u64,
                throttle: bool,
            },
            SetMuted(bool),
            Close,
            Shutdown,
        }
        let (vid_tx, vid_rx) = flume::bounded::<VideoMsg>(64);
        let vid_emit = Arc::clone(&emit);
        let initial_muted = settings.muted;
        let vid_thread = thread::Builder::new()
            .name("lumen-video".to_string())
            .spawn(move || {
                lower_thread_priority();
                let audio = AudioSink::try_new(initial_muted);
                let mut active: Option<(MediaKey, VideoDecoder, bool)> = None;
                let mut last_pts_ms: u64 = 0;

                loop {
                    let playing = active.as_ref().map(|(_, _, p)| *p).unwrap_or(false);
                    let msg_opt = if playing {
                        vid_rx.recv_timeout(std::time::Duration::from_millis(16)).ok()
                    } else {
                        match vid_rx.recv() {
                            Ok(m) => Some(m),
                            Err(_) => break,
                        }
                    };

                    // Drain coalesced messages, keeping the latest Seek if scrubbed rapidly.
                    let mut msgs = Vec::new();
                    if let Some(m) = msg_opt {
                        msgs.push(m);
                    }
                    while let Ok(m) = vid_rx.try_recv() {
                        msgs.push(m);
                    }

                    let mut latest_seek: Option<(u64, bool)> = None;
                    let mut should_exit = false;
                    for m in msgs {
                        match m {
                            VideoMsg::Open {
                                key,
                                path,
                                autoplay,
                            } => {
                                audio.clear();
                                match VideoDecoder::open(&path) {
                                    Ok(mut dec) => {
                                        let duration_ms = dec.duration_ms();
                                        if let Ok(Some(frame)) = dec.next_frame() {
                                            last_pts_ms = frame.pts_ms;
                                            vid_emit(CoreEvent::VideoFrame {
                                                key: key.clone(),
                                                image: Arc::new(frame.image),
                                                pts_ms: frame.pts_ms,
                                                duration_ms,
                                                playing: autoplay,
                                            });
                                        }
                                        audio.set_playing(autoplay);
                                        active = Some((key, dec, autoplay));
                                    }
                                    Err(e) => {
                                        active = None;
                                        audio.set_playing(false);
                                        vid_emit(CoreEvent::Error(format!(
                                            "Failed to open video {}: {e}",
                                            path.display()
                                        )));
                                    }
                                }
                            }
                            VideoMsg::SetPlaying(p) => {
                                if let Some((_, _, ref mut is_playing)) = active {
                                    *is_playing = p;
                                    audio.set_playing(p);
                                }
                            }
                            VideoMsg::Seek { target_ms, throttle } => {
                                latest_seek = Some((target_ms, throttle));
                            }
                            VideoMsg::SetMuted(m) => {
                                audio.set_muted(m);
                            }
                            VideoMsg::Close => {
                                active = None;
                                audio.set_playing(false);
                                audio.clear();
                            }
                            VideoMsg::Shutdown => {
                                should_exit = true;
                                break;
                            }
                        }
                    }
                    if should_exit {
                        audio.set_playing(false);
                        audio.clear();
                        break;
                    }

                    if let Some((target_ms, throttle)) = latest_seek {
                        if let Some((ref key, ref mut dec, is_playing)) = active {
                            if let Ok(Some(frame)) = dec.seek_keyframe(target_ms, throttle) {
                                last_pts_ms = frame.pts_ms;
                                vid_emit(CoreEvent::VideoFrame {
                                    key: key.clone(),
                                    image: Arc::new(frame.image),
                                    pts_ms: frame.pts_ms,
                                    duration_ms: frame.duration_ms,
                                    playing: is_playing,
                                });
                            }
                        }
                    } else if let Some((ref key, ref mut dec, ref mut is_playing)) = active {
                        if *is_playing {
                            match dec.next_frame() {
                                Ok(Some(frame)) => {
                                    let delay_ms = frame.pts_ms.saturating_sub(last_pts_ms).min(100);
                                    last_pts_ms = frame.pts_ms;
                                    vid_emit(CoreEvent::VideoFrame {
                                        key: key.clone(),
                                        image: Arc::new(frame.image),
                                        pts_ms: frame.pts_ms,
                                        duration_ms: frame.duration_ms,
                                        playing: true,
                                    });
                                    if delay_ms > 4 {
                                        thread::sleep(std::time::Duration::from_millis(delay_ms));
                                    }
                                }
                                Ok(None) | Err(_) => {
                                    // End of stream: pause cleanly.
                                    *is_playing = false;
                                    audio.set_playing(false);
                                    if let Some(frame) = dec.seek_keyframe(0, false).ok().flatten() {
                                        last_pts_ms = 0;
                                        vid_emit(CoreEvent::VideoFrame {
                                            key: key.clone(),
                                            image: Arc::new(frame.image),
                                            pts_ms: 0,
                                            duration_ms: frame.duration_ms,
                                            playing: false,
                                        });
                                    }
                                }
                            }
                        }
                    }
                }
            })
            .expect("spawn video thread");
        threads.push(vid_thread);

        // Spawn low-priority decode workers (thumbnails + full-res prefetch).
        for idx in 0..worker_count {
            let q = Arc::clone(&queue);
            let cv = Arc::clone(&condvar);
            let gen_atom = Arc::clone(&generation);
            let dc = Arc::clone(&disk_cache);
            let rc = Arc::clone(&ram_cache);
            let emit = Arc::clone(&emit);

            let h = thread::Builder::new()
                .name(format!("lumen-decode-{idx}"))
                .spawn(move || {
                    lower_thread_priority();
                    loop {
                        let job = {
                            let mut guard = q.lock().unwrap_or_else(|p| p.into_inner());
                            loop {
                                if guard.shutdown {
                                    return;
                                }
                                // Full-resolution viewer frame requests always preempt thumbnails.
                                if let Some(j) = guard.full_frames.pop_front() {
                                    break j;
                                }
                                if let Some(j) = guard.high_thumbs.pop_front() {
                                    break j;
                                }
                                guard = cv.wait(guard).unwrap_or_else(|p| p.into_inner());
                            }
                        };

                        if job.is_full {
                            // Cancel stale prefetch jobs immediately if navigation moved on.
                            let current_gen = gen_atom.load(Ordering::Acquire);
                            if job.generation != current_gen {
                                let mut guard = q.lock().unwrap_or_else(|p| p.into_inner());
                                guard.in_flight_full.remove(&job.key);
                                continue;
                            }

                            let cached = {
                                let mut cache = rc.lock().unwrap_or_else(|p| p.into_inner());
                                cache.get(&job.key)
                            };
                            if let Some(img) = cached {
                                emit(CoreEvent::FullFrameReady {
                                    key: job.key.clone(),
                                    image: img,
                                });
                                let mut guard = q.lock().unwrap_or_else(|p| p.into_inner());
                                guard.in_flight_full.remove(&job.key);
                                continue;
                            }

                            let decoded_res = match job.media_type {
                                MediaType::Image => {
                                    decode_image_full(&job.path).map_err(|e| e.to_string())
                                }
                                MediaType::Video => {
                                    extract_first_keyframe(&job.path).map_err(|e| e.to_string())
                                }
                            };

                            if let Ok(img) = decoded_res {
                                let arc_img = Arc::new(img);
                                let evicted = {
                                    let mut cache = rc.lock().unwrap_or_else(|p| p.into_inner());
                                    cache.insert(job.key.clone(), Arc::clone(&arc_img))
                                };
                                for ev_key in evicted {
                                    emit(CoreEvent::FrameEvicted(ev_key));
                                }
                                emit(CoreEvent::FullFrameReady {
                                    key: job.key.clone(),
                                    image: arc_img,
                                });
                            } else if let Err(err) = decoded_res {
                                emit(CoreEvent::Error(format!(
                                    "Failed to decode {}: {err}",
                                    job.path.display()
                                )));
                            }

                            let mut guard = q.lock().unwrap_or_else(|p| p.into_inner());
                            guard.in_flight_full.remove(&job.key);
                        } else {
                            let res = get_or_generate_thumbnail(
                                &dc,
                                &job.key,
                                &job.path,
                                job.media_type,
                            );
                            if let Ok(img) = res {
                                emit(CoreEvent::ThumbnailReady {
                                    key: job.key.clone(),
                                    image: Arc::new(img),
                                });
                            }
                            let mut guard = q.lock().unwrap_or_else(|p| p.into_inner());
                            guard.in_flight_thumbs.remove(&job.key);
                        }
                    }
                })
                .expect("spawn decode worker");
            threads.push(h);
        }

        // Spawn coordinator thread owning SQLite, undo stack, scans, and exports.
        let coord_paths = paths.clone();
        let coord_dc = Arc::clone(&disk_cache);
        let coord_rc = Arc::clone(&ram_cache);
        let coord_q = Arc::clone(&queue);
        let coord_cv = Arc::clone(&condvar);
        let coord_gen = Arc::clone(&generation);
        let coord_emit = Arc::clone(&emit);

        let coord = thread::Builder::new()
            .name("lumen-core".to_string())
            .spawn(move || {
                lower_thread_priority();
                let store = match LibraryStore::open(coord_paths.db_path()) {
                    Ok(s) => s,
                    Err(e) => {
                        coord_emit(CoreEvent::Error(format!("SQLite open failed: {e}")));
                        return;
                    }
                };
                // Lazy background disk LRU prune on startup.
                let _ = coord_dc.prune_lru();
                let mut undo = UndoStack::default();
                let mut current_items: Vec<MediaItem> = Vec::new();
                let mut current_folder: Option<PathBuf> = None;

                while let Ok(cmd) = cmd_rx.recv() {
                    match cmd {
                        CoreCommand::OpenFolder {
                            path,
                            include_subfolders,
                        } => {
                            let start = std::time::Instant::now();
                            current_folder = Some(path.clone());
                            let _ = store.upsert_folder(&path, include_subfolders);
                            let mut ws = load_window_state(&coord_paths.window_state_path());
                            ws.last_folder = Some(path.clone());
                            let _ = save_window_state(&coord_paths.window_state_path(), &ws);

                            coord_emit(CoreEvent::FolderScanStarted { path: path.clone() });

                            let files = scan_folder(&path, include_subfolders);
                            let mut items = Vec::with_capacity(files.len());
                            let mut batch = Vec::with_capacity(32);

                            for f in &files {
                                let Ok((key, _sz)) = compute_media_key(&f.path) else {
                                    continue;
                                };
                                let item = if let Ok(Some(mut existing)) = store.get_item(&key) {
                                    if existing.last_known_path != f.path {
                                        let _ = store.update_path(&key, &f.path);
                                        existing.last_known_path = f.path.clone();
                                    }
                                    existing
                                } else {
                                    let raw = build_media_item(f, key);
                                    store.upsert_ingested_item(&raw).unwrap_or(raw)
                                };
                                batch.push(item.clone());
                                items.push(item);

                                if batch.len() >= 32 {
                                    coord_emit(CoreEvent::FolderItemsBatch {
                                        path: path.clone(),
                                        items: std::mem::take(&mut batch),
                                    });
                                }
                            }
                            if !batch.is_empty() {
                                coord_emit(CoreEvent::FolderItemsBatch {
                                    path: path.clone(),
                                    items: batch,
                                });
                            }

                            items.sort_by(|a, b| {
                                match (a.captured_utc_ms, b.captured_utc_ms) {
                                    (Some(ta), Some(tb)) => ta.cmp(&tb),
                                    (Some(_), None) => std::cmp::Ordering::Less,
                                    (None, Some(_)) => std::cmp::Ordering::Greater,
                                    (None, None) => std::cmp::Ordering::Equal,
                                }
                                .then_with(|| a.file_name().cmp(b.file_name()))
                            });
                            let total = items.len();
                            current_items = items;
                            coord_emit(CoreEvent::FolderScanComplete {
                                path,
                                total_items: total,
                                duration_ms: start.elapsed().as_millis() as u64,
                            });
                        }
                        CoreCommand::RequestThumbnails { items } => {
                            let mut q = coord_q.lock().unwrap_or_else(|p| p.into_inner());
                            q.high_thumbs.clear();
                            for (key, path, media_type) in items {
                                if q.in_flight_thumbs.contains(&key) {
                                    continue;
                                }
                                q.in_flight_thumbs.insert(key.clone());
                                q.high_thumbs.push_back(DecodeJob {
                                    generation: 0,
                                    is_full: false,
                                    key,
                                    path,
                                    media_type,
                                });
                            }
                            coord_cv.notify_all();
                        }
                        CoreCommand::RequestFullFrame {
                            key,
                            path,
                            media_type,
                            prefetch,
                            direction,
                        } => {
                            let job_gen = coord_gen.fetch_add(1, Ordering::AcqRel) + 1;
                            {
                                let mut rc = coord_rc.lock().unwrap_or_else(|p| p.into_inner());
                                rc.set_direction(direction);
                                rc.bump_generation();
                            }
                            let mut q = coord_q.lock().unwrap_or_else(|p| p.into_inner());
                            // Drop stale queued full-frame jobs outside the new window.
                            q.full_frames.clear();
                            let mut seen = HashSet::new();
                            if seen.insert(key.clone()) && !q.in_flight_full.contains(&key) {
                                q.in_flight_full.insert(key.clone());
                                q.full_frames.push_back(DecodeJob {
                                    generation: job_gen,
                                    is_full: true,
                                    key,
                                    path,
                                    media_type,
                                });
                            }
                            for (pk, pp, pt) in prefetch {
                                if seen.insert(pk.clone()) && !q.in_flight_full.contains(&pk) {
                                    q.in_flight_full.insert(pk.clone());
                                    q.full_frames.push_back(DecodeJob {
                                        generation: job_gen,
                                        is_full: true,
                                        key: pk,
                                        path: pp,
                                        media_type: pt,
                                    });
                                }
                            }
                            coord_cv.notify_all();
                        }
                        CoreCommand::VideoOpen {
                            key,
                            path,
                            autoplay,
                        } => {
                            let _ = vid_tx.try_send(VideoMsg::Open {
                                key,
                                path,
                                autoplay,
                            });
                        }
                        CoreCommand::VideoSetPlaying(playing) => {
                            let _ = vid_tx.try_send(VideoMsg::SetPlaying(playing));
                        }
                        CoreCommand::VideoSeek {
                            target_ms,
                            throttle,
                        } => {
                            let _ = vid_tx.try_send(VideoMsg::Seek {
                                target_ms,
                                throttle,
                            });
                        }
                        CoreCommand::VideoSetMuted(muted) => {
                            let _ = vid_tx.try_send(VideoMsg::SetMuted(muted));
                        }
                        CoreCommand::VideoClose => {
                            let _ = vid_tx.try_send(VideoMsg::Close);
                        }
                        CoreCommand::SetCulling {
                            key,
                            field,
                            new_value,
                        } => {
                            if let Ok(Some(old_value)) =
                                store.set_culling_field(&key, field, new_value)
                            {
                                undo.push(CullingMutation {
                                    media_key: key.clone(),
                                    field,
                                    old_value,
                                    new_value,
                                });
                                if let Ok(Some(updated)) = store.get_item(&key) {
                                    if let Some(slot) =
                                        current_items.iter_mut().find(|i| i.media_key == key)
                                    {
                                        *slot = updated.clone();
                                    }
                                    coord_emit(CoreEvent::ItemUpdated(updated));
                                }
                                coord_emit(CoreEvent::UndoRedoState {
                                    can_undo: undo.can_undo(),
                                    can_redo: undo.can_redo(),
                                });
                            }
                        }
                        CoreCommand::Undo => {
                            if let Some(m) = undo.pop_undo() {
                                let _ = store.set_culling_field(&m.media_key, m.field, m.old_value);
                                if let Ok(Some(updated)) = store.get_item(&m.media_key) {
                                    if let Some(slot) = current_items
                                        .iter_mut()
                                        .find(|i| i.media_key == m.media_key)
                                    {
                                        *slot = updated.clone();
                                    }
                                    coord_emit(CoreEvent::ItemUpdated(updated));
                                }
                                coord_emit(CoreEvent::UndoRedoState {
                                    can_undo: undo.can_undo(),
                                    can_redo: undo.can_redo(),
                                });
                            }
                        }
                        CoreCommand::Redo => {
                            if let Some(m) = undo.pop_redo() {
                                let _ = store.set_culling_field(&m.media_key, m.field, m.new_value);
                                if let Ok(Some(updated)) = store.get_item(&m.media_key) {
                                    if let Some(slot) = current_items
                                        .iter_mut()
                                        .find(|i| i.media_key == m.media_key)
                                    {
                                        *slot = updated.clone();
                                    }
                                    coord_emit(CoreEvent::ItemUpdated(updated));
                                }
                                coord_emit(CoreEvent::UndoRedoState {
                                    can_undo: undo.can_undo(),
                                    can_redo: undo.can_redo(),
                                });
                            }
                        }
                        CoreCommand::UpdateSettings(new_settings) => {
                            let _ = save_settings(&coord_paths.settings_path(), &new_settings);
                            coord_dc.set_cap_mb(new_settings.disk_thumb_cap_mb);
                            let evicted = {
                                let mut rc = coord_rc.lock().unwrap_or_else(|p| p.into_inner());
                                rc.set_budget_mb(new_settings.ram_cache_budget_mb)
                            };
                            for ev in evicted {
                                coord_emit(CoreEvent::FrameEvicted(ev));
                            }
                            let _ = vid_tx.try_send(VideoMsg::SetMuted(new_settings.muted));
                            if let Some(lh) = global_log_handle() {
                                let _ = lh.set_level(&new_settings.log_level);
                            }
                            let _ = coord_dc.prune_lru();
                            let ram_bytes =
                                coord_rc.lock().unwrap_or_else(|p| p.into_inner()).used_bytes();
                            coord_emit(CoreEvent::CacheStats {
                                disk_bytes: coord_dc.total_bytes(),
                                ram_bytes,
                            });
                        }
                        CoreCommand::SaveWindowState(ws) => {
                            let _ = save_window_state(&coord_paths.window_state_path(), &ws);
                        }
                        CoreCommand::ClearThumbnailCache => {
                            let before = coord_dc.total_bytes();
                            match coord_dc.clear_all() {
                                Ok(()) => {
                                    coord_emit(CoreEvent::CacheCleared { freed_bytes: before });
                                    coord_emit(CoreEvent::Toast("Thumbnail cache cleared".into()));
                                }
                                Err(e) => coord_emit(CoreEvent::Error(format!(
                                    "Failed to clear cache: {e}"
                                ))),
                            }
                        }
                        CoreCommand::RunExport(mut req) => {
                            if req.base_folder.is_none() {
                                req.base_folder = current_folder.clone();
                            }
                            let res = run_export(&current_items, &req).map_err(|e| e.to_string());
                            coord_emit(CoreEvent::ExportComplete(res));
                        }
                        CoreCommand::Shutdown => {
                            let _ = vid_tx.try_send(VideoMsg::Shutdown);
                            let _ = coord_dc.prune_lru();
                            let mut q = coord_q.lock().unwrap_or_else(|p| p.into_inner());
                            q.shutdown = true;
                            coord_cv.notify_all();
                            break;
                        }
                    }
                }
            })
            .expect("spawn core coordinator");
        threads.push(coord);

        Self {
            cmd_tx,
            event_rx,
            paths,
            threads,
        }
    }

    pub fn send(&self, cmd: CoreCommand) {
        let _ = self.cmd_tx.try_send(cmd);
    }

    pub fn drain_events(&self) -> Vec<CoreEvent> {
        let mut out = Vec::new();
        while let Ok(ev) = self.event_rx.try_recv() {
            out.push(ev);
        }
        out
    }

    pub fn paths(&self) -> &LumenPaths {
        &self.paths
    }
}

impl Drop for CoreEngine {
    fn drop(&mut self) {
        let _ = self.cmd_tx.try_send(CoreCommand::Shutdown);
        for h in self.threads.drain(..) {
            let _ = h.join();
        }
    }
}
