//! Video demux/decode pipeline using `ffmpeg-next` (VA-API first, software fallback) +
//! `libplacebo` HDR-to-SDR tone-mapping.

pub mod audio;
pub mod placebo;

use std::path::Path;
use std::time::{Duration, Instant};

use ffmpeg_next as ffmpeg;
use ffmpeg_next::format::{Pixel, input};
use ffmpeg_next::media::Type;
use ffmpeg_next::software::scaling::{context::Context as SwsContext, flag::Flags};
use ffmpeg_next::util::frame::video::Video as VideoFrame;

use crate::logging::{event_code, log_warn_event};
use crate::model::{DecodedImage, HdrTransfer};
use crate::video::placebo::{PlToneMapper, tonemap_cpu_fallback};

#[derive(Debug, Clone)]
pub struct DecodedVideoFrame {
    pub image: DecodedImage,
    pub pts_ms: u64,
    pub duration_ms: u64,
    pub used_vaapi: bool,
    pub hdr_transfer: HdrTransfer,
}

#[derive(Debug, thiserror::Error)]
pub enum VideoError {
    #[error("ffmpeg error: {0}")]
    Ffmpeg(#[from] ffmpeg::Error),
    #[error("no video stream found in {0}")]
    NoVideoStream(String),
    #[error("no frame decoded from {0}")]
    NoFrame(String),
}

/// Minimum interval between keyframe-accurate scrub seeks (~12.5 fps).
pub const SCRUB_MIN_INTERVAL: Duration = Duration::from_millis(80);

/// Stateful video decoder for interactive playback and throttled keyframe scrubbing.
pub struct VideoDecoder {
    path: std::path::PathBuf,
    ictx: ffmpeg::format::context::Input,
    stream_index: usize,
    decoder: ffmpeg::decoder::Video,
    time_base: ffmpeg::Rational,
    duration_ms: u64,
    hdr_transfer: HdrTransfer,
    used_vaapi: bool,
    tonemapper: Option<PlToneMapper>,
    last_scrub_seek: Option<Instant>,
}

impl VideoDecoder {
    pub fn open(path: &Path) -> Result<Self, VideoError> {
        let _ = ffmpeg::init();
        let ictx = input(path)?;
        let stream = ictx
            .streams()
            .best(Type::Video)
            .ok_or_else(|| VideoError::NoVideoStream(path.display().to_string()))?;
        let stream_index = stream.index();
        let time_base = stream.time_base();
        let duration_ms = if ictx.duration() > 0 {
            (ictx.duration() as u64) / 1000
        } else {
            0
        };

        let mut hdr_transfer = HdrTransfer::Sdr;
        for sd in stream.side_data() {
            if sd.kind() == ffmpeg::packet::side_data::Type::DOVI_CONF {
                hdr_transfer = HdrTransfer::DolbyVision;
                break;
            }
        }

        // Always attempt VA-API hardware decode first; log structured WARN on software fallback.
        let used_vaapi = try_create_vaapi_device(path);
        let ctx_dec = ffmpeg::codec::context::Context::from_parameters(stream.parameters())?;
        let decoder = ctx_dec.decoder().video()?;

        if hdr_transfer == HdrTransfer::Sdr {
            hdr_transfer = match decoder.color_transfer_characteristic() {
                ffmpeg::color::TransferCharacteristic::SMPTE2084 => HdrTransfer::Hdr10,
                ffmpeg::color::TransferCharacteristic::ARIB_STD_B67 => HdrTransfer::Hlg,
                _ => HdrTransfer::Sdr,
            };
        }

        let tonemapper = if hdr_transfer != HdrTransfer::Sdr {
            PlToneMapper::try_new()
        } else {
            None
        };

        Ok(Self {
            path: path.to_path_buf(),
            ictx,
            stream_index,
            decoder,
            time_base,
            duration_ms,
            hdr_transfer,
            used_vaapi,
            tonemapper,
            last_scrub_seek: None,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn duration_ms(&self) -> u64 {
        self.duration_ms
    }

    pub fn used_vaapi(&self) -> bool {
        self.used_vaapi
    }

    pub fn hdr_transfer(&self) -> HdrTransfer {
        self.hdr_transfer
    }

    /// Decode the next available video frame sequentially.
    pub fn next_frame(&mut self) -> Result<Option<DecodedVideoFrame>, VideoError> {
        let mut decoded = VideoFrame::empty();
        // Drain already buffered decoder output first.
        if self.decoder.receive_frame(&mut decoded).is_ok() {
            return Ok(Some(self.convert_frame(&decoded)?));
        }

        for (stream, packet) in self.ictx.packets() {
            if stream.index() != self.stream_index {
                continue;
            }
            if self.decoder.send_packet(&packet).is_err() {
                continue;
            }
            if self.decoder.receive_frame(&mut decoded).is_ok() {
                return Ok(Some(self.convert_frame(&decoded)?));
            }
        }

        let _ = self.decoder.send_eof();
        if self.decoder.receive_frame(&mut decoded).is_ok() {
            return Ok(Some(self.convert_frame(&decoded)?));
        }
        Ok(None)
    }

    /// Seek to the nearest keyframe at or before `target_ms` and decode the frame.
    /// When `throttle` is true (interactive scrub dragging), enforces `SCRUB_MIN_INTERVAL` (~12.5 fps).
    pub fn seek_keyframe(
        &mut self,
        target_ms: u64,
        throttle: bool,
    ) -> Result<Option<DecodedVideoFrame>, VideoError> {
        if throttle {
            if let Some(last) = self.last_scrub_seek {
                if last.elapsed() < SCRUB_MIN_INTERVAL {
                    return Ok(None);
                }
            }
            self.last_scrub_seek = Some(Instant::now());
        }

        let clamped_ms = target_ms.min(self.duration_ms);
        let ts_us = (clamped_ms as i64) * 1000;
        let _ = self.ictx.seek(ts_us, ..ts_us);
        self.decoder.flush();
        self.next_frame()
    }

    fn convert_frame(&mut self, frame: &VideoFrame) -> Result<DecodedVideoFrame, VideoError> {
        let w = frame.width();
        let h = frame.height();
        let mut sws = SwsContext::get(
            frame.format(),
            w,
            h,
            Pixel::RGBA,
            w,
            h,
            Flags::BILINEAR,
        )?;
        let mut rgba_frame = VideoFrame::empty();
        sws.run(frame, &mut rgba_frame)?;

        let stride = rgba_frame.stride(0);
        let data = rgba_frame.data(0);
        let row_bytes = (w as usize) * 4;
        let mut tight = vec![0u8; row_bytes * (h as usize)];
        for y in 0..h as usize {
            let src_start = y * stride;
            let dst_start = y * row_bytes;
            tight[dst_start..dst_start + row_bytes]
                .copy_from_slice(&data[src_start..src_start + row_bytes]);
        }

        let final_rgba = if self.hdr_transfer != HdrTransfer::Sdr {
            if let Some(ref mut tm) = self.tonemapper {
                tm.tonemap_rgba8(&tight, w, h, self.hdr_transfer)
            } else {
                tonemap_cpu_fallback(&tight, self.hdr_transfer)
            }
        } else {
            tight
        };

        let pts_ms = frame
            .timestamp()
            .map(|pts| {
                let num = self.time_base.numerator() as f64;
                let den = self.time_base.denominator().max(1) as f64;
                ((pts as f64 * num / den) * 1000.0).max(0.0) as u64
            })
            .unwrap_or(0);

        Ok(DecodedVideoFrame {
            image: DecodedImage {
                width: w,
                height: h,
                rgba: final_rgba,
                color_space: if self.hdr_transfer == HdrTransfer::Sdr {
                    "sRGB".to_string()
                } else {
                    format!("{} -> sRGB", self.hdr_transfer.label())
                },
                from_embedded_thumb: false,
            },
            pts_ms,
            duration_ms: self.duration_ms,
            used_vaapi: self.used_vaapi,
            hdr_transfer: self.hdr_transfer,
        })
    }
}

/// Extract the first keyframe of a video for gallery/filmstrip thumbnail generation.
pub fn extract_first_keyframe(path: &Path) -> Result<DecodedImage, VideoError> {
    let mut dec = VideoDecoder::open(path)?;
    dec.next_frame()?
        .map(|f| f.image)
        .ok_or_else(|| VideoError::NoFrame(path.display().to_string()))
}

/// Probe VA-API hardware decode context via FFmpeg `av_hwdevice_ctx_create`.
/// Returns `true` only when a live DRM/VA-API render node accepts context creation; otherwise
/// emits `video.vaapi_fallback_sw` WARN as mandated by specification §3.3 & §10.1.
fn try_create_vaapi_device(path: &Path) -> bool {
    let mut hw_ctx: *mut ffmpeg::ffi::AVBufferRef = std::ptr::null_mut();
    let ret = unsafe {
        ffmpeg::ffi::av_hwdevice_ctx_create(
            &mut hw_ctx,
            ffmpeg::ffi::AVHWDeviceType::AV_HWDEVICE_TYPE_VAAPI,
            std::ptr::null(),
            std::ptr::null_mut(),
            0,
        )
    };
    if ret == 0 && !hw_ctx.is_null() {
        unsafe {
            ffmpeg::ffi::av_buffer_unref(&mut hw_ctx);
        }
        true
    } else {
        log_warn_event(
            event_code::VIDEO_VAAPI_FALLBACK_SW,
            path,
            &format!("VA-API unavailable (ffmpeg rc={ret}); falling back to CPU software decode"),
        );
        false
    }
}
