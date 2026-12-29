//! Low-priority background worker thread helpers (Linux `SCHED_IDLE` / `nice +15`).

/// Lower the calling thread's scheduling priority so indexing and thumbnailing stay silent on
/// laptop fans and never starve the UI/render thread.
pub fn lower_thread_priority() {
    #[cfg(target_os = "linux")]
    unsafe {
        // Attempt nice +15 first (always allowed for non-root).
        let _ = libc::setpriority(libc::PRIO_PROCESS, 0, 15);
        // Best-effort SCHED_IDLE hint; ignored cleanly if kernel policy denies it.
        let param = libc::sched_param { sched_priority: 0 };
        let _ = libc::sched_setscheduler(0, libc::SCHED_IDLE, &param);
    }
}

/// Default background worker count: `min(2, max(1, floor(cores / 4)))`.
pub fn default_worker_count() -> usize {
    let cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4);
    (cores / 4).clamp(1, 2)
}

/// Ask glibc on Linux to return freed heap arenas to the OS after large media drops.
pub fn trim_heap_memory() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    unsafe {
        let _ = libc::malloc_trim(0);
    }
}
