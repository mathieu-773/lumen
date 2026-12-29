//! Video demux/decode pipeline using `ffmpeg-next`:
//! - Real VA-API hardware decode (`hw_device_ctx` + `get_format` + `av_hwframe_transfer_data`)
//!   with clean multi-threaded software fallback and `video.vaapi_fallback_sw` WARN.
//! - Stream `DISPLAYMATRIX` rotation so portrait Xiaomi/Fuji videos play and thumbnail upright.
//! - Accurate Dolby Vision P8.4 / HLG / HDR10 -> sRGB tone-mapping directly from YUV planes via
//!   `libplacebo` (with BT.2020->BT.709 CPU fallback) and reused `SwsContext` for SDR.

pub mod audio;
pub mod placebo;

use std::cell::RefCell;
use std::path::Path;
use std::time::{Duration, Instant};

use ffmpeg_next as ffmpeg;
use ffmpeg_next::format::{Pixel, input};
use ffmpeg_next::media::Type;
use ffmpeg_next::software::scaling::{context::Context as SwsContext, flag::Flags};
use ffmpeg_next::util::frame::video::Video as VideoFrame;

use crate::decode::orient::rotate_cw_owned;
use crate::logging::{event_code, log_warn_event};
use crate::metadata::video_meta::{dovi_base_transfer_from_conf, stream_display_rotation_cw};
use crate::model::{BaseTransfer, DecodedImage, HdrTransfer};
use crate::video::placebo::{PlToneMapper, YuvFormat, tonemap_cpu_fallback};

#[derive(Debug, Clone)]
pub struct DecodedVideoFrame {
    pub image: DecodedImage,
    pub pts_ms: u64,
    pub duration_ms: u64,
    pub used_vaapi: bool,
    pub hdr_transfer: HdrTransfer,
    pub base_transfer: BaseTransfer,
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

/// FFmpeg `AVCodecContext::get_format` callback selecting `AV_PIX_FMT_VAAPI` when offered.
unsafe extern "C" fn select_vaapi_format(
    _ctx: *mut ffmpeg::ffi::AVCodecContext,
    pix_fmts: *const ffmpeg::ffi::AVPixelFormat,
) -> ffmpeg::ffi::AVPixelFormat {
    let mut p = pix_fmts;
    let mut fallback = ffmpeg::ffi::AVPixelFormat::AV_PIX_FMT_NONE;
    while !p.is_null() {
        let fmt = unsafe { *p };
        if fmt == ffmpeg::ffi::AVPixelFormat::AV_PIX_FMT_NONE {
            break;
        }
        if fmt == ffmpeg::ffi::AVPixelFormat::AV_PIX_FMT_VAAPI {
            return fmt;
        }
        if fallback == ffmpeg::ffi::AVPixelFormat::AV_PIX_FMT_NONE {
            fallback = fmt;
        }
        p = unsafe { p.add(1) };
    }
    fallback
}

/// Stateful video decoder for interactive playback and throttled keyframe scrubbing.
pub struct VideoDecoder {
    path: std::path::PathBuf,
    ictx: ffmpeg::format::context::Input,
    stream_index: usize,
    decoder: ffmpeg::decoder::Video,
    hw_device_ctx: *mut ffmpeg::ffi::AVBufferRef,
    sw_frame: VideoFrame,
    sws: Option<(SwsContext, Pixel, u32, u32, bool, bool)>,
    time_base: ffmpeg::Rational,
    duration_ms: u64,
    rotation_deg: u16,
    hdr_transfer: HdrTransfer,
    base_transfer: BaseTransfer,
    is_bt2020: bool,
    full_range: bool,
    used_vaapi: bool,
    tonemapper: Option<PlToneMapper>,
    last_scrub_seek: Option<Instant>,
}

// `hw_device_ctx` is exclusively owned by `VideoDecoder` and unreffed in `Drop`.
unsafe impl Send for VideoDecoder {}

impl Drop for VideoDecoder {
    fn drop(&mut self) {
        if !self.hw_device_ctx.is_null() {
            unsafe {
                ffmpeg::ffi::av_buffer_unref(&mut self.hw_device_ctx);
            }
            self.hw_device_ctx = std::ptr::null_mut();
        }
    }
}

impl VideoDecoder {
    pub fn open(path: &Path) -> Result<Self, VideoError> {
        let open_start = Instant::now();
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
        let rotation_deg = stream_display_rotation_cw(&stream);

        let mut hdr_transfer = HdrTransfer::Sdr;
        let mut dovi_base: Option<BaseTransfer> = None;
        for sd in stream.side_data() {
            if sd.kind() == ffmpeg::packet::side_data::Type::DOVI_CONF {
                hdr_transfer = HdrTransfer::DolbyVision;
                dovi_base = Some(dovi_base_transfer_from_conf(sd.data()));
                break;
            }
        }

        // Create VA-API device context and actually attach it + `get_format` to AVCodecContext.
        let mut hw_device_ctx = try_create_vaapi_device(path);
        let mut used_vaapi = !hw_device_ctx.is_null();

        let mut ctx_dec = ffmpeg::codec::context::Context::from_parameters(stream.parameters())?;
        unsafe {
            let avctx = ctx_dec.as_mut_ptr();
            (*avctx).thread_count = 0; // auto multi-thread on software fallback
            if used_vaapi {
                (*avctx).hw_device_ctx = ffmpeg::ffi::av_buffer_ref(hw_device_ctx);
                (*avctx).get_format = Some(select_vaapi_format);
            }
        }

        let decoder = match ctx_dec.decoder().video() {
            Ok(d) => d,
            Err(err) if used_vaapi => {
                // Retry cleanly in software decode if HW decoder open failed.
                log_warn_event(
                    event_code::VIDEO_VAAPI_FALLBACK_SW,
                    path,
                    &format!("VA-API decoder open failed ({err}); falling back to software"),
                );
                unsafe {
                    ffmpeg::ffi::av_buffer_unref(&mut hw_device_ctx);
                }
                hw_device_ctx = std::ptr::null_mut();
                used_vaapi = false;
                let mut sw_ctx =
                    ffmpeg::codec::context::Context::from_parameters(stream.parameters())?;
                unsafe {
                    (*sw_ctx.as_mut_ptr()).thread_count = 0;
                }
                sw_ctx.decoder().video()?
            }
            Err(err) => return Err(err.into()),
        };

        let trc = decoder.color_transfer_characteristic();
        let prim = decoder.color_primaries();
        let space = decoder.color_space();
        let full_range = decoder.color_range() == ffmpeg::color::Range::JPEG;

        let mut base_transfer = match trc {
            ffmpeg::color::TransferCharacteristic::SMPTE2084 => BaseTransfer::Pq,
            ffmpeg::color::TransferCharacteristic::ARIB_STD_B67 => BaseTransfer::Hlg,
            _ => BaseTransfer::Sdr,
        };
        if hdr_transfer == HdrTransfer::DolbyVision && base_transfer == BaseTransfer::Sdr {
            base_transfer = dovi_base.unwrap_or(BaseTransfer::Pq);
        }
        if hdr_transfer == HdrTransfer::Sdr {
            hdr_transfer = match base_transfer {
                BaseTransfer::Pq => HdrTransfer::Hdr10,
                BaseTransfer::Hlg => HdrTransfer::Hlg,
                BaseTransfer::Sdr => HdrTransfer::Sdr,
            };
        }

        let is_bt2020 = matches!(
            prim,
            ffmpeg::color::Primaries::BT2020
        ) || matches!(
            space,
            ffmpeg::color::Space::BT2020NCL | ffmpeg::color::Space::BT2020CL
        ) || base_transfer != BaseTransfer::Sdr;

        let tonemapper = if base_transfer != BaseTransfer::Sdr {
            PlToneMapper::try_new()
        } else {
            None
        };

        tracing::info!(
            path = %path.display(),
            backend = if used_vaapi { "vaapi" } else { "software" },
            ?hdr_transfer,
            ?base_transfer,
            is_bt2020,
            full_range,
            rotation_deg,
            open_ms = open_start.elapsed().as_millis() as u64,
            "video decoder opened"
        );

        Ok(Self {
            path: path.to_path_buf(),
            ictx,
            stream_index,
            decoder,
            hw_device_ctx,
            sw_frame: VideoFrame::empty(),
            sws: None,
            time_base,
            duration_ms,
            rotation_deg,
            hdr_transfer,
            base_transfer,
            is_bt2020,
            full_range,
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

    pub fn base_transfer(&self) -> BaseTransfer {
        self.base_transfer
    }

    pub fn rotation_deg(&self) -> u16 {
        self.rotation_deg
    }

    /// Decode the next available video frame sequentially.
    pub fn next_frame(&mut self) -> Result<Option<DecodedVideoFrame>, VideoError> {
        let mut decoded = VideoFrame::empty();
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
        let pts_ms = frame
            .timestamp()
            .map(|pts| {
                let num = self.time_base.numerator() as f64;
                let den = self.time_base.denominator().max(1) as f64;
                ((pts as f64 * num / den) * 1000.0).max(0.0) as u64
            })
            .unwrap_or(0);

        // Transfer VA-API GPU surface into CPU system memory when hardware decoding is active.
        let cpu_frame: &VideoFrame = if frame.format() == Pixel::VAAPI {
            let ret = unsafe {
                ffmpeg::ffi::av_hwframe_transfer_data(
                    self.sw_frame.as_mut_ptr(),
                    frame.as_ptr(),
                    0,
                )
            };
            if ret < 0 {
                return Err(VideoError::Ffmpeg(ffmpeg::Error::from(ret)));
            }
            &self.sw_frame
        } else {
            frame
        };

        let w = cpu_frame.width();
        let h = cpu_frame.height();
        let fmt = cpu_frame.format();

        // Fast & color-accurate path for HDR/HLG/Dolby Vision: send planar/semi-planar YUV
        // directly to libplacebo on GPU (bypasses SwsContext 8-bit matrix/transfer mangling!).
        let yuv_opt = match fmt {
            Pixel::NV12 => Some((YuvFormat::Nv12, 2)),
            Pixel::P010LE => Some((YuvFormat::P010Le, 2)),
            Pixel::YUV420P | Pixel::YUVJ420P => Some((YuvFormat::Yuv420p, 3)),
            Pixel::YUV420P10LE => Some((YuvFormat::Yuv420p10Le, 3)),
            _ => None,
        };
        let is_full_range = self.full_range || fmt == Pixel::YUVJ420P;

        let mut final_rgba_opt: Option<Vec<u8>> = None;
        if self.base_transfer != BaseTransfer::Sdr {
            if let (Some(tm), Some((yuv_fmt, num_planes))) = (self.tonemapper.as_mut(), yuv_opt) {
                let p0 = cpu_frame.data(0);
                let s0 = cpu_frame.stride(0);
                let p1 = cpu_frame.data(1);
                let s1 = cpu_frame.stride(1);
                let p2 = if num_planes == 3 {
                    Some((cpu_frame.data(2), cpu_frame.stride(2)))
                } else {
                    None
                };
                final_rgba_opt = tm.tonemap_yuv(
                    yuv_fmt,
                    w,
                    h,
                    p0,
                    s0,
                    p1,
                    s1,
                    p2,
                    self.base_transfer,
                    is_full_range,
                    self.is_bt2020,
                );
            }
        }

        let final_rgba = if let Some(gpu_rgba) = final_rgba_opt {
            gpu_rgba
        } else {
            // Reuse SwsContext across frames and configure explicit matrix/range details.
            let need_new_sws = !matches!(
                self.sws,
                Some((_, pf, pw, ph, p2020, pfull))
                if pf == fmt && pw == w && ph == h && p2020 == self.is_bt2020 && pfull == is_full_range
            );
            if need_new_sws {
                let mut sws = SwsContext::get(fmt, w, h, Pixel::RGBA, w, h, Flags::BILINEAR)?;
                unsafe {
                    let cs = if self.is_bt2020 {
                        ffmpeg::ffi::SWS_CS_BT2020
                    } else {
                        ffmpeg::ffi::SWS_CS_ITU709
                    };
                    let src_coef = ffmpeg::ffi::sws_getCoefficients(cs);
                    let dst_coef = ffmpeg::ffi::sws_getCoefficients(ffmpeg::ffi::SWS_CS_ITU709);
                    let src_range = if is_full_range { 1 } else { 0 };
                    ffmpeg::ffi::sws_setColorspaceDetails(
                        sws.as_mut_ptr(),
                        src_coef,
                        src_range,
                        dst_coef,
                        1,
                        0,
                        1 << 16,
                        1 << 16,
                    );
                }
                self.sws = Some((sws, fmt, w, h, self.is_bt2020, is_full_range));
            }
            let (sws, ..) = self.sws.as_mut().unwrap();
            let mut rgba_frame = VideoFrame::empty();
            sws.run(cpu_frame, &mut rgba_frame)?;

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

            if self.base_transfer != BaseTransfer::Sdr {
                if let Some(ref mut tm) = self.tonemapper {
                    tm.tonemap_rgba8(&tight, w, h, self.base_transfer, self.is_bt2020)
                } else {
                    tonemap_cpu_fallback(&tight, self.base_transfer, self.is_bt2020)
                }
            } else {
                tight
            }
        };

        let image = DecodedImage {
            width: w,
            height: h,
            rgba: final_rgba,
            color_space: if self.hdr_transfer == HdrTransfer::Sdr {
                "sRGB".to_string()
            } else {
                format!("{} -> sRGB", self.hdr_transfer.label())
            },
            from_embedded_thumb: false,
        };
        let upright = rotate_cw_owned(image, self.rotation_deg);

        Ok(DecodedVideoFrame {
            image: upright,
            pts_ms,
            duration_ms: self.duration_ms,
            used_vaapi: self.used_vaapi,
            hdr_transfer: self.hdr_transfer,
            base_transfer: self.base_transfer,
        })
    }
}

/// Extract the first keyframe of a video for gallery/filmstrip thumbnail generation,
/// reusing a thread-local `PlToneMapper` so Vulkan isn't re-initialized per thumbnail!
pub fn extract_first_keyframe(path: &Path) -> Result<DecodedImage, VideoError> {
    thread_local! {
        static TL_TM: RefCell<Option<PlToneMapper>> = const { RefCell::new(None) };
        static TL_TM_INIT: RefCell<bool> = const { RefCell::new(false) };
    }
    let mut dec = VideoDecoder::open_with_shared_tm(path, |need_tm| {
        if !need_tm {
            return None;
        }
        TL_TM_INIT.with(|init| {
            TL_TM.with(|cell| {
                if !*init.borrow() {
                    *init.borrow_mut() = true;
                    *cell.borrow_mut() = PlToneMapper::try_new();
                }
                cell.borrow_mut().take()
            })
        })
    })?;
    let res = dec
        .next_frame()?
        .map(|f| f.image)
        .ok_or_else(|| VideoError::NoFrame(path.display().to_string()));
    if let Some(tm) = dec.tonemapper.take() {
        TL_TM.with(|cell| {
            *cell.borrow_mut() = Some(tm);
        });
    }
    res
}

impl VideoDecoder {
    fn open_with_shared_tm(
        path: &Path,
        acquire_tm: impl FnOnce(bool) -> Option<PlToneMapper>,
    ) -> Result<Self, VideoError> {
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
        let rotation_deg = stream_display_rotation_cw(&stream);

        let mut hdr_transfer = HdrTransfer::Sdr;
        let mut dovi_base: Option<BaseTransfer> = None;
        for sd in stream.side_data() {
            if sd.kind() == ffmpeg::packet::side_data::Type::DOVI_CONF {
                hdr_transfer = HdrTransfer::DolbyVision;
                dovi_base = Some(dovi_base_transfer_from_conf(sd.data()));
                break;
            }
        }

        let mut hw_device_ctx = try_create_vaapi_device(path);
        let mut used_vaapi = !hw_device_ctx.is_null();

        let mut ctx_dec = ffmpeg::codec::context::Context::from_parameters(stream.parameters())?;
        unsafe {
            let avctx = ctx_dec.as_mut_ptr();
            (*avctx).thread_count = 0;
            if used_vaapi {
                (*avctx).hw_device_ctx = ffmpeg::ffi::av_buffer_ref(hw_device_ctx);
                (*avctx).get_format = Some(select_vaapi_format);
            }
        }

        let decoder = match ctx_dec.decoder().video() {
            Ok(d) => d,
            Err(_) if used_vaapi => {
                unsafe { ffmpeg::ffi::av_buffer_unref(&mut hw_device_ctx) };
                hw_device_ctx = std::ptr::null_mut();
                used_vaapi = false;
                let mut sw_ctx =
                    ffmpeg::codec::context::Context::from_parameters(stream.parameters())?;
                unsafe { (*sw_ctx.as_mut_ptr()).thread_count = 0 };
                sw_ctx.decoder().video()?
            }
            Err(err) => return Err(err.into()),
        };

        let trc = decoder.color_transfer_characteristic();
        let prim = decoder.color_primaries();
        let space = decoder.color_space();
        let full_range = decoder.color_range() == ffmpeg::color::Range::JPEG;
        let mut base_transfer = match trc {
            ffmpeg::color::TransferCharacteristic::SMPTE2084 => BaseTransfer::Pq,
            ffmpeg::color::TransferCharacteristic::ARIB_STD_B67 => BaseTransfer::Hlg,
            _ => BaseTransfer::Sdr,
        };
        if hdr_transfer == HdrTransfer::DolbyVision && base_transfer == BaseTransfer::Sdr {
            base_transfer = dovi_base.unwrap_or(BaseTransfer::Pq);
        }
        if hdr_transfer == HdrTransfer::Sdr {
            hdr_transfer = match base_transfer {
                BaseTransfer::Pq => HdrTransfer::Hdr10,
                BaseTransfer::Hlg => HdrTransfer::Hlg,
                BaseTransfer::Sdr => HdrTransfer::Sdr,
            };
        }
        let is_bt2020 = matches!(prim, ffmpeg::color::Primaries::BT2020)
            || matches!(
                space,
                ffmpeg::color::Space::BT2020NCL | ffmpeg::color::Space::BT2020CL
            )
            || base_transfer != BaseTransfer::Sdr;
        let tonemapper = acquire_tm(base_transfer != BaseTransfer::Sdr);

        Ok(Self {
            path: path.to_path_buf(),
            ictx,
            stream_index,
            decoder,
            hw_device_ctx,
            sw_frame: VideoFrame::empty(),
            sws: None,
            time_base,
            duration_ms,
            rotation_deg,
            hdr_transfer,
            base_transfer,
            is_bt2020,
            full_range,
            used_vaapi,
            tonemapper,
            last_scrub_seek: None,
        })
    }
}

/// Probe VA-API hardware decode context via FFmpeg `av_hwdevice_ctx_create`.
/// Returns an owned `AVBufferRef*` on success, or null + emits `video.vaapi_fallback_sw` WARN.
fn try_create_vaapi_device(path: &Path) -> *mut ffmpeg::ffi::AVBufferRef {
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
        hw_ctx
    } else {
        log_warn_event(
            event_code::VIDEO_VAAPI_FALLBACK_SW,
            path,
            &format!("VA-API unavailable (ffmpeg rc={ret}); falling back to CPU software decode"),
        );
        std::ptr::null_mut()
    }
}
