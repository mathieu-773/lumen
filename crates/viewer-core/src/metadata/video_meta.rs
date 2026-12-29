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
            meta.camera_make = lookup_meta_ci(
                &container_meta,
                &[
                    "com.apple.quicktime.make",
                    "com.android.manufacturer",
                    "com.xiaomi.make",
                    "make",
                    "manufacturer",
                ],
            );
        }
        if meta.camera_model.is_none() {
            meta.camera_model = lookup_meta_ci(
                &container_meta,
                &[
                    "com.apple.quicktime.model",
                    "com.xiaomi.product.marketname",
                    "com.xiaomi.model",
                    "com.android.model",
                    "model",
                ],
            );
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

            let stream_meta = stream.metadata();
            if meta.camera_make.is_none() {
                meta.camera_make = lookup_meta_ci(
                    &stream_meta,
                    &[
                        "com.apple.quicktime.make",
                        "com.android.manufacturer",
                        "com.xiaomi.make",
                        "make",
                        "manufacturer",
                    ],
                );
            }
            if meta.camera_model.is_none() {
                meta.camera_model = lookup_meta_ci(
                    &stream_meta,
                    &[
                        "com.apple.quicktime.model",
                        "com.xiaomi.product.marketname",
                        "com.xiaomi.model",
                        "com.android.model",
                        "model",
                    ],
                );
            }

            if meta.captured_local.is_none() {
                if let Some(val) = stream_meta.get("creation_time") {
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

    if meta.camera_make.is_none() || meta.camera_model.is_none() {
        let (atom_make, atom_model) = scan_mp4_camera_atoms(path);
        if meta.camera_make.is_none() {
            meta.camera_make = atom_make;
        }
        if meta.camera_model.is_none() {
            meta.camera_model = atom_model;
        }
    }

    if meta.hdr_transfer != HdrTransfer::DolbyVision && has_dovi_box_signature(path) {
        meta.hdr_transfer = HdrTransfer::DolbyVision;
    }

    meta
}

fn lookup_meta_ci(dict: &ffmpeg::DictionaryRef<'_>, keys: &[&str]) -> Option<String> {
    for want in keys {
        for (k, v) in dict.iter() {
            if k.eq_ignore_ascii_case(want) {
                let trimmed = v.trim();
                if !trimmed.is_empty() {
                    return Some(trimmed.to_string());
                }
            }
        }
    }
    None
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

/// Scan the first and last 256 KiB of an MP4/MOV file for Android/Xiaomi/QuickTime camera metadata
/// boxes (`moov`/`meta`/`udta` often sit at the tail of phone-recorded videos).
fn scan_mp4_camera_atoms(path: &Path) -> (Option<String>, Option<String>) {
    use std::io::{Read, Seek, SeekFrom};
    const CHUNK: usize = 256 * 1024;
    let Ok(mut f) = std::fs::File::open(path) else {
        return (None, None);
    };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0) as usize;
    let mut slices: Vec<Vec<u8>> = Vec::with_capacity(2);
    let mut head = vec![0u8; len.min(CHUNK)];
    if let Ok(n) = f.read(&mut head) {
        head.truncate(n);
        slices.push(head);
    }
    if len > CHUNK {
        let start = len.saturating_sub(CHUNK);
        if f.seek(SeekFrom::Start(start as u64)).is_ok() {
            let mut tail = vec![0u8; len - start];
            if let Ok(n) = f.read(&mut tail) {
                tail.truncate(n);
                slices.push(tail);
            }
        }
    }

    let mut make: Option<String> = None;
    let mut model: Option<String> = None;
    for buf in &slices {
        if make.is_none() {
            make = extract_mdta_value(buf, b"com.android.manufacturer")
                .or_else(|| extract_mdta_value(buf, b"com.apple.quicktime.make"))
                .or_else(|| extract_mdta_value(buf, b"com.xiaomi.make"))
                .or_else(|| extract_udta_text(buf, b"\xa9mak"));
        }
        if model.is_none() {
            model = extract_mdta_value(buf, b"com.xiaomi.product.marketname")
                .or_else(|| extract_mdta_value(buf, b"com.apple.quicktime.model"))
                .or_else(|| extract_mdta_value(buf, b"com.android.model"))
                .or_else(|| extract_udta_text(buf, b"\xa9mod"));
        }
    }
    (make, model)
}

/// Extract a printable ASCII value stored inside an ISO BMFF `mdta` `meta` atom:
/// locates `keys` entry index (1-based) and reads the matching `ilst` item's `data` payload.
fn extract_mdta_value(buf: &[u8], key: &[u8]) -> Option<String> {
    let keys_pos = buf.windows(4).position(|w| w == b"keys")?;
    if keys_pos < 4 || keys_pos + 12 > buf.len() {
        return None;
    }
    let keys_size = u32::from_be_bytes(buf[keys_pos - 4..keys_pos].try_into().ok()?) as usize;
    let keys_end = (keys_pos - 4).saturating_add(keys_size).min(buf.len());
    let entry_count = u32::from_be_bytes(buf[keys_pos + 8..keys_pos + 12].try_into().ok()?) as usize;
    let mut cur = keys_pos + 12;
    let mut target_idx: Option<u32> = None;
    for idx in 1..=entry_count {
        if cur + 8 > keys_end {
            break;
        }
        let esz = u32::from_be_bytes(buf[cur..cur + 4].try_into().ok()?) as usize;
        if esz < 8 || cur + esz > keys_end {
            break;
        }
        let name = &buf[cur + 8..cur + esz];
        if name == key {
            target_idx = Some(idx as u32);
            break;
        }
        cur += esz;
    }
    let idx = target_idx?;
    let ilst_pos = buf[keys_end..]
        .windows(4)
        .position(|w| w == b"ilst")
        .map(|p| keys_end + p)?;
    if ilst_pos < 4 {
        return None;
    }
    let ilst_size = u32::from_be_bytes(buf[ilst_pos - 4..ilst_pos].try_into().ok()?) as usize;
    let ilst_end = (ilst_pos - 4).saturating_add(ilst_size).min(buf.len());
    let mut p = ilst_pos + 4;
    let target_bytes = idx.to_be_bytes();
    while p + 8 <= ilst_end {
        let isz = u32::from_be_bytes(buf[p..p + 4].try_into().ok()?) as usize;
        if isz < 8 || p + isz > ilst_end {
            break;
        }
        if &buf[p + 4..p + 8] == &target_bytes {
            return extract_data_box_ascii(&buf[p + 8..p + isz]);
        }
        p += isz;
    }
    None
}

fn extract_udta_text(buf: &[u8], tag: &[u8; 4]) -> Option<String> {
    let pos = buf.windows(4).position(|w| w == tag)?;
    if pos < 4 {
        return None;
    }
    let sz = u32::from_be_bytes(buf[pos - 4..pos].try_into().ok()?) as usize;
    let end = (pos - 4).saturating_add(sz).min(buf.len());
    if pos + 4 >= end {
        return None;
    }
    extract_data_box_ascii(&buf[pos + 4..end]).or_else(|| {
        // Classic QuickTime `©nam`/`©mak`/`©mod`: u16 len + u16 lang + text
        if pos + 8 <= end {
            let slen = u16::from_be_bytes(buf[pos + 4..pos + 6].try_into().ok()?) as usize;
            if pos + 8 + slen <= end {
                let s = std::str::from_utf8(&buf[pos + 8..pos + 8 + slen]).ok()?.trim();
                if !s.is_empty() && s.bytes().all(|b| (0x20..=0x7E).contains(&b)) {
                    return Some(s.to_string());
                }
            }
        }
        None
    })
}

fn extract_data_box_ascii(slice: &[u8]) -> Option<String> {
    let dpos = slice.windows(4).position(|w| w == b"data")?;
    if dpos < 4 || dpos + 12 > slice.len() {
        return None;
    }
    let dsz = u32::from_be_bytes(slice[dpos - 4..dpos].try_into().ok()?) as usize;
    let dend = (dpos - 4).saturating_add(dsz).min(slice.len());
    let payload = &slice[dpos + 12..dend];
    let s = std::str::from_utf8(payload).ok()?.trim().trim_end_matches('\0');
    if !s.is_empty() && s.bytes().all(|b| (0x20..=0x7E).contains(&b)) {
        Some(s.to_string())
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
