//! Asynchronous `CoreEngine` decoupling all filesystem I/O, hashing, decoding, SQLite writes,
//! and exports from the Rune UI thread over bounded `flume` channels.
//!
//! v0.2.0 responsiveness guarantees:
//! - Instant DB-first folder open (`FolderItemsCached` < 50 ms before filesystem walk starts).
//! - Zero-walk subfolder toggle (`SetIncludeSubfolders` updates SQLite only).
//! - Incremental parallel background scan skips hashing/EXIF when `(path, file_size)` matches DB.
//! - Dedicated priority lanes: `active_frame` > `prefetch_frames` > `high_thumbs`.
//! - Display-res (`2560 px`) frames for fast navigation + lazy `RequestFullRes1to1` for zoom/loupe.
//! - Deadline-paced video playback loop.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use flume::{Receiver, Sender};

use crate::cache::disk::DiskThumbCache;
use crate::cache::ram::{NavDirection, RamFrameCache};
use crate::decode::thumb::get_or_generate_thumbnail;
use crate::decode::{DISPLAY_MAX_EDGE, decode_image_scaled};
use crate::ingest::{DiscoveredFile, compute_media_key, scan_folder};
use crate::logging::global_log_handle;
use crate::metadata::build_media_item;
use crate::metadata::geocode::{GEOCODER_VERSION, ReverseGeocoder, needs_location_upgrade};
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
use crate::video::{VIDEO_PLAYBACK_MAX_EDGE, VideoDecoder, extract_first_keyframe_scaled};
use crate::worker::{lower_thread_priority, trim_heap_memory};

#[derive(Debug, Clone)]
pub enum CoreCommand {
    OpenFolder {
        path: PathBuf,
        include_subfolders: bool,
    },
    /// Persist `include_subfolders` without triggering a filesystem rescan.
    SetIncludeSubfolders {
        path: PathBuf,
        include_subfolders: bool,
    },
    RequestThumbnails {
        /// Prioritized list (visible rows first, then ahead, then behind).
        items: Vec<(MediaKey, PathBuf, MediaType)>,
    },
    RequestFullFrame {
        key: MediaKey,
        path: PathBuf,
        media_type: MediaType,
        rotation_deg: u16,
        exif_orientation: Option<u16>,
        /// Prefetch items ordered by priority (ahead, then behind).
        prefetch: Vec<(MediaKey, PathBuf, MediaType, u16, Option<u16>)>,
        direction: NavDirection,
    },
    /// Decode all 2–4 Compare Mode images in parallel as active full-res frames.
    RequestCompareFrames {
        items: Vec<(MediaKey, PathBuf, MediaType, u16, Option<u16>)>,
    },
    /// Lazy native 1:1 resolution decode requested only when zooming > 1.15x or Hold-`z` Loupe.
    RequestFullRes1to1 {
        key: MediaKey,
        path: PathBuf,
        media_type: MediaType,
        rotation_deg: u16,
        exif_orientation: Option<u16>,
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
    RemoveMissingItem {
        key: MediaKey,
    },
    TrimMemory,
    RunExport(ExportRequest),
    Shutdown,
}

#[derive(Debug, Clone)]
pub enum CoreEvent {
    FolderScanStarted {
        path: PathBuf,
    },
    /// Instant cached rows emitted from SQLite before background reconciliation completes.
    FolderItemsCached {
        path: PathBuf,
        items: Vec<MediaItem>,
    },
    FolderItemsBatch {
        path: PathBuf,
        items: Vec<MediaItem>,
    },
    FolderItemsRemoved {
        path: PathBuf,
        keys: Vec<MediaKey>,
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
        rotation_deg: u16,
        is_native_1to1: bool,
        image: Arc<DecodedImage>,
    },
    VideoFrame {
        key: MediaKey,
        image: Arc<DecodedImage>,
        pts_ms: u64,
        duration_ms: u64,
        playing: bool,
    },
    ItemMissing {
        key: MediaKey,
        path: PathBuf,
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

enum JobKind {
    Thumb,
    ActiveFrame {
        rotation_deg: u16,
        exif_orientation: Option<u16>,
        native_1to1: bool,
    },
    PrefetchFrame {
        rotation_deg: u16,
        exif_orientation: Option<u16>,
    },
}

struct DecodeJob {
    generation: u64,
    kind: JobKind,
    key: MediaKey,
    path: PathBuf,
    media_type: MediaType,
}

struct SharedQueue {
    active_frame: VecDeque<DecodeJob>,
    prefetch_frames: VecDeque<DecodeJob>,
    cached_thumbs: VecDeque<DecodeJob>,
    uncached_thumbs: VecDeque<DecodeJob>,
    in_flight_thumbs: HashSet<MediaKey>,
    in_flight_full: HashSet<(MediaKey, u16, bool)>,
    wanted_active: Option<(MediaKey, u16, bool)>,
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
    pub fn start(paths: LumenPaths, wake_cb: Arc<dyn Fn() + Send + Sync>) -> Self {
        let _ = paths.ensure_dirs();
        let settings = load_settings(&paths.settings_path());
        let worker_count = settings.worker_threads.clamp(1, 8);

        let (cmd_tx, cmd_rx) = flume::bounded::<CoreCommand>(256);
        let (event_tx, event_rx) = flume::bounded::<CoreEvent>(1024);

        let disk_cache = Arc::new(DiskThumbCache::new(
            paths.thumbs_dir(),
            settings.disk_thumb_cap_mb,
        ));
        let ram_cache = Arc::new(Mutex::new(RamFrameCache::new(settings.ram_cache_budget_mb)));
        let generation = Arc::new(AtomicU64::new(0));
        let scan_gen = Arc::new(AtomicU64::new(0));
        let queue = Arc::new(Mutex::new(SharedQueue {
            active_frame: VecDeque::new(),
            prefetch_frames: VecDeque::new(),
            cached_thumbs: VecDeque::new(),
            uncached_thumbs: VecDeque::new(),
            in_flight_thumbs: HashSet::new(),
            in_flight_full: HashSet::new(),
            wanted_active: None,
            shutdown: false,
        }));
        let condvar = Arc::new(std::sync::Condvar::new());

        let emit: Arc<dyn Fn(CoreEvent) + Send + Sync> = {
            let event_tx = event_tx.clone();
            let wake_cb = Arc::clone(&wake_cb);
            Arc::new(move |ev: CoreEvent| {
                if event_tx.send(ev).is_ok() {
                    wake_cb();
                }
            })
        };

        let mut threads = Vec::new();

        // Spawn dedicated video playback/scrubbing thread (deadline-paced, parked when paused).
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
                let mut audio: Option<AudioSink> = None;
                let mut audio_muted = initial_muted;
                let mut active: Option<(MediaKey, VideoDecoder, bool)> = None;
                let mut last_pts_ms: u64 = 0;
                let mut play_wall_origin: Option<Instant> = None;
                let mut play_pts_origin_ms: u64 = 0;
                let mut frames_shown: u64 = 0;
                let mut frames_dropped: u64 = 0;
                let mut total_frame_ms: u64 = 0;
                let mut out_dims: (u32, u32) = (0, 0);
                let mut used_vaapi = false;

                let log_playback_summary =
                    |reason: &str, shown: u64, dropped: u64, total_ms: u64, dims: (u32, u32), vaapi: bool| {
                        if shown > 0 {
                            tracing::info!(
                                reason,
                                frames_shown = shown,
                                frames_dropped = dropped,
                                avg_frame_ms = (total_ms / shown),
                                out_w = dims.0,
                                out_h = dims.1,
                                used_vaapi = vaapi,
                                "video playback summary"
                            );
                        }
                    };

                loop {
                    let playing = active.as_ref().map(|(_, _, p)| *p).unwrap_or(false);
                    let msg_opt = if playing {
                        let timeout = play_wall_origin
                            .map(|orig| {
                                let target_pts =
                                    play_pts_origin_ms.saturating_add(orig.elapsed().as_millis() as u64);
                                let wait_ms = last_pts_ms.saturating_sub(target_pts).min(33);
                                Duration::from_millis(wait_ms.max(1))
                            })
                            .unwrap_or_else(|| Duration::from_millis(4));
                        vid_rx.recv_timeout(timeout).ok()
                    } else {
                        match vid_rx.recv() {
                            Ok(m) => Some(m),
                            Err(_) => break,
                        }
                    };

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
                                log_playback_summary(
                                    "switch",
                                    frames_shown,
                                    frames_dropped,
                                    total_frame_ms,
                                    out_dims,
                                    used_vaapi,
                                );
                                frames_shown = 0;
                                frames_dropped = 0;
                                total_frame_ms = 0;
                                out_dims = (0, 0);
                                used_vaapi = false;
                                let sink = audio.get_or_insert_with(|| AudioSink::try_new(audio_muted));
                                sink.clear();
                                play_wall_origin = None;
                                match VideoDecoder::open_for_playback(
                                    &path,
                                    sink.sample_rate(),
                                    sink.channels(),
                                ) {
                                    Ok(mut dec) => {
                                        let duration_ms = dec.duration_ms();
                                        used_vaapi = dec.used_vaapi();
                                        if let Ok(Some((frame, _))) =
                                            dec.next_frame_paced(None, 0, None)
                                        {
                                            last_pts_ms = frame.pts_ms;
                                            out_dims = (frame.image.width, frame.image.height);
                                            vid_emit(CoreEvent::VideoFrame {
                                                key: key.clone(),
                                                image: Arc::new(frame.image),
                                                pts_ms: frame.pts_ms,
                                                duration_ms,
                                                playing: autoplay,
                                            });
                                        } else {
                                            last_pts_ms = 0;
                                        }
                                        sink.set_playing(autoplay);
                                        if autoplay {
                                            play_wall_origin = Some(Instant::now());
                                            play_pts_origin_ms = last_pts_ms;
                                        }
                                        active = Some((key, dec, autoplay));
                                    }
                                    Err(e) => {
                                        active = None;
                                        sink.set_playing(false);
                                        vid_emit(CoreEvent::Error(format!(
                                            "Failed to open video {}: {e}",
                                            path.display()
                                        )));
                                    }
                                }
                            }
                            VideoMsg::SetPlaying(p) => {
                                if let Some((_, _, ref mut is_playing)) = active {
                                    if !p && *is_playing {
                                        log_playback_summary(
                                            "pause",
                                            frames_shown,
                                            frames_dropped,
                                            total_frame_ms,
                                            out_dims,
                                            used_vaapi,
                                        );
                                        frames_shown = 0;
                                        frames_dropped = 0;
                                        total_frame_ms = 0;
                                    }
                                    *is_playing = p;
                                    if let Some(ref sink) = audio {
                                        sink.set_playing(p);
                                    }
                                    if p {
                                        play_wall_origin = Some(Instant::now());
                                        play_pts_origin_ms = last_pts_ms;
                                    } else {
                                        play_wall_origin = None;
                                    }
                                }
                            }
                            VideoMsg::Seek { target_ms, throttle } => {
                                latest_seek = Some((target_ms, throttle));
                            }
                            VideoMsg::SetMuted(m) => {
                                audio_muted = m;
                                if let Some(ref sink) = audio {
                                    sink.set_muted(m);
                                }
                            }
                            VideoMsg::Close => {
                                log_playback_summary(
                                    "close",
                                    frames_shown,
                                    frames_dropped,
                                    total_frame_ms,
                                    out_dims,
                                    used_vaapi,
                                );
                                frames_shown = 0;
                                frames_dropped = 0;
                                total_frame_ms = 0;
                                out_dims = (0, 0);
                                used_vaapi = false;
                                active = None;
                                play_wall_origin = None;
                                if let Some(sink) = audio.take() {
                                    sink.set_playing(false);
                                    sink.clear();
                                }
                                trim_heap_memory();
                            }
                            VideoMsg::Shutdown => {
                                should_exit = true;
                                break;
                            }
                        }
                    }
                    if should_exit {
                        if let Some(sink) = audio.take() {
                            sink.set_playing(false);
                            sink.clear();
                        }
                        break;
                    }

                    if let Some((target_ms, throttle)) = latest_seek {
                        if let Some((ref key, ref mut dec, is_playing)) = active {
                            if let Some(ref sink) = audio {
                                sink.clear();
                            }
                            if let Ok(Some(frame)) = dec.seek_keyframe(target_ms, throttle) {
                                last_pts_ms = frame.pts_ms;
                                out_dims = (frame.image.width, frame.image.height);
                                play_wall_origin = is_playing.then(Instant::now);
                                play_pts_origin_ms = frame.pts_ms;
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
                            let origin = *play_wall_origin.get_or_insert_with(|| {
                                play_pts_origin_ms = last_pts_ms;
                                Instant::now()
                            });
                            let target_pts_ms = play_pts_origin_ms
                                .saturating_add(origin.elapsed().as_millis() as u64);
                            if last_pts_ms > target_pts_ms.saturating_add(4) {
                                continue;
                            }
                            let drop_before = if target_pts_ms > 40 {
                                Some(target_pts_ms - 40)
                            } else {
                                None
                            };
                            let step_start = Instant::now();
                            match dec.next_frame_paced(drop_before, 6, audio.as_ref()) {
                                Ok(Some((frame, dropped))) => {
                                    total_frame_ms =
                                        total_frame_ms.saturating_add(step_start.elapsed().as_millis() as u64);
                                    frames_shown = frames_shown.saturating_add(1);
                                    frames_dropped = frames_dropped.saturating_add(dropped as u64);
                                    last_pts_ms = frame.pts_ms;
                                    out_dims = (frame.image.width, frame.image.height);
                                    vid_emit(CoreEvent::VideoFrame {
                                        key: key.clone(),
                                        image: Arc::new(frame.image),
                                        pts_ms: frame.pts_ms,
                                        duration_ms: frame.duration_ms,
                                        playing: true,
                                    });
                                }
                                Ok(None) | Err(_) => {
                                    log_playback_summary(
                                        "eof",
                                        frames_shown,
                                        frames_dropped,
                                        total_frame_ms,
                                        out_dims,
                                        used_vaapi,
                                    );
                                    frames_shown = 0;
                                    frames_dropped = 0;
                                    total_frame_ms = 0;
                                    *is_playing = false;
                                    play_wall_origin = None;
                                    if let Some(ref sink) = audio {
                                        sink.set_playing(false);
                                        sink.clear();
                                    }
                                    if let Some(frame) =
                                        dec.seek_keyframe(0, false).ok().flatten()
                                    {
                                        last_pts_ms = 0;
                                        play_pts_origin_ms = 0;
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

        // Spawn decode worker pool with strict priority:
        //   1. active_frame (foreground viewer image / 1:1 loupe)
        //   2. prefetch_frames (adjacent display-res frames)
        //   3. cached_thumbs (disk-cached WebP hits, < 1 ms)
        //   4. uncached_thumbs (cold thumbnail decodes)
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
                                if let Some(j) = guard.active_frame.pop_front() {
                                    break j;
                                }
                                if let Some(j) = guard.prefetch_frames.pop_front() {
                                    break j;
                                }
                                if let Some(j) = guard.cached_thumbs.pop_front() {
                                    break j;
                                }
                                if let Some(j) = guard.uncached_thumbs.pop_front() {
                                    break j;
                                }
                                guard = cv.wait(guard).unwrap_or_else(|p| p.into_inner());
                            }
                        };

                        match job.kind {
                            JobKind::ActiveFrame {
                                rotation_deg,
                                exif_orientation,
                                native_1to1,
                            } => {
                                handle_full_job(
                                    &q,
                                    &gen_atom,
                                    &rc,
                                    &emit,
                                    job.generation,
                                    job.key,
                                    job.path,
                                    job.media_type,
                                    rotation_deg,
                                    exif_orientation,
                                    native_1to1,
                                    false,
                                );
                            }
                            JobKind::PrefetchFrame {
                                rotation_deg,
                                exif_orientation,
                            } => {
                                handle_full_job(
                                    &q,
                                    &gen_atom,
                                    &rc,
                                    &emit,
                                    job.generation,
                                    job.key,
                                    job.path,
                                    job.media_type,
                                    rotation_deg,
                                    exif_orientation,
                                    false,
                                    true,
                                );
                            }
                            JobKind::Thumb => {
                                let res = get_or_generate_thumbnail(
                                    &dc,
                                    &job.key,
                                    &job.path,
                                    job.media_type,
                                );
                                match res {
                                    Ok(img) => {
                                        emit(CoreEvent::ThumbnailReady {
                                            key: job.key.clone(),
                                            image: Arc::new(img),
                                        });
                                    }
                                    Err(_) if !job.path.exists() => {
                                        let _ = dc.remove(&job.key);
                                        emit(CoreEvent::ItemMissing {
                                            key: job.key.clone(),
                                            path: job.path.clone(),
                                        });
                                    }
                                    Err(_) => {}
                                }
                                let mut guard = q.lock().unwrap_or_else(|p| p.into_inner());
                                guard.in_flight_thumbs.remove(&job.key);
                            }
                        }
                    }
                })
                .expect("spawn decode worker");
            threads.push(h);
        }

        // Spawn coordinator thread owning SQLite, undo stack, exports, and spawning async scans.
        let coord_paths = paths.clone();
        let coord_dc = Arc::clone(&disk_cache);
        let coord_rc = Arc::clone(&ram_cache);
        let coord_q = Arc::clone(&queue);
        let coord_cv = Arc::clone(&condvar);
        let coord_gen = Arc::clone(&generation);
        let coord_scan_gen = Arc::clone(&scan_gen);
        let coord_emit = Arc::clone(&emit);

        let coord = thread::Builder::new()
            .name("lumen-core".to_string())
            .spawn(move || {
                lower_thread_priority();
                let mut store = match LibraryStore::open(coord_paths.db_path()) {
                    Ok(s) => s,
                    Err(e) => {
                        coord_emit(CoreEvent::Error(format!("SQLite open failed: {e}")));
                        return;
                    }
                };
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
                            let start = Instant::now();
                            let this_scan = coord_scan_gen.fetch_add(1, Ordering::AcqRel) + 1;
                            current_folder = Some(path.clone());
                            let _ = store.upsert_folder(&path, include_subfolders);
                            let mut ws = load_window_state(&coord_paths.window_state_path());
                            ws.last_folder = Some(path.clone());
                            let _ = save_window_state(&coord_paths.window_state_path(), &ws);

                            coord_emit(CoreEvent::FolderScanStarted { path: path.clone() });

                            // 1. Instant DB-first hydration (< 50 ms for 11k cached rows!).
                            let mut cached_by_path: HashMap<PathBuf, MediaItem> = HashMap::new();
                            let mut cached_items =
                                store.list_items_under_folder(&path).unwrap_or_default();

                            // Upgrade legacy `"City, XX"` labels and run one-shot GEOCODER_VERSION
                            // migration (UTF-8 umlauts + metro clustering) in-memory + SQLite.
                            let migrate_all_locs = store.geocoder_version() < GEOCODER_VERSION;
                            let mut loc_upgrades: Vec<(MediaKey, String)> = Vec::new();
                            let mut migrated_keys: HashSet<MediaKey> = HashSet::new();
                            for it in &mut cached_items {
                                let needs_upg = migrate_all_locs
                                    || it
                                        .location_label
                                        .as_deref()
                                        .map(needs_location_upgrade)
                                        .unwrap_or(false);
                                if needs_upg {
                                    if let (Some(lat), Some(lon)) = (it.gps_lat, it.gps_lon) {
                                        if let Some(new_lbl) =
                                            ReverseGeocoder::global().lookup(lat, lon)
                                        {
                                            if it.location_label.as_deref()
                                                != Some(new_lbl.as_str())
                                            {
                                                it.location_label = Some(new_lbl.clone());
                                                loc_upgrades
                                                    .push((it.media_key.clone(), new_lbl));
                                            }
                                            if migrate_all_locs {
                                                migrated_keys.insert(it.media_key.clone());
                                            }
                                        }
                                    }
                                }
                                cached_by_path.insert(it.last_known_path.clone(), it.clone());
                            }
                            let mut gps_list_ok = true;
                            if migrate_all_locs {
                                match store.list_all_gps_keys() {
                                    Ok(gps_rows) => {
                                        for (key, lat, lon, old_lbl) in gps_rows {
                                            if migrated_keys.contains(&key) {
                                                continue;
                                            }
                                            if let Some(new_lbl) =
                                                ReverseGeocoder::global().lookup(lat, lon)
                                            {
                                                if old_lbl.as_deref() != Some(new_lbl.as_str()) {
                                                    loc_upgrades.push((key, new_lbl));
                                                }
                                            }
                                        }
                                    }
                                    Err(_) => {
                                        gps_list_ok = false;
                                    }
                                }
                            }
                            let batch_ok = if !loc_upgrades.is_empty() {
                                store.update_location_labels_batch(&loc_upgrades).is_ok()
                            } else {
                                true
                            };
                            if migrate_all_locs && gps_list_ok && batch_ok {
                                let _ = store.set_geocoder_version(GEOCODER_VERSION);
                            }

                            if !cached_items.is_empty() {
                                current_items = cached_items.clone();
                                coord_emit(CoreEvent::FolderItemsCached {
                                    path: path.clone(),
                                    items: cached_items,
                                });
                            } else {
                                current_items.clear();
                            }

                            // 2. Run walk + parallel incremental ingest off the coordinator thread so
                            // culling, thumbnails, and viewer requests stay instantaneous on cold scans.
                            let scan_paths = coord_paths.clone();
                            let scan_gen_ref = Arc::clone(&coord_scan_gen);
                            let scan_emit = Arc::clone(&coord_emit);
                            let scan_dc = Arc::clone(&coord_dc);
                            let scan_path = path.clone();
                            let _ = thread::Builder::new()
                                .name("lumen-scan".to_string())
                                .spawn(move || {
                                    lower_thread_priority();
                                    let Ok(mut scan_store) = LibraryStore::open(scan_paths.db_path())
                                    else {
                                        return;
                                    };
                                    let root_readable =
                                        scan_path.is_dir() && std::fs::read_dir(&scan_path).is_ok();
                                    let mut total = cached_by_path.len();
                                    let files = scan_folder(&scan_path, true);
                                    if scan_gen_ref.load(Ordering::Acquire) != this_scan {
                                        return;
                                    }

                                    let discovered: HashSet<PathBuf> =
                                        files.iter().map(|f| f.path.clone()).collect();
                                    let mut live_keys: HashSet<MediaKey> = HashSet::new();
                                    let mut to_ingest: Vec<DiscoveredFile> = Vec::new();
                                    for f in files {
                                        if let Some(existing) = cached_by_path.get(&f.path) {
                                            // Re-probe legacy 0.1.0 video rows missing rotation/transfer metadata once.
                                            let video_needs_reprobe =
                                                existing.media_type == MediaType::Video
                                                    && (existing
                                                        .exif_summary
                                                        .video_rotation_deg
                                                        .is_none()
                                                        || existing
                                                            .exif_summary
                                                            .base_transfer
                                                            .is_none());
                                            let heic_needs_reprobe =
                                                existing.needs_heic_dim_reprobe();
                                            // Skip hashing & EXIF completely when size matches, dims exist, and metadata is current.
                                            if existing.file_size == f.file_size
                                                && existing.width.is_some()
                                                && existing.height.is_some()
                                                && !video_needs_reprobe
                                                && !heic_needs_reprobe
                                            {
                                                live_keys.insert(existing.media_key.clone());
                                                continue;
                                            }
                                        }
                                        to_ingest.push(f);
                                    }

                                    // Parallel ingest for only new/changed/dimensionless files in batches of 128.
                                    let scan_threads = std::thread::available_parallelism()
                                        .map(|n| (n.get() / 2).clamp(2, 6))
                                        .unwrap_or(2);
                                    for chunk in to_ingest.chunks(128) {
                                        if scan_gen_ref.load(Ordering::Acquire) != this_scan {
                                            return;
                                        }
                                        let parsed: Vec<MediaItem> =
                                            ingest_chunk_parallel(chunk, scan_threads);
                                        let saved = scan_store
                                            .upsert_ingested_batch(&parsed)
                                            .unwrap_or(parsed);
                                        for it in &saved {
                                            live_keys.insert(it.media_key.clone());
                                            if !cached_by_path.contains_key(&it.last_known_path) {
                                                total += 1;
                                            }
                                            cached_by_path
                                                .insert(it.last_known_path.clone(), it.clone());
                                        }
                                        if !saved.is_empty() {
                                            scan_emit(CoreEvent::FolderItemsBatch {
                                                path: scan_path.clone(),
                                                items: saved,
                                            });
                                        }
                                    }

                                    // Prune rows whose files vanished on disk only when the root folder is
                                    // mounted and readable, and never prune a key that moved within the folder.
                                    if root_readable
                                        && scan_gen_ref.load(Ordering::Acquire) == this_scan
                                    {
                                        let mut stale_keys: Vec<MediaKey> = Vec::new();
                                        let mut stale_paths: Vec<PathBuf> = Vec::new();
                                        for (cached_path, cached_item) in &cached_by_path {
                                            if !discovered.contains(cached_path)
                                                && !live_keys.contains(&cached_item.media_key)
                                                && !cached_path.exists()
                                            {
                                                if !stale_keys.contains(&cached_item.media_key) {
                                                    stale_keys.push(cached_item.media_key.clone());
                                                }
                                                stale_paths.push(cached_path.clone());
                                            }
                                        }
                                        if !stale_keys.is_empty() {
                                            let _ = scan_store.delete_items_batch(&stale_keys);
                                            for k in &stale_keys {
                                                let _ = scan_dc.remove(k);
                                            }
                                            for p in &stale_paths {
                                                cached_by_path.remove(p);
                                            }
                                            scan_emit(CoreEvent::FolderItemsRemoved {
                                                path: scan_path.clone(),
                                                keys: stale_keys,
                                            });
                                        }
                                    }

                                    if scan_gen_ref.load(Ordering::Acquire) == this_scan {
                                        let final_total = scan_store
                                            .list_items_under_folder(&scan_path)
                                            .map(|v| v.len())
                                            .unwrap_or(total);
                                        scan_emit(CoreEvent::FolderScanComplete {
                                            path: scan_path,
                                            total_items: final_total,
                                            duration_ms: start.elapsed().as_millis() as u64,
                                        });
                                    }
                                });
                        }
                        CoreCommand::SetIncludeSubfolders {
                            path,
                            include_subfolders,
                        } => {
                            // Zero filesystem walk — just persist the folder preference!
                            let _ = store.upsert_folder(&path, include_subfolders);
                        }
                        CoreCommand::RequestThumbnails { items } => {
                            let mut q = coord_q.lock().unwrap_or_else(|p| p.into_inner());
                            // Drop stale queued jobs from skipped scroll positions immediately while
                            // leaving actively executing worker jobs untouched in `in_flight_thumbs`.
                            let prev_cached: Vec<DecodeJob> = q.cached_thumbs.drain(..).collect();
                            let prev_uncached: Vec<DecodeJob> = q.uncached_thumbs.drain(..).collect();
                            let mut prev_keys: HashSet<MediaKey> = HashSet::with_capacity(
                                prev_cached.len() + prev_uncached.len(),
                            );
                            for j in prev_cached.iter().chain(prev_uncached.iter()) {
                                prev_keys.insert(j.key.clone());
                            }

                            let mut placed: HashSet<MediaKey> = HashSet::with_capacity(items.len());
                            let mut new_cached: VecDeque<DecodeJob> = VecDeque::new();
                            let mut new_uncached: VecDeque<DecodeJob> = VecDeque::new();

                            for (key, path, media_type) in items {
                                if !placed.insert(key.clone()) {
                                    continue;
                                }
                                let already_running = q.in_flight_thumbs.contains(&key)
                                    && !prev_keys.contains(&key);
                                if already_running {
                                    continue;
                                }
                                q.in_flight_thumbs.insert(key.clone());
                                let job = DecodeJob {
                                    generation: 0,
                                    kind: JobKind::Thumb,
                                    key: key.clone(),
                                    path,
                                    media_type,
                                };
                                if coord_dc.contains(&key) {
                                    new_cached.push_back(job);
                                } else {
                                    new_uncached.push_back(job);
                                }
                            }

                            for old_key in prev_keys {
                                if !placed.contains(&old_key) {
                                    q.in_flight_thumbs.remove(&old_key);
                                }
                            }

                            q.cached_thumbs = new_cached;
                            q.uncached_thumbs = new_uncached;
                            coord_cv.notify_all();
                        }
                        CoreCommand::RequestFullFrame {
                            key,
                            path,
                            media_type,
                            rotation_deg,
                            exif_orientation,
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
                            // Drain cancelled queued jobs and clean up their in_flight_full entries.
                            while let Some(old) = q.active_frame.pop_front() {
                                if let JobKind::ActiveFrame {
                                    rotation_deg,
                                    native_1to1,
                                    ..
                                } = old.kind
                                {
                                    q.in_flight_full
                                        .remove(&(old.key, rotation_deg, native_1to1));
                                }
                            }
                            while let Some(old) = q.prefetch_frames.pop_front() {
                                if let JobKind::PrefetchFrame { rotation_deg, .. } = old.kind {
                                    q.in_flight_full.remove(&(old.key, rotation_deg, false));
                                }
                            }

                            let active_flight = (key.clone(), rotation_deg, false);
                            q.wanted_active = Some(active_flight.clone());
                            if !q.in_flight_full.contains(&active_flight) {
                                q.in_flight_full.insert(active_flight);
                                q.active_frame.push_back(DecodeJob {
                                    generation: job_gen,
                                    kind: JobKind::ActiveFrame {
                                        rotation_deg,
                                        exif_orientation,
                                        native_1to1: false,
                                    },
                                    key: key.clone(),
                                    path,
                                    media_type,
                                });
                            }
                            for (pk, pp, pt, prot, porient) in prefetch {
                                if pk == key {
                                    continue;
                                }
                                let pf_flight = (pk.clone(), prot, false);
                                if !q.in_flight_full.contains(&pf_flight) {
                                    q.in_flight_full.insert(pf_flight);
                                    q.prefetch_frames.push_back(DecodeJob {
                                        generation: job_gen,
                                        kind: JobKind::PrefetchFrame {
                                            rotation_deg: prot,
                                            exif_orientation: porient,
                                        },
                                        key: pk,
                                        path: pp,
                                        media_type: pt,
                                    });
                                }
                            }
                            coord_cv.notify_all();
                        }
                        CoreCommand::RequestCompareFrames { items } => {
                            let job_gen = coord_gen.fetch_add(1, Ordering::AcqRel) + 1;
                            {
                                let mut rc = coord_rc.lock().unwrap_or_else(|p| p.into_inner());
                                rc.bump_generation();
                            }
                            let mut q = coord_q.lock().unwrap_or_else(|p| p.into_inner());
                            while let Some(old) = q.active_frame.pop_front() {
                                if let JobKind::ActiveFrame {
                                    rotation_deg,
                                    native_1to1,
                                    ..
                                } = old.kind
                                {
                                    q.in_flight_full
                                        .remove(&(old.key, rotation_deg, native_1to1));
                                }
                            }
                            while let Some(old) = q.prefetch_frames.pop_front() {
                                if let JobKind::PrefetchFrame { rotation_deg, .. } = old.kind {
                                    q.in_flight_full.remove(&(old.key, rotation_deg, false));
                                }
                            }
                            q.wanted_active = None;
                            for (key, path, media_type, rotation_deg, exif_orientation) in items {
                                let flight = (key.clone(), rotation_deg, false);
                                if !q.in_flight_full.contains(&flight) {
                                    q.in_flight_full.insert(flight);
                                    q.active_frame.push_back(DecodeJob {
                                        generation: job_gen,
                                        kind: JobKind::ActiveFrame {
                                            rotation_deg,
                                            exif_orientation,
                                            native_1to1: false,
                                        },
                                        key,
                                        path,
                                        media_type,
                                    });
                                }
                            }
                            coord_cv.notify_all();
                        }
                        CoreCommand::RequestFullRes1to1 {
                            key,
                            path,
                            media_type,
                            rotation_deg,
                            exif_orientation,
                        } => {
                            let job_gen = coord_gen.load(Ordering::Acquire);
                            let mut q = coord_q.lock().unwrap_or_else(|p| p.into_inner());
                            let flight = (key.clone(), rotation_deg, true);
                            if !q.in_flight_full.contains(&flight) {
                                q.in_flight_full.insert(flight);
                                q.active_frame.push_front(DecodeJob {
                                    generation: job_gen,
                                    kind: JobKind::ActiveFrame {
                                        rotation_deg,
                                        exif_orientation,
                                        native_1to1: true,
                                    },
                                    key,
                                    path,
                                    media_type,
                                });
                                coord_cv.notify_all();
                            }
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
                            {
                                let mut q = coord_q.lock().unwrap_or_else(|p| p.into_inner());
                                while let Some(old) = q.cached_thumbs.pop_front() {
                                    q.in_flight_thumbs.remove(&old.key);
                                }
                                while let Some(old) = q.uncached_thumbs.pop_front() {
                                    q.in_flight_thumbs.remove(&old.key);
                                }
                            }
                            let before = coord_dc.total_bytes();
                            match coord_dc.clear_all() {
                                Ok(()) => {
                                    trim_heap_memory();
                                    coord_emit(CoreEvent::CacheCleared { freed_bytes: before });
                                    coord_emit(CoreEvent::Toast("Thumbnail cache cleared".into()));
                                }
                                Err(e) => coord_emit(CoreEvent::Error(format!(
                                    "Failed to clear cache: {e}"
                                ))),
                            }
                        }
                        CoreCommand::RemoveMissingItem { key } => {
                            let _ = store.delete_items_batch(std::slice::from_ref(&key));
                            let _ = coord_dc.remove(&key);
                            current_items.retain(|it| it.media_key != key);
                        }
                        CoreCommand::TrimMemory => {
                            crate::video::release_cached_tonemapper();
                            trim_heap_memory();
                        }
                        CoreCommand::RunExport(mut req) => {
                            if req.base_folder.is_none() {
                                req.base_folder = current_folder.clone();
                            }
                            let export_items = match current_folder.as_deref() {
                                Some(folder) => store
                                    .list_items_under_folder(folder)
                                    .unwrap_or_else(|_| current_items.clone()),
                                None => current_items.clone(),
                            };
                            let res = run_export(&export_items, &req).map_err(|e| e.to_string());
                            coord_emit(CoreEvent::ExportComplete(res));
                        }
                        CoreCommand::Shutdown => {
                            coord_scan_gen.fetch_add(1, Ordering::AcqRel);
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

fn ingest_chunk_parallel(chunk: &[DiscoveredFile], threads: usize) -> Vec<MediaItem> {
    if chunk.len() <= 4 || threads <= 1 {
        return chunk
            .iter()
            .filter_map(|f| {
                let (key, _) = compute_media_key(&f.path).ok()?;
                Some(build_media_item(f, key))
            })
            .collect();
    }
    let slice_len = (chunk.len() + threads - 1) / threads;
    let results = Mutex::new(Vec::with_capacity(chunk.len()));
    thread::scope(|s| {
        for sub in chunk.chunks(slice_len) {
            let res_ref = &results;
            s.spawn(move || {
                let local: Vec<MediaItem> = sub
                    .iter()
                    .filter_map(|f| {
                        let (key, _) = compute_media_key(&f.path).ok()?;
                        Some(build_media_item(f, key))
                    })
                    .collect();
                if let Ok(mut g) = res_ref.lock() {
                    g.extend(local);
                }
            });
        }
    });
    results.into_inner().unwrap_or_default()
}

#[allow(clippy::too_many_arguments)]
fn handle_full_job(
    q: &Arc<Mutex<SharedQueue>>,
    gen_atom: &Arc<AtomicU64>,
    rc: &Arc<Mutex<RamFrameCache>>,
    emit: &Arc<dyn Fn(CoreEvent) + Send + Sync>,
    job_generation: u64,
    key: MediaKey,
    path: PathBuf,
    media_type: MediaType,
    rotation_deg: u16,
    exif_orientation: Option<u16>,
    native_1to1: bool,
    is_prefetch: bool,
) {
    let flight_key = (key.clone(), rotation_deg, native_1to1);

    // Drop stale prefetch immediately if navigation moved on — unless it is now the wanted active frame.
    if is_prefetch && job_generation != gen_atom.load(Ordering::Acquire) {
        let mut guard = q.lock().unwrap_or_else(|p| p.into_inner());
        if guard.wanted_active.as_ref() != Some(&flight_key) {
            guard.in_flight_full.remove(&flight_key);
            return;
        }
    }

    // Check RAM cache for display-res frame (rotation baked into cache key).
    let cache_key = if native_1to1 || rotation_deg == 0 {
        key.clone()
    } else {
        MediaKey(format!("{}@r{rotation_deg}", key.as_str()))
    };
    if !native_1to1 {
        let cached = {
            let mut cache = rc.lock().unwrap_or_else(|p| p.into_inner());
            cache.get(&cache_key)
        };
        if let Some(img) = cached {
            let mut guard = q.lock().unwrap_or_else(|p| p.into_inner());
            let should_emit = !is_prefetch || guard.wanted_active.as_ref() == Some(&flight_key);
            guard.in_flight_full.remove(&flight_key);
            drop(guard);
            if should_emit {
                emit(CoreEvent::FullFrameReady {
                    key,
                    rotation_deg,
                    is_native_1to1: false,
                    image: img,
                });
            }
            return;
        }
    }

    let max_edge = if native_1to1 {
        None
    } else {
        Some(DISPLAY_MAX_EDGE)
    };
    let decoded_res = match media_type {
        MediaType::Image => decode_image_scaled(&path, max_edge, exif_orientation, rotation_deg)
            .map_err(|e| e.to_string()),
        MediaType::Video => extract_first_keyframe_scaled(&path, VIDEO_PLAYBACK_MAX_EDGE)
            .map_err(|e| e.to_string()),
    };

    match decoded_res {
        Ok(img) => {
            let arc_img = Arc::new(img);
            if !native_1to1 {
                let evicted = {
                    let mut cache = rc.lock().unwrap_or_else(|p| p.into_inner());
                    cache.insert(cache_key, Arc::clone(&arc_img))
                };
                for ev_key in evicted {
                    // Strip rotation suffix before notifying UI eviction.
                    let base = ev_key
                        .as_str()
                        .split("@r")
                        .next()
                        .unwrap_or(ev_key.as_str());
                    emit(CoreEvent::FrameEvicted(MediaKey(base.to_string())));
                }
            }
            let should_emit = if !is_prefetch {
                true
            } else {
                let guard = q.lock().unwrap_or_else(|p| p.into_inner());
                guard.wanted_active.as_ref() == Some(&flight_key)
            };
            if should_emit {
                emit(CoreEvent::FullFrameReady {
                    key,
                    rotation_deg,
                    is_native_1to1: native_1to1,
                    image: arc_img,
                });
            }
        }
        Err(_) if !path.exists() => {
            emit(CoreEvent::ItemMissing { key, path });
        }
        Err(err) => {
            emit(CoreEvent::Error(format!(
                "Failed to decode {}: {err}",
                path.display()
            )));
        }
    }

    let mut guard = q.lock().unwrap_or_else(|p| p.into_inner());
    guard.in_flight_full.remove(&flight_key);
}
