//! Resilient EXIF parser with Xiaomi 15 HEIC shifted-offset TIFF magic-byte fallback.

use std::fs::File;
use std::io::{BufReader, Cursor, Read};
use std::path::Path;

use chrono::NaiveDateTime;
use exif::{In, Rational, Tag, Value};
use libheif_rs::{HeifContext, ItemId};

use crate::logging::{event_code, log_warn_event};
use crate::metadata::timestamp::{parse_exif_datetime, parse_offset_minutes};

#[derive(Debug, Clone, Default)]
pub struct ParsedExif {
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub heic_dims_verified: bool,
    pub camera_make: Option<String>,
    pub camera_model: Option<String>,
    pub focal_length_mm: Option<f32>,
    pub aperture_f: Option<f32>,
    pub shutter_speed: Option<String>,
    pub iso: Option<u32>,
    pub orientation: Option<u16>,
    pub gps_lat: Option<f64>,
    pub gps_lon: Option<f64>,
    pub captured_local: Option<NaiveDateTime>,
    pub tz_offset_min: Option<i32>,
}

const TIFF_LE: [u8; 4] = [0x49, 0x49, 0x2A, 0x00]; // "II*\0"
const TIFF_BE: [u8; 4] = [0x4D, 0x4D, 0x00, 0x2A]; // "MM\0*"

/// Parse EXIF from any still image file. Dispatches HEIC/HEIF/AVIF through the ISO/IEC 23008-12
/// two-tier offset + magic-byte scanner; other formats go through `kamadak-exif`.
pub fn parse_image_exif(path: &Path) -> ParsedExif {
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    if matches!(ext.as_str(), "heic" | "heif" | "avif") {
        let (raw_exif, dims) = extract_heif_info(path);
        let mut parsed = if let Some(raw) = raw_exif {
            parse_heif_exif_payload(path, &raw)
        } else if let Ok(bytes) = std::fs::read(path) {
            if find_tiff_magic(&bytes).is_some() {
                parse_heif_exif_payload(path, &bytes)
            } else {
                ParsedExif::default()
            }
        } else {
            ParsedExif::default()
        };
        // Prefer libheif's post-`irot` display dimensions so Xiaomi HEICs never stay NULL
        // and iPhone portrait HEICs report upright dimensions.
        if let Some((w, h)) = dims {
            if w > 0 && h > 0 {
                parsed.width = Some(w);
                parsed.height = Some(h);
                parsed.heic_dims_verified = true;
            }
        }
        return parsed;
    }

    let Ok(file) = File::open(path) else {
        return ParsedExif::default();
    };
    let mut reader = BufReader::new(file);
    match exif::Reader::new().read_from_container(&mut reader) {
        Ok(exif) => extract_fields_from_exif(&exif),
        Err(_) => {
            // For JPEG files with non-standard APP1 framing, fall back to raw TIFF magic scan.
            if matches!(ext.as_str(), "jpg" | "jpeg") {
                if let Ok(bytes) = std::fs::read(path) {
                    if let Some(parsed) = try_parse_tiff_magic_fallback(path, &bytes) {
                        return parsed;
                    }
                }
            }
            ParsedExif::default()
        }
    }
}

/// Two-tier parser for ISO/IEC 23008-12 HEIF `Exif` box payloads (Xiaomi 15 resilient).
///
/// 1. Reads the 4-byte `exif_tiff_header_offset` prefix per ISO/IEC 23008-12 and tries standard
///    TIFF/EXIF parsing via `kamadak-exif`.
/// 2. If header validation fails, scans the raw payload for TIFF magic bytes (`II*\0` or `MM\0*`),
///    parses from the discovered offset, and emits `WARN` with `exif.xiaomi_offset_fallback`.
pub fn parse_heif_exif_payload(file_path: &Path, payload: &[u8]) -> ParsedExif {
    if payload.len() >= 8 {
        let offset_prefix =
            u32::from_be_bytes([payload[0], payload[1], payload[2], payload[3]]) as usize;
        let tiff_start = 4usize.saturating_add(offset_prefix);
        if tiff_start < payload.len() {
            let slice = &payload[tiff_start..];
            if let Ok(exif) = exif::Reader::new().read_raw(slice.to_vec()) {
                return extract_fields_from_exif(&exif);
            }
        }
    }

    // Also try treating payload directly as raw TIFF (some encoders omit the 4-byte prefix).
    if payload.len() >= 4 && (payload[0..4] == TIFF_LE || payload[0..4] == TIFF_BE) {
        if let Ok(exif) = exif::Reader::new().read_raw(payload.to_vec()) {
            log_warn_event(
                event_code::EXIF_XIAOMI_OFFSET_FALLBACK,
                file_path,
                "HEIF Exif box lacked 4-byte ISO offset prefix; parsed raw TIFF from byte 0",
            );
            return extract_fields_from_exif(&exif);
        }
    }

    // Tier 2: scan raw Exif payload for TIFF magic bytes (`II*\0` / `MM\0*`).
    if let Some(parsed) = try_parse_tiff_magic_fallback(file_path, payload) {
        return parsed;
    }

    ParsedExif::default()
}

/// Scan `payload` for TIFF magic bytes and attempt parsing from every candidate offset.
fn try_parse_tiff_magic_fallback(file_path: &Path, payload: &[u8]) -> Option<ParsedExif> {
    let mut start = 0usize;
    while start + 8 <= payload.len() {
        let rel = find_tiff_magic(&payload[start..])?;
        let pos = start + rel;
        let candidate = &payload[pos..];
        if let Ok(exif) = exif::Reader::new().read_raw(candidate.to_vec()) {
            log_warn_event(
                event_code::EXIF_XIAOMI_OFFSET_FALLBACK,
                file_path,
                &format!(
                    "standard HEIF EXIF offset failed; recovered via TIFF magic-byte scan at offset {pos}"
                ),
            );
            return Some(extract_fields_from_exif(&exif));
        }
        start = pos + 4;
    }
    None
}

/// Find the first offset of `II*\0` or `MM\0*` in `data`.
pub fn find_tiff_magic(data: &[u8]) -> Option<usize> {
    if data.len() < 4 {
        return None;
    }
    for i in 0..=data.len() - 4 {
        let w = &data[i..i + 4];
        if w == TIFF_LE || w == TIFF_BE {
            return Some(i);
        }
    }
    None
}

/// Extract raw `Exif` metadata block bytes AND upright display `(width, height)` in a single
/// `HeifContext` open via `libheif-rs`.
pub fn extract_heif_info(path: &Path) -> (Option<Vec<u8>>, Option<(u32, u32)>) {
    let Some(path_str) = path.to_str() else {
        return (None, None);
    };
    let Ok(ctx) = HeifContext::read_from_file(path_str) else {
        return (None, None);
    };
    let Ok(handle) = ctx.primary_image_handle() else {
        return (None, None);
    };
    let w = handle.width();
    let h = handle.height();
    let dims = (w > 0 && h > 0).then_some((w, h));
    let mut ids: [ItemId; 8] = [0; 8];
    let count = handle.metadata_block_ids(&mut ids, b"Exif");
    let exif_bytes = if count == 0 {
        None
    } else {
        handle.metadata(ids[0]).ok()
    };
    (exif_bytes, dims)
}

/// Extract the embedded JPEG thumbnail bytes AND IFD0 Orientation tag from APP1 in a single read.
pub fn extract_jpeg_embedded_thumbnail(path: &Path) -> Option<(Vec<u8>, Option<u16>)> {
    let mut bytes = Vec::new();
    File::open(path).ok()?.read_to_end(&mut bytes).ok()?;
    // Find APP1 Exif segment (`FF E1 <len> "Exif\0\0" <tiff>`)
    let mut pos = 2usize; // skip SOI
    if bytes.len() < 4 || bytes[0] != 0xFF || bytes[1] != 0xD8 {
        return None;
    }
    while pos + 4 <= bytes.len() {
        if bytes[pos] != 0xFF {
            pos += 1;
            continue;
        }
        let marker = bytes[pos + 1];
        if marker == 0xDA || marker == 0xD9 {
            break;
        }
        if marker == 0xFF || marker == 0x00 || (0xD0..=0xD8).contains(&marker) {
            pos += 2;
            continue;
        }
        let seg_len = u16::from_be_bytes([bytes[pos + 2], bytes[pos + 3]]) as usize;
        let seg_start = pos + 4;
        let seg_end = pos + 2 + seg_len;
        if seg_end > bytes.len() {
            break;
        }
        if marker == 0xE1 && seg_len >= 8 && &bytes[seg_start..seg_start + 6] == b"Exif\0\0" {
            let tiff = &bytes[seg_start + 6..seg_end];
            if let Some(thumb) = extract_ifd1_jpeg_from_tiff(tiff) {
                return Some(thumb);
            }
        }
        pos = seg_end;
    }
    None
}

/// Extract embedded IFD1 JPEG thumbnail + IFD0 Orientation from a HEIF `Exif` metadata payload
/// (e.g. Xiaomi 15 stores a `320×240` / `240×320` JPEG thumbnail inside `Exif` instead of a `thmb` box).
pub fn extract_ifd1_jpeg_from_heif_exif(raw: &[u8]) -> Option<(Vec<u8>, Option<u16>)> {
    // 1. Standard ISO/IEC 23008-12 4-byte offset prefix.
    if raw.len() >= 8 {
        let offset_prefix = u32::from_be_bytes([raw[0], raw[1], raw[2], raw[3]]) as usize;
        let tiff_start = 4usize.saturating_add(offset_prefix);
        if tiff_start < raw.len() {
            if let Some(res) = extract_ifd1_jpeg_from_tiff(&raw[tiff_start..]) {
                return Some(res);
            }
        }
    }
    // 2. Raw TIFF starting at byte 0.
    if raw.len() >= 4 && (raw[0..4] == TIFF_LE || raw[0..4] == TIFF_BE) {
        if let Some(res) = extract_ifd1_jpeg_from_tiff(raw) {
            return Some(res);
        }
    }
    // 3. Fallback TIFF magic-byte scan for shifted Xiaomi-style payloads.
    let mut start = 0usize;
    while start + 8 <= raw.len() {
        let rel = find_tiff_magic(&raw[start..])?;
        let pos = start + rel;
        if let Some(res) = extract_ifd1_jpeg_from_tiff(&raw[pos..]) {
            return Some(res);
        }
        start = pos + 4;
    }
    None
}

/// Minimal TIFF IFD0 -> IFD1 walker returning embedded JPEG thumbnail bytes and IFD0 Orientation.
fn extract_ifd1_jpeg_from_tiff(tiff: &[u8]) -> Option<(Vec<u8>, Option<u16>)> {
    if tiff.len() < 8 {
        return None;
    }
    let le = match &tiff[0..4] {
        b"II*\0" => true,
        b"MM\0*" => false,
        _ => return None,
    };
    let read_u16 = |off: usize| -> Option<u16> {
        let s = tiff.get(off..off + 2)?;
        Some(if le {
            u16::from_le_bytes([s[0], s[1]])
        } else {
            u16::from_be_bytes([s[0], s[1]])
        })
    };
    let read_u32 = |off: usize| -> Option<u32> {
        let s = tiff.get(off..off + 4)?;
        Some(if le {
            u32::from_le_bytes([s[0], s[1], s[2], s[3]])
        } else {
            u32::from_be_bytes([s[0], s[1], s[2], s[3]])
        })
    };

    let ifd0_off = read_u32(4)? as usize;
    let ifd0_count = read_u16(ifd0_off)? as usize;
    let mut orientation: Option<u16> = None;
    for i in 0..ifd0_count {
        let entry = ifd0_off + 2 + i * 12;
        if let Some(0x0112) = read_u16(entry) {
            orientation = read_u16(entry + 8);
            break;
        }
    }
    let next_ifd_ptr = ifd0_off.checked_add(2)?.checked_add(ifd0_count.checked_mul(12)?)?;
    let ifd1_off = read_u32(next_ifd_ptr)? as usize;
    if ifd1_off == 0 {
        return None;
    }
    let ifd1_count = read_u16(ifd1_off)? as usize;
    let mut jpeg_offset: Option<usize> = None;
    let mut jpeg_length: Option<usize> = None;

    for i in 0..ifd1_count {
        let entry = ifd1_off + 2 + i * 12;
        let tag = read_u16(entry)?;
        let val = read_u32(entry + 8)? as usize;
        match tag {
            0x0201 => jpeg_offset = Some(val), // JPEGInterchangeFormat
            0x0202 => jpeg_length = Some(val), // JPEGInterchangeFormatLength
            _ => {}
        }
    }

    let (off, len) = (jpeg_offset?, jpeg_length?);
    if len == 0 || off.checked_add(len)? > tiff.len() {
        return None;
    }
    let slice = &tiff[off..off + len];
    if slice.len() >= 2 && slice[0] == 0xFF && slice[1] == 0xD8 {
        Some((slice.to_vec(), orientation))
    } else {
        None
    }
}

/// Extract concatenated ICC profile bytes from JPEG APP2 (`ICC_PROFILE\0`) segments.
pub fn extract_jpeg_icc_profile(bytes: &[u8]) -> Option<Vec<u8>> {
    if bytes.len() < 4 || bytes[0] != 0xFF || bytes[1] != 0xD8 {
        return None;
    }
    let mut chunks: Vec<(u8, u8, Vec<u8>)> = Vec::new();
    let mut pos = 2usize;
    while pos + 4 <= bytes.len() {
        if bytes[pos] != 0xFF {
            pos += 1;
            continue;
        }
        let marker = bytes[pos + 1];
        if marker == 0xDA || marker == 0xD9 {
            break;
        }
        if marker == 0xFF || marker == 0x00 || (0xD0..=0xD8).contains(&marker) {
            pos += 2;
            continue;
        }
        let seg_len = u16::from_be_bytes([bytes[pos + 2], bytes[pos + 3]]) as usize;
        let seg_start = pos + 4;
        let seg_end = pos + 2 + seg_len;
        if seg_end > bytes.len() {
            break;
        }
        if marker == 0xE2 && seg_len >= 16 && &bytes[seg_start..seg_start + 12] == b"ICC_PROFILE\0" {
            let seq = bytes[seg_start + 12];
            let total = bytes[seg_start + 13];
            chunks.push((seq, total, bytes[seg_start + 14..seg_end].to_vec()));
        }
        pos = seg_end;
    }
    if chunks.is_empty() {
        return None;
    }
    chunks.sort_by_key(|(seq, _, _)| *seq);
    let mut profile = Vec::new();
    for (_, _, data) in chunks {
        profile.extend_from_slice(&data);
    }
    Some(profile)
}

/// Read an embedded ICC profile from PNG `iCCP` chunk via cursor if present.
pub fn extract_png_icc_profile(bytes: &[u8]) -> Option<Vec<u8>> {
    if bytes.len() < 8 || &bytes[0..8] != b"\x89PNG\r\n\x1a\n" {
        return None;
    }
    let mut pos = 8usize;
    while pos + 12 <= bytes.len() {
        let len = u32::from_be_bytes([bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]])
            as usize;
        let chunk_type = &bytes[pos + 4..pos + 8];
        let data_start = pos + 8;
        let data_end = data_start.checked_add(len)?;
        if data_end + 4 > bytes.len() {
            break;
        }
        if chunk_type == b"iCCP" {
            let data = &bytes[data_start..data_end];
            if let Some(nul_idx) = data.iter().position(|&b| b == 0) {
                if nul_idx + 2 <= data.len() && data[nul_idx + 1] == 0 {
                    let compressed = &data[nul_idx + 2..];
                    let mut dec = flate2::read::ZlibDecoder::new(Cursor::new(compressed));
                    let mut out = Vec::new();
                    if dec.read_to_end(&mut out).is_ok() && !out.is_empty() {
                        return Some(out);
                    }
                }
            }
        }
        pos = data_end + 4;
    }
    None
}

fn extract_fields_from_exif(exif: &exif::Exif) -> ParsedExif {
    let mut out = ParsedExif::default();

    out.camera_make = read_ascii_field(exif, Tag::Make, In::PRIMARY);
    out.camera_model = read_ascii_field(exif, Tag::Model, In::PRIMARY);
    out.orientation = exif
        .get_field(Tag::Orientation, In::PRIMARY)
        .and_then(|f| f.value.get_uint(0))
        .map(|v| v as u16);

    out.width = exif
        .get_field(Tag::PixelXDimension, In::PRIMARY)
        .or_else(|| exif.get_field(Tag::ImageWidth, In::PRIMARY))
        .and_then(|f| f.value.get_uint(0));
    out.height = exif
        .get_field(Tag::PixelYDimension, In::PRIMARY)
        .or_else(|| exif.get_field(Tag::ImageLength, In::PRIMARY))
        .and_then(|f| f.value.get_uint(0));

    out.focal_length_mm = read_rational(exif, Tag::FocalLength)
        .or_else(|| read_rational(exif, Tag::FocalLengthIn35mmFilm))
        .map(|v| v as f32);

    out.aperture_f = read_rational(exif, Tag::FNumber).map(|v| v as f32);

    out.shutter_speed = exif
        .get_field(Tag::ExposureTime, In::PRIMARY)
        .and_then(|f| match &f.value {
            Value::Rational(v) if !v.is_empty() => Some(format_shutter_speed(&v[0])),
            _ => None,
        });

    out.iso = exif
        .get_field(Tag::PhotographicSensitivity, In::PRIMARY)
        .and_then(|f| f.value.get_uint(0));

    // Timestamp priority: DateTimeOriginal + OffsetTimeOriginal -> CreateDate + OffsetTimeDigitized
    let dto = read_ascii_field(exif, Tag::DateTimeOriginal, In::PRIMARY)
        .and_then(|s| parse_exif_datetime(&s));
    let off_orig = read_ascii_field(exif, Tag::OffsetTimeOriginal, In::PRIMARY)
        .and_then(|s| parse_offset_minutes(&s));
    let dto_dig = read_ascii_field(exif, Tag::DateTimeDigitized, In::PRIMARY)
        .and_then(|s| parse_exif_datetime(&s));
    let off_dig = read_ascii_field(exif, Tag::OffsetTimeDigitized, In::PRIMARY)
        .and_then(|s| parse_offset_minutes(&s));

    if let Some(dt) = dto {
        out.captured_local = Some(dt);
        out.tz_offset_min = off_orig;
    } else if let Some(dt) = dto_dig {
        out.captured_local = Some(dt);
        out.tz_offset_min = off_dig;
    } else if let Some(dt) =
        read_ascii_field(exif, Tag::DateTime, In::PRIMARY).and_then(|s| parse_exif_datetime(&s))
    {
        out.captured_local = Some(dt);
        out.tz_offset_min = off_orig.or(off_dig);
    }

    // GPS coordinates
    let lat = read_gps_coord(exif, Tag::GPSLatitude, Tag::GPSLatitudeRef, "S");
    let lon = read_gps_coord(exif, Tag::GPSLongitude, Tag::GPSLongitudeRef, "W");
    if let (Some(lat), Some(lon)) = (lat, lon) {
        if lat.is_finite() && lon.is_finite() && (-90.0..=90.0).contains(&lat) && (-180.0..=180.0).contains(&lon) {
            out.gps_lat = Some(lat);
            out.gps_lon = Some(lon);
        }
    }

    out
}

fn read_ascii_field(exif: &exif::Exif, tag: Tag, ifd: In) -> Option<String> {
    let field = exif.get_field(tag, ifd)?;
    let s = match &field.value {
        Value::Ascii(items) => items
            .iter()
            .filter_map(|b| std::str::from_utf8(b).ok())
            .collect::<Vec<_>>()
            .join(" "),
        _ => field.display_value().to_string(),
    };
    let trimmed = s.trim().trim_matches('"').trim_matches('\0').trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn read_rational(exif: &exif::Exif, tag: Tag) -> Option<f64> {
    let field = exif.get_field(tag, In::PRIMARY)?;
    match &field.value {
        Value::Rational(v) if !v.is_empty() && v[0].denom != 0 => Some(v[0].to_f64()),
        Value::Short(v) if !v.is_empty() => Some(v[0] as f64),
        Value::Long(v) if !v.is_empty() => Some(v[0] as f64),
        _ => None,
    }
}

fn format_shutter_speed(r: &Rational) -> String {
    if r.denom == 0 || r.num == 0 {
        return "0s".to_string();
    }
    let val = r.to_f64();
    if val >= 1.0 {
        if (val - val.round()).abs() < 0.05 {
            format!("{}s", val.round() as u32)
        } else {
            format!("{val:.1}s")
        }
    } else {
        let inv = (1.0 / val).round() as u32;
        format!("1/{inv}s")
    }
}

fn read_gps_coord(
    exif: &exif::Exif,
    coord_tag: Tag,
    ref_tag: Tag,
    negative_ref: &str,
) -> Option<f64> {
    let coord = exif.get_field(coord_tag, In::PRIMARY)?;
    let Value::Rational(parts) = &coord.value else {
        return None;
    };
    if parts.len() < 3 || parts[0].denom == 0 || parts[1].denom == 0 || parts[2].denom == 0 {
        return None;
    }
    let deg = parts[0].to_f64() + parts[1].to_f64() / 60.0 + parts[2].to_f64() / 3600.0;
    let r = read_ascii_field(exif, ref_tag, In::PRIMARY).unwrap_or_default();
    if r.eq_ignore_ascii_case(negative_ref) {
        Some(-deg)
    } else {
        Some(deg)
    }
}
