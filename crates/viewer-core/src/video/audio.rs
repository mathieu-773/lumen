//! Lightweight audio playback sink via `cpal` (PipeWire/ALSA) with mute toggle and graceful
//! headless no-op fallback when no audio device exists.

use std::collections::VecDeque;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

pub struct AudioSink {
    buffer: Arc<Mutex<VecDeque<f32>>>,
    muted: Arc<AtomicBool>,
    playing: Arc<AtomicBool>,
    sample_rate: u32,
    channels: u16,
    _stream: Option<cpal::Stream>,
}

impl AudioSink {
    /// Try opening the default output audio stream. Succeeds silently in no-device headless mode.
    pub fn try_new(initial_muted: bool) -> Self {
        let buffer: Arc<Mutex<VecDeque<f32>>> = Arc::new(Mutex::new(VecDeque::with_capacity(48_000)));
        let muted = Arc::new(AtomicBool::new(initial_muted));
        let playing = Arc::new(AtomicBool::new(false));

        let host = cpal::default_host();
        let Some(device) = host.default_output_device() else {
            tracing::debug!("no audio output device detected; running muted/silent");
            return Self {
                buffer,
                muted,
                playing,
                sample_rate: 48_000,
                channels: 2,
                _stream: None,
            };
        };

        let Ok(config) = device.default_output_config() else {
            return Self {
                buffer,
                muted,
                playing,
                sample_rate: 48_000,
                channels: 2,
                _stream: None,
            };
        };

        let sample_rate = config.sample_rate();
        let channels = config.channels();
        let buf_clone = Arc::clone(&buffer);
        let muted_clone = Arc::clone(&muted);
        let playing_clone = Arc::clone(&playing);

        let stream = match config.sample_format() {
            cpal::SampleFormat::F32 => device
                .build_output_stream(
                    config.into(),
                    move |data: &mut [f32], _| {
                        let active = playing_clone.load(Ordering::Relaxed)
                            && !muted_clone.load(Ordering::Relaxed);
                        let mut q = buf_clone.lock().unwrap_or_else(|p| p.into_inner());
                        for sample in data.iter_mut() {
                            let s = q.pop_front().unwrap_or(0.0);
                            *sample = if active { s } else { 0.0 };
                        }
                    },
                    |err| tracing::warn!(error = %err, "cpal audio stream error"),
                    None,
                )
                .ok(),
            cpal::SampleFormat::I16 => device
                .build_output_stream(
                    config.into(),
                    move |data: &mut [i16], _| {
                        let active = playing_clone.load(Ordering::Relaxed)
                            && !muted_clone.load(Ordering::Relaxed);
                        let mut q = buf_clone.lock().unwrap_or_else(|p| p.into_inner());
                        for sample in data.iter_mut() {
                            let s = q.pop_front().unwrap_or(0.0);
                            *sample = if active {
                                (s.clamp(-1.0, 1.0) * 32767.0).round() as i16
                            } else {
                                0
                            };
                        }
                    },
                    |err| tracing::warn!(error = %err, "cpal audio stream error"),
                    None,
                )
                .ok(),
            _ => None,
        };

        if let Some(ref s) = stream {
            let _ = s.play();
        }

        Self {
            buffer,
            muted,
            playing,
            sample_rate,
            channels,
            _stream: stream,
        }
    }

    pub fn set_muted(&self, m: bool) {
        self.muted.store(m, Ordering::Relaxed);
    }

    pub fn is_muted(&self) -> bool {
        self.muted.load(Ordering::Relaxed)
    }

    pub fn set_playing(&self, p: bool) {
        self.playing.store(p, Ordering::Relaxed);
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub fn channels(&self) -> u16 {
        self.channels
    }

    pub fn buffered_samples(&self) -> usize {
        self.buffer
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .len()
    }

    pub fn push_samples(&self, samples: &[f32]) {
        let mut q = self.buffer.lock().unwrap_or_else(|p| p.into_inner());
        const MAX_BUFFERED: usize = 96_000 * 2;
        if q.len() + samples.len() > MAX_BUFFERED {
            let drop_n = (q.len() + samples.len()).saturating_sub(MAX_BUFFERED);
            for _ in 0..drop_n {
                q.pop_front();
            }
        }
        q.extend(samples.iter().copied());
    }

    pub fn clear(&self) {
        self.buffer
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clear();
    }
}
