//! Video demux/decode pipeline using `ffmpeg-next`:
//! - Real VA-API hardware decode (`hw_device_ctx` + `get_format` + `av_hwframe_transfer_data`)
//!   with clean multi-threaded software fallback and `video.vaapi_fallback_sw` WARN.
//! - Stream `DISPLAYMATRIX` rotation so portrait Xiaomi/Fuji videos play and thumbnail upright.
//! - Accurate Dolby Vision P8.4 / HLG / HDR10 -> sRGB tone-mapping directly from YUV planes via
//!   `libplacebo` (with BT.2020->BT.709 CPU fallback) and reused `SwsContext` for SDR.

pub mod audio;
pub mod placebo;

use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use ffmpeg_next as ffmpeg;
use ffmpeg_next::format::{Pixel, Sample, input, sample};
use ffmpeg_next::media::Type;
use ffmpeg_next::software::resampling::context::Context as SwrContext;
use ffmpeg_next::software::scaling::{context::Context as SwsContext, flag::Flags};
use ffmpeg_next::util::frame::audio::Audio as AudioFrame;
use ffmpeg_next::util::frame::video::Video as VideoFrame;

use crate::decode::orient::rotate_cw_owned;
use crate::logging::{event_code, log_warn_event};
use crate::metadata::video_meta::{dovi_base_transfer_from_conf, stream_display_rotation_cw};
use crate::model::{BaseTransfer, DecodedImage, HdrTransfer};
use crate::video::audio::AudioSink;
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
/// Maximum long edge for interactive video playback frames (cuts 4K transfer 33 MB -> 8 MB).
pub const VIDEO_PLAYBACK_MAX_EDGE: u32 = 1920;

/// Compute upright output dimensions `(dst_w, dst_h)` and pre-rotation scaler dimensions
/// `(sws_w, sws_h)` capped at `max_edge` on the long side.
pub fn compute_scaled_upright_dims(
    src_w: u32,
    src_h: u32,
    rotation_deg: u16,
    max_edge: u32,
) -> (u32, u32, u32, u32) {
    let swapped = rotation_deg % 180 == 90;
    let (raw_up_w, raw_up_h) = if swapped {
        (src_h, src_w)
    } else {
        (src_w, src_h)
    };
    let long = raw_up_w.max(raw_up_h);
    let (up_w, up_h) = if max_edge > 0 && long > max_edge {
        let scale = max_edge as f32 / long as f32;
        let round_even = |v: f32| -> u32 {
            let r = v.round().max(2.0) as u32;
            (r & !1).max(2)
        };
        if raw_up_w >= raw_up_h {
            (
                max_edge.max(2),
                round_even(raw_up_h as f32 * scale),
            )
        } else {
            (
                round_even(raw_up_w as f32 * scale),
                max_edge.max(2),
            )
        }
    } else {
        (raw_up_w.max(1), raw_up_h.max(1))
    };
    let (sws_w, sws_h) = if swapped {
        (up_h, up_w)
    } else {
        (up_w, up_h)
    };
    (up_w, up_h, sws_w, sws_h)
}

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

/// Stateful video decoder for interactive playback, audio decoding, and throttled keyframe scrubbing.
pub struct VideoDecoder {
    path: std::path::PathBuf,
    ictx: ffmpeg::format::context::Input,
    stream_index: usize,
    decoder: ffmpeg::decoder::Video,
    hw_device_ctx: *mut ffmpeg::ffi::AVBufferRef,
    sw_frame: VideoFrame,
    sws: Option<(SwsContext, Pixel, u32, u32, u32, u32, bool, bool)>,
    time_base: ffmpeg::Rational,
    duration_ms: u64,
    rotation_deg: u16,
    max_edge: u32,
    hdr_transfer: HdrTransfer,
    base_transfer: BaseTransfer,
    is_bt2020: bool,
    full_range: bool,
    used_vaapi: bool,
    tonemapper: Option<PlToneMapper>,
    use_shared_tonemapper: bool,
    last_scrub_seek: Option<Instant>,
    audio_stream_index: Option<usize>,
    audio_decoder: Option<ffmpeg::decoder::Audio>,
    audio_resampler: Option<SwrContext>,
    audio_out_rate: u32,
    audio_out_channels: u16,
    audio_out_layout: ffmpeg::ChannelLayout,
    audio_frame: AudioFrame,
    audio_pcm_buf: Vec<f32>,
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
        Self::open_internal(path, VIDEO_PLAYBACK_MAX_EDGE, None, false)
    }

    /// Open a video decoder configured for real-time playback with audio decoding/resampling
    /// targeting `(audio_rate, audio_channels)` interleaved `f32` PCM.
    pub fn open_for_playback(
        path: &Path,
        audio_rate: u32,
        audio_channels: u16,
    ) -> Result<Self, VideoError> {
        Self::open_internal(
            path,
            VIDEO_PLAYBACK_MAX_EDGE,
            Some((audio_rate.max(8_000), audio_channels.clamp(1, 2))),
            false,
        )
    }

    fn open_internal(
        path: &Path,
        max_edge: u32,
        audio_cfg: Option<(u32, u16)>,
        use_shared_tonemapper: bool,
    ) -> Result<Self, VideoError> {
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

        let is_bt2020 = matches!(prim, ffmpeg::color::Primaries::BT2020)
            || matches!(
                space,
                ffmpeg::color::Space::BT2020NCL | ffmpeg::color::Space::BT2020CL
            )
            || base_transfer != BaseTransfer::Sdr;

        let tonemapper = if base_transfer != BaseTransfer::Sdr && !use_shared_tonemapper {
            PlToneMapper::try_new()
        } else {
            None
        };

        // Optional audio decoder + resampler for interactive playback.
        let mut audio_stream_index = None;
        let mut audio_decoder = None;
        let mut audio_resampler = None;
        let (audio_out_rate, audio_out_channels) = audio_cfg.unwrap_or((48_000, 2));
        let audio_out_layout = if audio_out_channels <= 1 {
            ffmpeg::ChannelLayout::MONO
        } else {
            ffmpeg::ChannelLayout::STEREO
        };

        if audio_cfg.is_some() {
            if let Some(a_stream) = ictx.streams().best(Type::Audio) {
                let a_idx = a_stream.index();
                if let Ok(a_ctx) =
                    ffmpeg::codec::context::Context::from_parameters(a_stream.parameters())
                {
                    if let Ok(a_dec) = a_ctx.decoder().audio() {
                        let mut src_layout = a_dec.channel_layout();
                        if src_layout.is_empty() {
                            src_layout = if a_dec.channels() <= 1 {
                                ffmpeg::ChannelLayout::MONO
                            } else {
                                ffmpeg::ChannelLayout::STEREO
                            };
                        }
                        match SwrContext::get(
                            a_dec.format(),
                            src_layout,
                            a_dec.rate().max(8_000),
                            Sample::F32(sample::Type::Packed),
                            audio_out_layout,
                            audio_out_rate,
                        ) {
                            Ok(swr) => {
                                audio_stream_index = Some(a_idx);
                                audio_decoder = Some(a_dec);
                                audio_resampler = Some(swr);
                            }
                            Err(e) => {
                                tracing::warn!(path = %path.display(), error = %e, "audio resampler init failed");
                            }
                        }
                    }
                }
            }
        }

        if audio_cfg.is_some() {
            tracing::info!(
                path = %path.display(),
                backend = if used_vaapi { "vaapi" } else { "software" },
                ?hdr_transfer,
                ?base_transfer,
                is_bt2020,
                full_range,
                rotation_deg,
                max_edge,
                has_audio = audio_decoder.is_some(),
                open_ms = open_start.elapsed().as_millis() as u64,
                "video decoder opened"
            );
        }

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
            max_edge,
            hdr_transfer,
            base_transfer,
            is_bt2020,
            full_range,
            used_vaapi,
            tonemapper,
            use_shared_tonemapper,
            last_scrub_seek: None,
            audio_stream_index,
            audio_decoder,
            audio_resampler,
            audio_out_rate,
            audio_out_channels,
            audio_out_layout,
            audio_frame: AudioFrame::empty(),
            audio_pcm_buf: Vec::new(),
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

    pub fn has_audio(&self) -> bool {
        self.audio_decoder.is_some()
    }

    fn frame_pts_ms(&self, frame: &VideoFrame) -> u64 {
        frame
            .timestamp()
            .map(|pts| {
                let num = self.time_base.numerator() as f64;
                let den = self.time_base.denominator().max(1) as f64;
                ((pts as f64 * num / den) * 1000.0).max(0.0) as u64
            })
            .unwrap_or(0)
    }

    fn decode_audio_packet(&mut self, packet: &ffmpeg::Packet, sink: &AudioSink) {
        let (Some(a_dec), Some(swr)) = (self.audio_decoder.as_mut(), self.audio_resampler.as_mut())
        else {
            return;
        };
        if a_dec.send_packet(packet).is_err() {
            return;
        }
        while a_dec.receive_frame(&mut self.audio_frame).is_ok() {
            // Let FFmpeg allocate the exact output frame sample count for any sample-rate ratio.
            let mut out = AudioFrame::empty();
            out.set_format(Sample::F32(sample::Type::Packed));
            out.set_channel_layout(self.audio_out_layout);
            unsafe {
                (*out.as_mut_ptr()).sample_rate = self.audio_out_rate as i32;
            }
            let rc = unsafe {
                ffmpeg::ffi::swr_convert_frame(
                    swr.as_mut_ptr(),
                    out.as_mut_ptr(),
                    self.audio_frame.as_ptr(),
                )
            };
            if rc < 0 || out.samples() == 0 {
                continue;
            }
            let sample_count = out.samples() * (self.audio_out_channels as usize);
            let byte_len = sample_count * 4;
            let raw = out.data(0);
            if raw.len() < byte_len {
                continue;
            }
            self.audio_pcm_buf.clear();
            self.audio_pcm_buf.reserve(sample_count);
            for chunk in raw[..byte_len].chunks_exact(4) {
                self.audio_pcm_buf
                    .push(f32::from_ne_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
            }
            sink.push_samples(&self.audio_pcm_buf);
        }
    }

    /// Decode the next available video frame sequentially without frame dropping or audio output.
    pub fn next_frame(&mut self) -> Result<Option<DecodedVideoFrame>, VideoError> {
        self.next_frame_paced(None, 0, None)
            .map(|opt| opt.map(|(f, _)| f))
    }

    /// Decode the next displayable video frame while optionally pumping audio packets into
    /// `audio_sink` and skipping expensive GPU/CPU frame conversions for frames earlier than
    /// `drop_before_pts_ms` (capped at `max_drops` consecutive dropped frames).
    pub fn next_frame_paced(
        &mut self,
        drop_before_pts_ms: Option<u64>,
        max_drops: u32,
        audio_sink: Option<&AudioSink>,
    ) -> Result<Option<(DecodedVideoFrame, u32)>, VideoError> {
        let mut decoded = VideoFrame::empty();
        let mut dropped = 0u32;

        loop {
            if self.decoder.receive_frame(&mut decoded).is_ok() {
                let pts_ms = self.frame_pts_ms(&decoded);
                if drop_before_pts_ms.is_some_and(|cut| pts_ms < cut) && dropped < max_drops {
                    dropped += 1;
                    continue;
                }
                return Ok(Some((self.convert_frame(&decoded)?, dropped)));
            }

            let mut got_video_packet = false;
            let mut next_pkt: Option<(usize, ffmpeg::Packet)> = None;
            for (stream, packet) in self.ictx.packets() {
                let idx = stream.index();
                if idx == self.stream_index || self.audio_stream_index == Some(idx) {
                    next_pkt = Some((idx, packet));
                    break;
                }
            }
            let Some((idx, packet)) = next_pkt else {
                break;
            };
            if self.audio_stream_index == Some(idx) {
                if let Some(sink) = audio_sink {
                    self.decode_audio_packet(&packet, sink);
                }
                continue;
            }
            if idx == self.stream_index {
                got_video_packet = true;
                if self.decoder.send_packet(&packet).is_err() {
                    continue;
                }
            }
            if !got_video_packet {
                break;
            }
        }

        let _ = self.decoder.send_eof();
        while self.decoder.receive_frame(&mut decoded).is_ok() {
            let pts_ms = self.frame_pts_ms(&decoded);
            if drop_before_pts_ms.is_some_and(|cut| pts_ms < cut) && dropped < max_drops {
                dropped += 1;
                continue;
            }
            return Ok(Some((self.convert_frame(&decoded)?, dropped)));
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
        if let Some(ref mut a_dec) = self.audio_decoder {
            a_dec.flush();
        }
        self.next_frame()
    }

    fn convert_frame(&mut self, frame: &VideoFrame) -> Result<DecodedVideoFrame, VideoError> {
        let pts_ms = self.frame_pts_ms(frame);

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
        let (dst_w, dst_h, sws_w, sws_h) =
            compute_scaled_upright_dims(w, h, self.rotation_deg, self.max_edge);

        // Fast & color-accurate path for HDR/HLG/Dolby Vision: send planar/semi-planar YUV
        // directly to libplacebo on GPU for single-pass tone-map + downscale + rotation!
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
            if let Some((yuv_fmt, num_planes)) = yuv_opt {
                let p0 = cpu_frame.data(0);
                let s0 = cpu_frame.stride(0);
                let p1 = cpu_frame.data(1);
                let s1 = cpu_frame.stride(1);
                let p2 = if num_planes == 3 {
                    Some((cpu_frame.data(2), cpu_frame.stride(2)))
                } else {
                    None
                };
                if self.use_shared_tonemapper {
                    final_rgba_opt = with_shared_tonemapper(|tm| {
                        tm.tonemap_yuv(
                            yuv_fmt,
                            w,
                            h,
                            p0,
                            s0,
                            p1,
                            s1,
                            p2,
                            dst_w,
                            dst_h,
                            self.rotation_deg,
                            self.base_transfer,
                            is_full_range,
                            self.is_bt2020,
                        )
                    })
                    .flatten();
                } else if let Some(tm) = self.tonemapper.as_mut() {
                    final_rgba_opt = tm.tonemap_yuv(
                        yuv_fmt,
                        w,
                        h,
                        p0,
                        s0,
                        p1,
                        s1,
                        p2,
                        dst_w,
                        dst_h,
                        self.rotation_deg,
                        self.base_transfer,
                        is_full_range,
                        self.is_bt2020,
                    );
                }
            }
        }

        let color_space = if self.hdr_transfer == HdrTransfer::Sdr {
            "sRGB".to_string()
        } else {
            format!("{} -> sRGB", self.hdr_transfer.label())
        };

        let upright = if let Some(gpu_rgba) = final_rgba_opt {
            // Already downscaled and rotated upright on GPU — zero CPU rotation copy!
            DecodedImage::from_rgba_vec(dst_w, dst_h, gpu_rgba, color_space, false)
        } else {
            // Reuse SwsContext across frames and downscale directly to <= max_edge during YUV->RGBA.
            let need_new_sws = !matches!(
                self.sws,
                Some((_, pf, pw, ph, pdw, pdh, p2020, pfull))
                if pf == fmt
                    && pw == w
                    && ph == h
                    && pdw == sws_w
                    && pdh == sws_h
                    && p2020 == self.is_bt2020
                    && pfull == is_full_range
            );
            if need_new_sws {
                let mut sws = SwsContext::get(
                    fmt,
                    w,
                    h,
                    Pixel::RGBA,
                    sws_w,
                    sws_h,
                    Flags::FAST_BILINEAR,
                )?;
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
                self.sws = Some((
                    sws,
                    fmt,
                    w,
                    h,
                    sws_w,
                    sws_h,
                    self.is_bt2020,
                    is_full_range,
                ));
            }
            let (sws, ..) = self.sws.as_mut().unwrap();
            let mut rgba_frame = VideoFrame::empty();
            sws.run(cpu_frame, &mut rgba_frame)?;

            let stride = rgba_frame.stride(0);
            let data = rgba_frame.data(0);
            let row_bytes = (sws_w as usize) * 4;
            let mut tight = vec![0u8; row_bytes * (sws_h as usize)];
            for y in 0..sws_h as usize {
                let src_start = y * stride;
                let dst_start = y * row_bytes;
                tight[dst_start..dst_start + row_bytes]
                    .copy_from_slice(&data[src_start..src_start + row_bytes]);
            }

            let final_rgba = if self.base_transfer != BaseTransfer::Sdr {
                if self.use_shared_tonemapper {
                    with_shared_tonemapper(|tm| {
                        tm.tonemap_rgba8(&tight, sws_w, sws_h, self.base_transfer, self.is_bt2020)
                    })
                    .unwrap_or_else(|| {
                        tonemap_cpu_fallback(&tight, self.base_transfer, self.is_bt2020)
                    })
                } else if let Some(ref mut tm) = self.tonemapper {
                    tm.tonemap_rgba8(&tight, sws_w, sws_h, self.base_transfer, self.is_bt2020)
                } else {
                    tonemap_cpu_fallback(&tight, self.base_transfer, self.is_bt2020)
                }
            } else {
                tight
            };

            let image = DecodedImage::from_rgba_vec(sws_w, sws_h, final_rgba, color_space, false);
            rotate_cw_owned(image, self.rotation_deg)
        };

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

/// Extract the first keyframe of a video capped at `VIDEO_PLAYBACK_MAX_EDGE`.
pub fn extract_first_keyframe(path: &Path) -> Result<DecodedImage, VideoError> {
    extract_first_keyframe_scaled(path, VIDEO_PLAYBACK_MAX_EDGE)
}

enum SharedToneMapper {
    Uninitialized,
    Ready(PlToneMapper),
    Unavailable,
}

fn shared_tonemapper() -> &'static Mutex<SharedToneMapper> {
    static SHARED_TM: OnceLock<Mutex<SharedToneMapper>> = OnceLock::new();
    SHARED_TM.get_or_init(|| Mutex::new(SharedToneMapper::Uninitialized))
}

/// Borrow the process-wide `libplacebo` Vulkan tone-mapper solely for the duration of `f`.
/// Concurrent HDR thumbnail workers decode FFmpeg frames in parallel and serialize only the
/// brief tone-map pass, so a second worker never silently downgrades to the naive CPU fallback.
fn with_shared_tonemapper<R>(f: impl FnOnce(&mut PlToneMapper) -> R) -> Option<R> {
    let mut guard = shared_tonemapper()
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    if matches!(*guard, SharedToneMapper::Uninitialized) {
        *guard = match PlToneMapper::try_new() {
            Some(tm) => SharedToneMapper::Ready(tm),
            None => SharedToneMapper::Unavailable,
        };
    }
    match &mut *guard {
        SharedToneMapper::Ready(tm) => Some(f(tm)),
        SharedToneMapper::Unavailable | SharedToneMapper::Uninitialized => None,
    }
}

/// Drop the cached process-wide `libplacebo` Vulkan tone-mapper so GPU/GTT memory is returned
/// when idle or on memory-trim requests. It is recreated lazily if another HDR thumbnail is needed.
pub fn release_cached_tonemapper() {
    let mut guard = shared_tonemapper()
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    *guard = SharedToneMapper::Uninitialized;
}

/// Extract the first keyframe of a video scaled down directly to `max_edge`,
/// sharing a single Mutex-protected `PlToneMapper` across decode workers to avoid
/// per-thread Vulkan contexts while guaranteeing consistent HDR tone-mapping under concurrency.
pub fn extract_first_keyframe_scaled(
    path: &Path,
    max_edge: u32,
) -> Result<DecodedImage, VideoError> {
    let mut dec = VideoDecoder::open_internal(path, max_edge, None, true)?;
    dec.next_frame()?
        .map(|f| f.image)
        .ok_or_else(|| VideoError::NoFrame(path.display().to_string()))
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
