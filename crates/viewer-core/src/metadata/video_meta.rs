//! Video metadata probing via `ffmpeg-next` plus lightweight ISO BMFF atom scan for
//! QuickTime creation dates, GPS ISO-6709 coordinates, `DisplayMatrix` rotation, and
//! Dolby Vision/HDR base-layer transfer detection.

use std::path::Path;

use chrono::NaiveDateTime;
use ffmpeg_next as ffmpeg;

use crate::metadata::timestamp::parse_iso8601_datetime;
use crate::model::{BaseTransfer, HdrTransfer, normalize_rotation};

#[derive(Debug, Clone, Default)]
pub struct VideoMeta {
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub rotation_deg: u16,
    pub duration_ms: Option<u64>,
    pub fps: Option<f32>,
    pub video_codec: Option<String>,
    pub hdr_transfer: HdrTransfer,
    pub base_transfer: BaseTransfer,
    pub captured_local: Option<NaiveDateTime>,
    pub tz_offset_min: Option<i32>,
    pub gps_lat: Option<f64>,
    pub gps_lon: Option<f64>,
    pub camera_make: Option<String>,
    pub camera_model: Option<String>,
}

/// Extract clockwise rotation in `{0, 90, 180, 270}` from a video stream's `DISPLAYMATRIX` side data.
pub fn stream_display_rotation_cw(stream: &ffmpeg::format::stream::Stream<'_>) -> u16 {
    for sd in stream.side_data() {
        if sd.kind() == ffmpeg::packet::side_data::Type::DisplayMatrix && sd.data().len() >= 36 {
            // `av_display_rotation_get` returns counter-clockwise angle in degrees (or NaN).
            let angle_ccw = unsafe {
                ffmpeg::ffi::av_display_rotation_get(sd.data().as_ptr() as *const i32)
            };
            if angle_ccw.is_finite() {
                let cw = (-angle_ccw).round() as i32;
                return normalize_rotation(cw);
            }
        }
    }
    0
}

/// Probe metadata of an `.mp4` or `.mov` video file.
pub fn probe_video_metadata(path: &Path) -> VideoMeta {
    let mut meta = VideoMeta::default();
    let _ = ffmpeg::init();

    if let Ok(ictx) = ffmpeg::format::input(path) {
        let duration_us = ictx.duration();
        if duration_us > 0 {
            meta.duration_ms = Some((duration_us as u64) / 1000);
        }

        let container_meta = ictx.metadata();
        for key in [
            "com.apple.quicktime.creationdate",
            "creation_time",
            "date",
        ] {
            if let Some(val) = container_meta.get(key) {
                if let Some((dt, off)) = parse_iso8601_datetime(val) {
                    meta.captured_local = Some(dt);
                    meta.tz_offset_min = off;
                    break;
                }
            }
        }
        if meta.camera_make.is_none() {
            meta.camera_make = container_meta
                .get("com.apple.quicktime.make")
                .map(|s| s.to_string());
        }
        if meta.camera_model.is_none() {
            meta.camera_model = container_meta
                .get("com.apple.quicktime.model")
                .map(|s| s.to_string());
        }
        if meta.gps_lat.is_none() {
            for key in ["com.apple.quicktime.location.ISO6709", "location"] {
                if let Some(val) = container_meta.get(key) {
                    if let Some((lat, lon)) = parse_iso6709(val) {
                        meta.gps_lat = Some(lat);
                        meta.gps_lon = Some(lon);
                        break;
                    }
                }
            }
        }

        if let Some(stream) = ictx.streams().best(ffmpeg::media::Type::Video) {
            let params = stream.parameters();
            let mut trc_base = BaseTransfer::Sdr;
            if let Ok(dec) = ffmpeg::codec::context::Context::from_parameters(params) {
                if let Ok(video) = dec.decoder().video() {
                    let w = video.width();
                    let h = video.height();
                    if w > 0 && h > 0 {
                        meta.width = Some(w);
                        meta.height = Some(h);
                    }
                    let trc = video.color_transfer_characteristic();
                    trc_base = match trc {
                        ffmpeg::color::TransferCharacteristic::SMPTE2084 => BaseTransfer::Pq,
                        ffmpeg::color::TransferCharacteristic::ARIB_STD_B67 => BaseTransfer::Hlg,
                        _ => BaseTransfer::Sdr,
                    };
                }
            }

            meta.base_transfer = trc_base;
            meta.hdr_transfer = match trc_base {
                BaseTransfer::Pq => HdrTransfer::Hdr10,
                BaseTransfer::Hlg => HdrTransfer::Hlg,
                BaseTransfer::Sdr => HdrTransfer::Sdr,
            };

            // Extract container DisplayMatrix rotation (fixes sideways portrait Xiaomi/Fuji videos).
            let rot = stream_display_rotation_cw(&stream);
            meta.rotation_deg = rot;
            if rot % 180 == 90 {
                if let (Some(w), Some(h)) = (meta.width, meta.height) {
                    meta.width = Some(h);
                    meta.height = Some(w);
                }
            }

            let codec_id = stream.parameters().id();
            meta.video_codec = Some(friendly_codec_name(codec_id));

            let avg = stream.avg_frame_rate();
            if avg.denominator() > 0 && avg.numerator() > 0 {
                meta.fps = Some(avg.numerator() as f32 / avg.denominator() as f32);
            }

            if meta.captured_local.is_none() {
                if let Some(val) = stream.metadata().get("creation_time") {
                    if let Some((dt, off)) = parse_iso8601_datetime(val) {
                        meta.captured_local = Some(dt);
                        meta.tz_offset_min = off;
                    }
                }
            }

            // Detect Dolby Vision from stream side data (`AV_PKT_DATA_DOVI_CONF`).
            // Keep base_transfer accurately mapped to HLG (P8.4) vs PQ (P8.1/P5/P7)!
            for sd in stream.side_data() {
                if sd.kind() == ffmpeg::packet::side_data::Type::DOVI_CONF {
                    meta.hdr_transfer = HdrTransfer::DolbyVision;
                    if meta.base_transfer == BaseTransfer::Sdr {
                        meta.base_transfer = dovi_base_transfer_from_conf(sd.data());
                    }
                    break;
                }
            }
        }
    }

    if meta.hdr_transfer != HdrTransfer::DolbyVision && has_dovi_box_signature(path) {
        meta.hdr_transfer = HdrTransfer::DolbyVision;
    }

    meta
}

/// Infer base-layer transfer from `AVDOVIDecoderConfigurationRecord` bytes when FFmpeg stream
/// transfer metadata wasn't populated (`dv_bl_signal_compatibility_id` is in the low 4 bits of
/// byte 4 per Dolby Vision Streams within ISO BMFF spec: 4 = HLG, 1 = HDR10/PQ).
pub fn dovi_base_transfer_from_conf(data: &[u8]) -> BaseTransfer {
    if data.len() >= 5 {
        let compat = data[4] & 0x0F;
        if compat == 4 {
            return BaseTransfer::Hlg;
        }
        if compat == 1 || compat == 2 {
            return BaseTransfer::Pq;
        }
    }
    BaseTransfer::Pq
}

fn friendly_codec_name(id: ffmpeg::codec::Id) -> String {
    match id {
        ffmpeg::codec::Id::HEVC => "HEVC".to_string(),
        ffmpeg::codec::Id::H264 => "H.264".to_string(),
        ffmpeg::codec::Id::AV1 => "AV1".to_string(),
        ffmpeg::codec::Id::VP9 => "VP9".to_string(),
        ffmpeg::codec::Id::PRORES => "ProRes".to_string(),
        other => format!("{other:?}").to_ascii_uppercase(),
    }
}

/// Parse ISO-6709 location string like `"+29.5630+106.5516+300.000/"` or `"+47.3769+008.5417/"`.
pub fn parse_iso6709(raw: &str) -> Option<(f64, f64)> {
    let s = raw.trim().trim_end_matches('/');
    let mut parts: Vec<f64> = Vec::new();
    let mut start = None;
    for (i, ch) in s.char_indices() {
        if ch == '+' || ch == '-' {
            if let Some(st) = start {
                if let Ok(v) = s[st..i].parse::<f64>() {
                    parts.push(v);
                }
            }
            start = Some(i);
        }
    }
    if let Some(st) = start {
        if let Ok(v) = s[st..].parse::<f64>() {
            parts.push(v);
        }
    }
    if parts.len() >= 2 && (-90.0..=90.0).contains(&parts[0]) && (-180.0..=180.0).contains(&parts[1]) {
        Some((parts[0], parts[1]))
    } else {
        None
    }
}

/// Quick header scan (first 256 KiB) for Dolby Vision configuration boxes (`dvcC` / `dvvC`).
fn has_dovi_box_signature(path: &Path) -> bool {
    use std::io::Read;
    let Ok(mut f) = std::fs::File::open(path) else {
        return false;
    };
    let mut buf = vec![0u8; 256 * 1024];
    let Ok(n) = f.read(&mut buf) else {
        return false;
    };
    let slice = &buf[..n];
    slice.windows(4).any(|w| w == b"dvcC" || w == b"dvvC")
}
