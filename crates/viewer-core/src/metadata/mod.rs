//! Metadata extraction, EXIF resilience, timezone resolution, and offline reverse geocoding.

pub mod exif;
pub mod geocode;
pub mod timestamp;
pub mod video_meta;

use chrono::Utc;

use crate::ingest::DiscoveredFile;
use crate::metadata::exif::parse_image_exif;
use crate::metadata::geocode::ReverseGeocoder;
use crate::metadata::timestamp::resolve_capture_timestamp;
use crate::metadata::video_meta::probe_video_metadata;
use crate::model::{ExifSummary, MediaItem, MediaKey, MediaType};

/// Extract complete metadata for a discovered photo or video file.
pub fn build_media_item(file: &DiscoveredFile, media_key: MediaKey) -> MediaItem {
    let now_ms = Utc::now().timestamp_millis();

    match file.media_type {
        MediaType::Image => {
            let ex = parse_image_exif(&file.path);
            let gps = match (ex.gps_lat, ex.gps_lon) {
                (Some(lat), Some(lon)) => Some((lat, lon)),
                _ => None,
            };
            let ts = resolve_capture_timestamp(
                &file.path,
                ex.captured_local,
                ex.tz_offset_min,
                gps,
                file.mtime_ms,
            );
            let location_label = gps.and_then(|(lat, lon)| ReverseGeocoder::global().lookup(lat, lon));

            // Use fast header probing for dimensions when EXIF didn't supply them.
            let (width, height) = match (ex.width, ex.height) {
                (Some(w), Some(h)) if w > 0 && h > 0 => (Some(w), Some(h)),
                _ => image::image_dimensions(&file.path)
                    .map(|(w, h)| (Some(w), Some(h)))
                    .unwrap_or((None, None)),
            };

            let ext = file
                .path
                .extension()
                .and_then(|s| s.to_str())
                .map(|s| s.to_ascii_uppercase());

            MediaItem {
                media_key,
                last_known_path: file.path.clone(),
                file_size: file.file_size,
                media_type: MediaType::Image,
                width,
                height,
                captured_utc_ms: ts.captured_utc_ms,
                timestamp_source: ts.source,
                tz_offset_min: ts.tz_offset_min,
                camera_make: ex.camera_make,
                camera_model: ex.camera_model,
                exif_summary: ExifSummary {
                    format_badge: ext,
                    focal_length_mm: ex.focal_length_mm,
                    aperture_f: ex.aperture_f,
                    shutter_speed: ex.shutter_speed,
                    iso: ex.iso,
                    exif_orientation: ex.orientation,
                    heic_dims_verified: ex.heic_dims_verified,
                    ..ExifSummary::default()
                },
                gps_lat: ex.gps_lat,
                gps_lon: ex.gps_lon,
                location_label,
                rating: 0,
                is_favorite: false,
                is_rejected: false,
                needs_refocus: false,
                rotation_deg: 0,
                updated_at_ms: now_ms,
            }
        }
        MediaType::Video => {
            let vm = probe_video_metadata(&file.path);
            let gps = match (vm.gps_lat, vm.gps_lon) {
                (Some(lat), Some(lon)) => Some((lat, lon)),
                _ => None,
            };
            let ts = resolve_capture_timestamp(
                &file.path,
                vm.captured_local,
                vm.tz_offset_min,
                gps,
                file.mtime_ms,
            );
            let location_label = gps.and_then(|(lat, lon)| ReverseGeocoder::global().lookup(lat, lon));
            let ext = file
                .path
                .extension()
                .and_then(|s| s.to_str())
                .map(|s| s.to_ascii_uppercase())
                .unwrap_or_default();
            let badge = match vm.hdr_transfer.badge() {
                Some(h) => format!("{ext} · {h}"),
                None => match vm.video_codec.as_deref() {
                    Some(c) if !c.is_empty() => format!("{ext} · {c}"),
                    _ => ext,
                },
            };

            MediaItem {
                media_key,
                last_known_path: file.path.clone(),
                file_size: file.file_size,
                media_type: MediaType::Video,
                width: vm.width,
                height: vm.height,
                captured_utc_ms: ts.captured_utc_ms,
                timestamp_source: ts.source,
                tz_offset_min: ts.tz_offset_min,
                camera_make: vm.camera_make,
                camera_model: vm.camera_model,
                exif_summary: ExifSummary {
                    format_badge: Some(badge),
                    duration_ms: vm.duration_ms,
                    fps: vm.fps,
                    video_codec: vm.video_codec,
                    hdr_transfer: Some(vm.hdr_transfer),
                    base_transfer: Some(vm.base_transfer),
                    video_rotation_deg: Some(vm.rotation_deg),
                    ..ExifSummary::default()
                },
                gps_lat: vm.gps_lat,
                gps_lon: vm.gps_lon,
                location_label,
                rating: 0,
                is_favorite: false,
                is_rejected: false,
                needs_refocus: false,
                rotation_deg: 0,
                updated_at_ms: now_ms,
            }
        }
    }
}
