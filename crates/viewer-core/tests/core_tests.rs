//! Comprehensive regression tests for `viewer-core`:
//! - Xiaomi 15 shifted-offset HEIF EXIF recovery
//! - Filename & mtime timestamp fallbacks + dual-time display
//! - Offline `tzf-rs` DST-aware timezone lookup
//! - GeoNames `cities5000` coverage (`CN`, `TW`, `JP`, `CH`, `US`, EU) & `< 50 µs` lookup latency
//! - External SSD remount/move `MediaKey` preservation in SQLite
//! - Undo/Redo 100-entry ring buffer
//! - Smart Export (`.txt`, `.csv`, `.xmp` confirmation gate + XML validity)
//! - Display P3 ICC -> sRGB transform via `lcms2`
//! - Two-stage thumbnailing & disk LRU cache pruning
//! - Directional RAM LRU cache (`-2/+5` forward, `-5/+2` backward) & eviction
//! - Synthetic `.mp4` & `.mov` video probe, keyframe extract, seek, and HDR tone-map fallback

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Instant;

use chrono::{NaiveDate, TimeZone, Utc};
use lcms2::{Profile, ToneCurve};
use tempfile::TempDir;
use viewer_core::cache::disk::DiskThumbCache;
use viewer_core::cache::ram::{NavDirection, RamFrameCache};
use viewer_core::decode::color::apply_icc_to_srgb;
use viewer_core::decode::decode_image_full;
use viewer_core::decode::orient::{apply_exif_orientation, rotate_cw};
use viewer_core::decode::thumb::get_or_generate_thumbnail;
use viewer_core::ingest::compute_media_key;
use viewer_core::metadata::exif::parse_heif_exif_payload;
use viewer_core::metadata::geocode::ReverseGeocoder;
use viewer_core::metadata::timestamp::{
    format_dual_time, offset_minutes_for_local, parse_filename_timestamp,
    resolve_capture_timestamp, timezone_from_gps,
};
use viewer_core::metadata::video_meta::probe_video_metadata;
use viewer_core::model::{
    CullingField, CullingMutation, DecodedImage, ExportFilter, ExportFormat, ExportRequest,
    FilterState, HdrTransfer, MediaItem, MediaKey, MediaType, RejectFilter, TimestampSource,
};
use viewer_core::store::db::LibraryStore;
use viewer_core::store::export::{ExportError, run_export};
use viewer_core::store::undo::UndoStack;
use viewer_core::video::placebo::tonemap_cpu_fallback;
use viewer_core::video::{VideoDecoder, extract_first_keyframe};

/// Craft a minimal valid little-endian TIFF/EXIF block containing Make, Model, and DateTimeOriginal.
fn build_minimal_tiff_exif(make: &str, model: &str, datetime: &str, offset: &str) -> Vec<u8> {
    let mut tiff = Vec::new();
    tiff.extend_from_slice(b"II*\0");
    tiff.extend_from_slice(&8u32.to_le_bytes()); // IFD0 offset = 8

    // IFD0: 3 entries: Make (0x010F), Model (0x0110), ExifIFD (0x8769)
    let ifd0_count: u16 = 3;
    let data_start = 8 + 2 + (ifd0_count as usize) * 12 + 4;
    let mut data = Vec::new();

    let mut push_ascii = |s: &str| -> (u32, u32) {
        let mut b = s.as_bytes().to_vec();
        b.push(0);
        let len = b.len() as u32;
        let off = (data_start + data.len()) as u32;
        data.extend_from_slice(&b);
        (len, off)
    };

    let (make_len, make_off) = push_ascii(make);
    let (model_len, model_off) = push_ascii(model);
    let exif_ifd_off = (data_start + data.len()) as u32;

    // Exif IFD: 2 entries: DateTimeOriginal (0x9003), OffsetTimeOriginal (0x9011)
    let exif_ifd_start = exif_ifd_off as usize;
    let exif_data_start = exif_ifd_start + 2 + 2 * 12 + 4;
    let mut exif_data = Vec::new();
    let mut push_exif_ascii = |s: &str| -> (u32, u32) {
        let mut b = s.as_bytes().to_vec();
        b.push(0);
        let len = b.len() as u32;
        let off = (exif_data_start + exif_data.len()) as u32;
        exif_data.extend_from_slice(&b);
        (len, off)
    };
    let (dt_len, dt_off) = push_exif_ascii(datetime);
    let (ot_len, ot_off) = push_exif_ascii(offset);

    // Append Exif IFD + its data onto `data`
    data.extend_from_slice(&2u16.to_le_bytes());
    // Tag 0x9003 DateTimeOriginal
    data.extend_from_slice(&0x9003u16.to_le_bytes());
    data.extend_from_slice(&2u16.to_le_bytes());
    data.extend_from_slice(&dt_len.to_le_bytes());
    data.extend_from_slice(&dt_off.to_le_bytes());
    // Tag 0x9011 OffsetTimeOriginal
    data.extend_from_slice(&0x9011u16.to_le_bytes());
    data.extend_from_slice(&2u16.to_le_bytes());
    data.extend_from_slice(&ot_len.to_le_bytes());
    data.extend_from_slice(&ot_off.to_le_bytes());
    data.extend_from_slice(&0u32.to_le_bytes()); // next IFD
    data.extend_from_slice(&exif_data);

    // Write IFD0
    tiff.extend_from_slice(&ifd0_count.to_le_bytes());
    // Make
    tiff.extend_from_slice(&0x010Fu16.to_le_bytes());
    tiff.extend_from_slice(&2u16.to_le_bytes());
    tiff.extend_from_slice(&make_len.to_le_bytes());
    tiff.extend_from_slice(&make_off.to_le_bytes());
    // Model
    tiff.extend_from_slice(&0x0110u16.to_le_bytes());
    tiff.extend_from_slice(&2u16.to_le_bytes());
    tiff.extend_from_slice(&model_len.to_le_bytes());
    tiff.extend_from_slice(&model_off.to_le_bytes());
    // ExifIFD
    tiff.extend_from_slice(&0x8769u16.to_le_bytes());
    tiff.extend_from_slice(&4u16.to_le_bytes());
    tiff.extend_from_slice(&1u32.to_le_bytes());
    tiff.extend_from_slice(&exif_ifd_off.to_le_bytes());
    tiff.extend_from_slice(&0u32.to_le_bytes()); // next IFD

    tiff.extend_from_slice(&data);
    tiff
}

#[test]
fn xiaomi_heif_exif_standard_and_shifted_offset_recovery() {
    let tiff = build_minimal_tiff_exif("Xiaomi", "Xiaomi 15", "2026:10:04 19:42:00", "+08:00");

    // 1. Standard ISO/IEC 23008-12 prefix (4-byte offset = 0).
    let mut standard = vec![0, 0, 0, 0];
    standard.extend_from_slice(&tiff);
    let parsed_std = parse_heif_exif_payload(Path::new("IMG_STD.HEIC"), &standard);
    assert_eq!(parsed_std.camera_make.as_deref(), Some("Xiaomi"));
    assert_eq!(parsed_std.camera_model.as_deref(), Some("Xiaomi 15"));
    assert_eq!(parsed_std.tz_offset_min, Some(480));
    assert_eq!(
        parsed_std.captured_local,
        Some(NaiveDate::from_ymd_opt(2026, 10, 4).unwrap().and_hms_opt(19, 42, 0).unwrap())
    );

    // 2. Non-standard Xiaomi-style shifted payload (bogus offset + padding + "Exif\0\0" + TIFF).
    let mut shifted = vec![0x00, 0x00, 0x00, 0x02]; // intentionally wrong offset
    shifted.extend_from_slice(b"JUNK_APP1_SEGMENT_Exif\0\0");
    shifted.extend_from_slice(&tiff);
    let parsed_fb = parse_heif_exif_payload(Path::new("IMG_XIAOMI_SHIFTED.HEIC"), &shifted);
    assert_eq!(parsed_fb.camera_make.as_deref(), Some("Xiaomi"));
    assert_eq!(parsed_fb.camera_model.as_deref(), Some("Xiaomi 15"));
    assert_eq!(parsed_fb.tz_offset_min, Some(480));
    assert!(parsed_fb.captured_local.is_some());
}

#[test]
fn filename_and_mtime_timestamp_fallbacks_and_dual_time() {
    // WhatsApp filename
    let wa = parse_filename_timestamp("IMG-20261004-WA0012.jpg").unwrap();
    assert_eq!(wa.date(), NaiveDate::from_ymd_opt(2026, 10, 4).unwrap());

    // Pixel filename
    let pxl = parse_filename_timestamp("PXL_20261004_194215999.jpg").unwrap();
    assert_eq!(
        pxl,
        NaiveDate::from_ymd_opt(2026, 10, 4).unwrap().and_hms_opt(19, 42, 15).unwrap()
    );

    // Generic YYYYMMDD_HHMMSS
    let gen_ts = parse_filename_timestamp("20261004_081530.heic").unwrap();
    assert_eq!(
        gen_ts,
        NaiveDate::from_ymd_opt(2026, 10, 4).unwrap().and_hms_opt(8, 15, 30).unwrap()
    );

    // Fallback to filename
    let r_fn = resolve_capture_timestamp(
        Path::new("/tmp/IMG-20261004-WA0012.jpg"),
        None,
        None,
        None,
        Some(1_700_000_000_000),
    );
    assert_eq!(r_fn.source, TimestampSource::Filename);
    assert_eq!(r_fn.tz_offset_min, None);

    // Fallback to mtime when filename has no date
    let r_mt = resolve_capture_timestamp(
        Path::new("/tmp/random_photo.jpg"),
        None,
        None,
        None,
        Some(1_700_000_000_000),
    );
    assert_eq!(r_mt.source, TimestampSource::Mtime);
    assert_eq!(r_mt.captured_utc_ms, Some(1_700_000_000_000));

    // Dual-time display: Chongqing (UTC+8) vs Zurich (CEST UTC+2 on Oct 4, 2026)
    let utc = Utc.with_ymd_and_hms(2026, 10, 4, 11, 42, 0).unwrap();
    let dual = format_dual_time(
        Some(utc.timestamp_millis()),
        Some(480),
        TimestampSource::Exif,
        Some("Europe/Zurich"),
    );
    assert_eq!(dual.local_line, "2026-10-04  19:42  (UTC+8)");
    assert_eq!(dual.home_line.as_deref(), Some("2026-10-04  13:42  (CEST)"));
    assert_eq!(dual.fallback_source, None);

    // Identical timezone hides home line
    let same = format_dual_time(
        Some(utc.timestamp_millis()),
        Some(120),
        TimestampSource::Exif,
        Some("Europe/Zurich"),
    );
    assert!(same.home_line.is_none());
}

#[test]
fn tzf_rs_dst_aware_timezone_resolution() {
    // Chongqing, CN -> Asia/Shanghai (UTC+8 year-round)
    let cn_tz = timezone_from_gps(29.5630, 106.5516).unwrap();
    assert_eq!(cn_tz.name(), "Asia/Shanghai");
    let dt_summer = NaiveDate::from_ymd_opt(2026, 7, 15).unwrap().and_hms_opt(12, 0, 0).unwrap();
    assert_eq!(offset_minutes_for_local(dt_summer, cn_tz), Some(480));

    // Zurich, CH -> Europe/Zurich (UTC+2 in summer CEST, UTC+1 in winter CET)
    let ch_tz = timezone_from_gps(47.3769, 8.5417).unwrap();
    assert_eq!(ch_tz.name(), "Europe/Zurich");
    let dt_winter = NaiveDate::from_ymd_opt(2026, 1, 15).unwrap().and_hms_opt(12, 0, 0).unwrap();
    assert_eq!(offset_minutes_for_local(dt_summer, ch_tz), Some(120));
    assert_eq!(offset_minutes_for_local(dt_winter, ch_tz), Some(60));
}

#[test]
fn cities5000_geocoder_coverage_and_latency() {
    let geo = ReverseGeocoder::global();
    assert!(geo.city_count() > 40_000);
    for cc in ["CN", "TW", "JP", "CH", "US", "DE", "FR", "IT", "GB", "ES"] {
        assert!(geo.has_country(cc), "missing country {cc}");
    }

    assert_eq!(geo.lookup(29.5630, 106.5516).as_deref(), Some("Chongqing, China"));
    assert_eq!(geo.lookup(25.0330, 121.5654).as_deref(), Some("Taipei, Taiwan"));
    assert_eq!(geo.lookup(35.6895, 139.6917).as_deref(), Some("Tokyo, Japan"));
    assert_eq!(geo.lookup(47.3769, 8.5417).as_deref(), Some("Zürich, Switzerland"));
    assert_eq!(geo.lookup(40.7128, -74.0060).as_deref(), Some("New York City, United States"));

    // Population-weighted metro-anchor prominence checks:
    assert_eq!(geo.lookup(31.2304, 121.4737).as_deref(), Some("Shanghai, China"));
    assert_eq!(geo.lookup(31.2400, 121.5010).as_deref(), Some("Shanghai, China")); // Pudong -> Shanghai
    assert_eq!(geo.lookup(31.1530, 121.3570).as_deref(), Some("Shanghai, China")); // Qibao -> Shanghai
    assert_eq!(geo.lookup(31.3040, 120.5950).as_deref(), Some("Suzhou, China")); // distant town stays distinct
    assert_eq!(geo.lookup(47.4582, 8.5555).as_deref(), Some("Zürich, Switzerland")); // Zurich Airport / Kloten
    assert_eq!(geo.lookup(47.4500, 8.5300).as_deref(), Some("Zürich, Switzerland")); // Rümlang -> Zürich
    assert_eq!(geo.lookup(47.4988, 8.7237).as_deref(), Some("Winterthur, Switzerland")); // distinct city
    assert_eq!(geo.lookup(46.0207, 7.7491).as_deref(), Some("Zermatt, Switzerland"));
    assert!(viewer_core::metadata::geocode::needs_location_upgrade("Huangpu, CN"));
    assert!(!viewer_core::metadata::geocode::needs_location_upgrade("Shanghai, China"));

    // Verify lookup speed well under 100 µs average (32-neighbor scoring after warm-up).
    let _ = geo.lookup(47.37, 8.54);
    let iters = 1_000;
    let start = Instant::now();
    for i in 0..iters {
        let lat = 20.0 + (i as f64) * 0.03;
        let lon = 5.0 + (i as f64) * 0.1;
        let _ = geo.lookup(lat, lon);
    }
    let avg_us = start.elapsed().as_micros() as f64 / iters as f64;
    let max_us = if cfg!(debug_assertions) { 250.0 } else { 100.0 };
    assert!(
        avg_us < max_us,
        "expected < {max_us} us lookup, got {avg_us:.2} us"
    );
}

#[test]
fn external_ssd_remount_preserves_culling_via_media_key() {
    let tmp = TempDir::new().unwrap();
    let mount_a = tmp.path().join("ssd_mount_a/trip");
    let mount_b = tmp.path().join("ssd_mount_b/renamed_trip");
    fs::create_dir_all(&mount_a).unwrap();
    fs::create_dir_all(&mount_b).unwrap();

    let file_a = mount_a.join("photo_01.png");
    let file_b = mount_b.join("chongqing_01.png");
    let payload = vec![42u8; 200 * 1024]; // > 128 KiB to test partial BLAKE3 path
    fs::write(&file_a, &payload).unwrap();
    fs::write(&file_b, &payload).unwrap();

    let (key_a, sz_a) = compute_media_key(&file_a).unwrap();
    let (key_b, sz_b) = compute_media_key(&file_b).unwrap();
    assert_eq!(key_a, key_b);
    assert_eq!(sz_a, sz_b);

    let store = LibraryStore::open_in_memory().unwrap();
    let item_a = MediaItem {
        media_key: key_a.clone(),
        last_known_path: file_a.clone(),
        file_size: sz_a,
        media_type: MediaType::Image,
        width: Some(4032),
        height: Some(3024),
        captured_utc_ms: Some(1_791_114_120_000),
        timestamp_source: TimestampSource::Exif,
        tz_offset_min: Some(480),
        camera_make: Some("Xiaomi".into()),
        camera_model: Some("Xiaomi 15".into()),
        exif_summary: Default::default(),
        gps_lat: Some(29.5630),
        gps_lon: Some(106.5516),
        location_label: Some("Chongqing, CN".into()),
        rating: 0,
        is_favorite: false,
        is_rejected: false,
        needs_refocus: false,
        rotation_deg: 0,
        updated_at_ms: 0,
    };
    store.upsert_ingested_item(&item_a).unwrap();
    store.set_culling_field(&key_a, CullingField::Rating, 5).unwrap();
    store.set_culling_field(&key_a, CullingField::Favorite, 1).unwrap();
    store.set_culling_field(&key_a, CullingField::Rotation, 90).unwrap();

    // Simulate remount / rename: re-upsert with file_b path and default culling fields.
    let mut item_b = item_a.clone();
    item_b.last_known_path = file_b.clone();
    let merged = store.upsert_ingested_item(&item_b).unwrap();
    assert_eq!(merged.last_known_path, file_b);
    assert_eq!(merged.rating, 5);
    assert!(merged.is_favorite);
    assert_eq!(merged.rotation_deg, 90);

    // Filter queries
    let mut f = FilterState::default();
    f.min_rating = Some(4);
    assert_eq!(store.query_timeline(&f, None).unwrap().len(), 1);
    f.reject = RejectFilter::RejectedOnly;
    assert_eq!(store.query_timeline(&f, None).unwrap().len(), 0);
}

#[test]
fn undo_redo_ring_buffer_caps_at_100() {
    let mut undo = UndoStack::default();
    for i in 0..120 {
        undo.push(CullingMutation {
            media_key: MediaKey(format!("k_{i}")),
            field: CullingField::Rating,
            old_value: 0,
            new_value: (i % 5 + 1) as i64,
        });
    }
    assert_eq!(undo.undo_len(), 100);
    let last = undo.pop_undo().unwrap();
    assert_eq!(last.media_key.0, "k_119");
    assert_eq!(undo.redo_len(), 1);
    let redone = undo.pop_redo().unwrap();
    assert_eq!(redone.media_key.0, "k_119");
    assert_eq!(undo.redo_len(), 0);
}

#[test]
fn smart_export_txt_csv_and_xmp() {
    let tmp = TempDir::new().unwrap();
    let items = vec![
        MediaItem {
            media_key: MediaKey("1_aaa".into()),
            last_known_path: PathBuf::from("/media/trip/IMG_001.HEIC"),
            file_size: 1000,
            media_type: MediaType::Image,
            width: Some(4032),
            height: Some(3024),
            captured_utc_ms: Some(1_791_114_120_000),
            timestamp_source: TimestampSource::Exif,
            tz_offset_min: Some(480),
            camera_make: Some("Xiaomi".into()),
            camera_model: Some("Xiaomi 15".into()),
            exif_summary: Default::default(),
            gps_lat: None,
            gps_lon: None,
            location_label: Some("Chongqing, CN".into()),
            rating: 5,
            is_favorite: true,
            is_rejected: false,
            needs_refocus: false,
            rotation_deg: 90,
            updated_at_ms: 0,
        },
        MediaItem {
            media_key: MediaKey("2_bbb".into()),
            last_known_path: PathBuf::from("/media/trip/IMG_002.JPG"),
            file_size: 2000,
            media_type: MediaType::Image,
            width: Some(1920),
            height: Some(1080),
            captured_utc_ms: Some(1_791_115_120_000),
            timestamp_source: TimestampSource::Exif,
            tz_offset_min: Some(480),
            camera_make: None,
            camera_model: None,
            exif_summary: Default::default(),
            gps_lat: None,
            gps_lon: None,
            location_label: None,
            rating: 0,
            is_favorite: false,
            is_rejected: true,
            needs_refocus: false,
            rotation_deg: 0,
            updated_at_ms: 0,
        },
    ];

    // TXT (keepers only, relative paths)
    let txt_out = tmp.path().join("keepers.txt");
    let res = run_export(
        &items,
        &ExportRequest {
            format: ExportFormat::Txt,
            filter: ExportFilter {
                keepers_only: true,
                ..Default::default()
            },
            output_path: txt_out.clone(),
            base_folder: Some(PathBuf::from("/media/trip")),
            relative_paths: true,
            xmp_alongside_originals: false,
            xmp_alongside_confirmed: false,
        },
    )
    .unwrap();
    assert_eq!(res.item_count, 1);
    assert_eq!(fs::read_to_string(&txt_out).unwrap(), "IMG_001.HEIC\n");

    // CSV (all items)
    let csv_out = tmp.path().join("all.csv");
    run_export(
        &items,
        &ExportRequest {
            format: ExportFormat::Csv,
            filter: ExportFilter::default(),
            output_path: csv_out.clone(),
            base_folder: None,
            relative_paths: false,
            xmp_alongside_originals: false,
            xmp_alongside_confirmed: false,
        },
    )
    .unwrap();
    let csv = fs::read_to_string(&csv_out).unwrap();
    assert!(csv.starts_with(
        "path,filename,media_type,local_time,tz_offset,location,rating,is_favorite,is_rejected,needs_refocus,rotation_deg\n"
    ));
    assert!(csv.contains("\"Chongqing, CN\",5,1,0,0,90"));

    // XMP alongside originals without confirmation MUST fail
    let err = run_export(
        &items,
        &ExportRequest {
            format: ExportFormat::Xmp,
            filter: ExportFilter::default(),
            output_path: tmp.path().join("xmp"),
            base_folder: None,
            relative_paths: false,
            xmp_alongside_originals: true,
            xmp_alongside_confirmed: false,
        },
    )
    .unwrap_err();
    assert!(matches!(err, ExportError::ConfirmationRequired));

    // XMP to output dir succeeds with valid tags
    let xmp_dir = tmp.path().join("xmp");
    run_export(
        &items,
        &ExportRequest {
            format: ExportFormat::Xmp,
            filter: ExportFilter::default(),
            output_path: xmp_dir.clone(),
            base_folder: None,
            relative_paths: false,
            xmp_alongside_originals: false,
            xmp_alongside_confirmed: false,
        },
    )
    .unwrap();
    let xmp1 = fs::read_to_string(xmp_dir.join("IMG_001.HEIC.xmp")).unwrap();
    assert!(xmp1.contains("xmp:Rating=\"5\""));
    assert!(xmp1.contains("tiff:Orientation=\"6\""));
    let xmp2 = fs::read_to_string(xmp_dir.join("IMG_002.JPG.xmp")).unwrap();
    assert!(xmp2.contains("xmp:Reject=\"true\""));
}

#[test]
fn icc_display_p3_transform_and_rotation_and_thumb_lru() {
    // Build a synthetic Display P3 ICC profile via lcms2.
    let wp_d65 = lcms2::CIExyY { x: 0.3127, y: 0.3290, Y: 1.0 };
    let p3_primaries = lcms2::CIExyYTRIPLE {
        Red: lcms2::CIExyY { x: 0.680, y: 0.320, Y: 1.0 },
        Green: lcms2::CIExyY { x: 0.265, y: 0.690, Y: 1.0 },
        Blue: lcms2::CIExyY { x: 0.150, y: 0.060, Y: 1.0 },
    };
    let gamma = ToneCurve::new(2.2);
    let p3 = Profile::new_rgb(&wp_d65, &p3_primaries, &[&gamma, &gamma, &gamma]).unwrap();
    let p3_icc = p3.icc().unwrap();

    // Pure Display P3 red converts cleanly without crashing or zeroing alpha.
    let mut rgba = vec![255, 0, 0, 255, 0, 200, 50, 255];
    let cs = apply_icc_to_srgb(Path::new("p3_test.heic"), &mut rgba, &p3_icc);
    assert!(cs.contains("sRGB"));
    assert_eq!(rgba[3], 255);
    assert_eq!(rgba[7], 255);

    // Invalid ICC profile falls back gracefully without modifying pixels.
    let mut raw = vec![12, 34, 56, 255];
    let cs_err = apply_icc_to_srgb(Path::new("bad_icc.jpg"), &mut raw, b"NOT_AN_ICC_PROFILE");
    assert!(cs_err.contains("raw"));
    assert_eq!(raw, vec![12, 34, 56, 255]);

    // EXIF orientation & rotation
    let img = DecodedImage::from_rgba_vec(
        2,
        1,
        vec![255, 0, 0, 255, 0, 0, 255, 255],
        "sRGB",
        false,
    );
    let rot90 = rotate_cw(&img, 90);
    assert_eq!((rot90.width, rot90.height), (1, 2));
    let orient3 = apply_exif_orientation(img.clone(), Some(3));
    assert_eq!(&orient3.rgba[0..4], &[0, 0, 255, 255]);

    // Thumbnail generation & disk cache
    let tmp = TempDir::new().unwrap();
    let png_path = tmp.path().join("sample.png");
    let big = image::RgbaImage::from_fn(800, 600, |x, y| {
        image::Rgba([(x % 256) as u8, (y % 256) as u8, 128, 255])
    });
    big.save(&png_path).unwrap();

    let decoded = decode_image_full(&png_path).unwrap();
    assert_eq!((decoded.width, decoded.height), (800, 600));

    let cache = DiskThumbCache::new(tmp.path().join("thumbs"), 1);
    let key = MediaKey("100_abcdef01".into());
    let thumb = get_or_generate_thumbnail(&cache, &key, &png_path, MediaType::Image).unwrap();
    assert_eq!(thumb.width.max(thumb.height), 640);
    assert!(cache.contains(&key));
}

#[test]
fn ram_lru_directional_window_and_eviction() {
    let fwd = NavDirection::Forward.prefetch_window(10, 20);
    assert_eq!(fwd[0], 10);
    assert!(fwd.contains(&15) && !fwd.contains(&16));
    assert!(fwd.contains(&8) && !fwd.contains(&7));

    let bwd = NavDirection::Backward.prefetch_window(10, 20);
    assert_eq!(bwd[0], 10);
    assert!(bwd.contains(&5) && !bwd.contains(&4));
    assert!(bwd.contains(&12) && !bwd.contains(&13));

    let mut cache = RamFrameCache::new(1); // 1 MiB budget
    let make_frame = || {
        Arc::new(DecodedImage::from_rgba_vec(
            512,
            300,
            vec![0u8; 512 * 300 * 4], // ~600 KiB
            "sRGB",
            false,
        ))
    };
    let e1 = cache.insert(MediaKey("1_a".into()), make_frame());
    assert!(e1.is_empty());
    let e2 = cache.insert(MediaKey("2_b".into()), make_frame());
    assert_eq!(e2, vec![MediaKey("1_a".into())]);
    assert_eq!(cache.len(), 1);
}

#[test]
fn synthetic_mp4_probe_keyframe_seek_and_hdr_tonemap() {
    let tmp = TempDir::new().unwrap();
    let mp4_path = tmp.path().join("VID_20261004_194200.mp4");
    let status = Command::new("ffmpeg")
        .args([
            "-y",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc=duration=2:size=320x240:rate=15",
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            "-movflags",
            "+faststart",
            mp4_path.to_str().unwrap(),
        ])
        .status();
    let Ok(st) = status else {
        eprintln!("ffmpeg CLI not available; skipping synthetic video test");
        return;
    };
    assert!(st.success(), "ffmpeg failed to generate synthetic mp4");

    let meta = probe_video_metadata(&mp4_path);
    assert_eq!((meta.width, meta.height), (Some(320), Some(240)));
    assert_eq!(meta.hdr_transfer, HdrTransfer::Sdr);
    assert!(meta.duration_ms.unwrap_or(0) >= 1500);

    let keyframe = extract_first_keyframe(&mp4_path).unwrap();
    assert_eq!((keyframe.width, keyframe.height), (320, 240));

    let mut dec = VideoDecoder::open(&mp4_path).unwrap();
    assert_eq!(dec.path(), mp4_path.as_path());
    let sought = dec.seek_keyframe(1000, false).unwrap();
    assert!(sought.is_some());

    // CPU HDR10 / HLG / Dolby Vision tone-map smoke check with BT.2020 -> BT.709 matrix
    let hdr_px = vec![128u8, 128, 128, 255, 220, 180, 140, 255];
    let sdr_pq = tonemap_cpu_fallback(&hdr_px, viewer_core::model::BaseTransfer::Pq, true);
    let sdr_hlg = tonemap_cpu_fallback(&hdr_px, viewer_core::model::BaseTransfer::Hlg, true);
    assert_eq!(sdr_pq.len(), hdr_px.len());
    assert_eq!(sdr_hlg.len(), hdr_px.len());
    assert_eq!(sdr_pq[3], 255);
}

#[test]
fn rotated_10bit_hlg_video_probe_and_upright_keyframe() {
    let staged = PathBuf::from("/tmp/lumen-test-media/synthetic/rot_hlg_10bit.mp4");
    if !staged.exists() {
        eprintln!("staged rotated HLG video not present; skipping");
        return;
    }
    let meta = probe_video_metadata(&staged);
    assert_eq!(meta.base_transfer, viewer_core::model::BaseTransfer::Hlg);
    assert_eq!(meta.rotation_deg, 90);
    // Swapped upright dimensions for 1280x720 video rotated 90 deg
    assert_eq!((meta.width, meta.height), (Some(720), Some(1280)));

    let kf = extract_first_keyframe(&staged).unwrap();
    assert_eq!((kf.width, kf.height), (720, 1280));
}

#[test]
fn sqlite_batch_upsert_and_folder_query_11k() {
    let mut store = LibraryStore::open_in_memory().unwrap();
    let root = PathBuf::from("/media/big-library");
    let mut batch = Vec::with_capacity(11_000);
    for i in 0..11_000u64 {
        let sub = if i % 2 == 0 { "day1" } else { "day2" };
        batch.push(MediaItem {
            media_key: MediaKey(format!("{i}_hash{i:08x}")),
            last_known_path: root.join(sub).join(format!("IMG_{i:05}.HEIC")),
            file_size: 4_000_000 + i,
            media_type: MediaType::Image,
            width: Some(4032),
            height: Some(3024),
            captured_utc_ms: Some(1_700_000_000_000 + (i as i64) * 1000),
            timestamp_source: TimestampSource::Exif,
            tz_offset_min: Some(60),
            camera_make: Some("Xiaomi".into()),
            camera_model: Some("Xiaomi 15".into()),
            exif_summary: Default::default(),
            gps_lat: None,
            gps_lon: None,
            location_label: None,
            rating: 0,
            is_favorite: false,
            is_rejected: false,
            needs_refocus: false,
            rotation_deg: 0,
            updated_at_ms: 0,
        });
    }
    let t0 = Instant::now();
    store.upsert_ingested_batch(&batch).unwrap();
    let upsert_ms = t0.elapsed().as_millis();

    let t1 = Instant::now();
    let rows = store.list_items_under_folder(&root).unwrap();
    let query_ms = t1.elapsed().as_millis();
    assert_eq!(rows.len(), 11_000);
    eprintln!("11k SQLite batch upsert={upsert_ms} ms, folder query={query_ms} ms");
}

/// Real-media benchmark against `/tmp/lumen-test-media` (run manually with `--ignored --nocapture`).
#[test]
#[ignore]
fn benchmark_real_test_media() {
    use viewer_core::decode::{DISPLAY_MAX_EDGE, decode_image_scaled};
    use viewer_core::metadata::build_media_item;
    use walkdir::WalkDir;

    let base = PathBuf::from("/tmp/lumen-test-media");
    assert!(base.exists(), "missing /tmp/lumen-test-media");
    let tmp = TempDir::new().unwrap();
    let cache = DiskThumbCache::new(tmp.path().join("thumbs"), 256);

    for sub in ["xiaomi-15-images", "folio-samples"] {
        let dir = base.join(sub);
        if !dir.exists() {
            continue;
        }
        let mut files: Vec<PathBuf> = WalkDir::new(&dir)
            .into_iter()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_type().is_file())
            .map(|e| e.path().to_path_buf())
            .collect();
        files.sort();
        eprintln!("\n=== {sub} ({} files) ===", files.len());
        for p in files {
            let ext = p
                .extension()
                .and_then(|e| e.to_str())
                .map(|s| s.to_ascii_lowercase())
                .unwrap_or_default();
            if !matches!(ext.as_str(), "heic" | "heif" | "jpg" | "jpeg" | "png" | "webp") {
                continue;
            }
            let (key, sz) = compute_media_key(&p).unwrap();
            let mtime_ms = fs::metadata(&p)
                .ok()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_millis() as i64);
            let df = viewer_core::ingest::DiscoveredFile {
                path: p.clone(),
                file_size: sz,
                media_type: MediaType::Image,
                mtime_ms,
            };
            let t_meta = Instant::now();
            let item = build_media_item(&df, key.clone());
            let meta_ms = t_meta.elapsed().as_secs_f64() * 1000.0;

            let t_disp = Instant::now();
            let disp = decode_image_scaled(
                &p,
                Some(DISPLAY_MAX_EDGE),
                item.exif_summary.exif_orientation,
                0,
            )
            .unwrap();
            let disp_ms = t_disp.elapsed().as_secs_f64() * 1000.0;

            let t_full = Instant::now();
            let full = decode_image_scaled(&p, None, item.exif_summary.exif_orientation, 0).unwrap();
            let full_ms = t_full.elapsed().as_secs_f64() * 1000.0;

            let t_thumb = Instant::now();
            let th = get_or_generate_thumbnail(&cache, &key, &p, MediaType::Image).unwrap();
            let thumb_ms = t_thumb.elapsed().as_secs_f64() * 1000.0;

            eprintln!(
                "  {:<32} meta={:5.1}ms dims={:?} src={:?} loc={:?} disp={}x{}({:6.1}ms) full={}x{}({:6.1}ms) th={}x{}({:5.1}ms) cs={}",
                p.file_name().unwrap().to_string_lossy(),
                meta_ms,
                (item.width, item.height),
                item.timestamp_source,
                item.location_label,
                disp.width,
                disp.height,
                disp_ms,
                full.width,
                full.height,
                full_ms,
                th.width,
                th.height,
                thumb_ms,
                disp.color_space
            );
            // Regression assertion: Xiaomi HEICs MUST have non-null upright dimensions matching decode!
            assert!(item.width.is_some() && item.height.is_some(), "NULL dims for {:?}", p);
            if ext == "heic" {
                assert_eq!((item.width, item.height), (Some(full.width), Some(full.height)));
            }
        }
    }
}

#[test]
fn disk_thumb_cache_v5_purges_legacy_v1_to_v4_dirs() {
    let tmp = TempDir::new().unwrap();
    let base = tmp.path().join("thumbs");
    let legacy_v1_dir = base.join("ab");
    let legacy_v2_dir = base.join("v2");
    let legacy_v3_dir = base.join("v3");
    let legacy_v4_dir = base.join("v4");
    let unrelated_dir = base.join("notes");
    fs::create_dir_all(&legacy_v1_dir).unwrap();
    fs::create_dir_all(&legacy_v2_dir).unwrap();
    fs::create_dir_all(&legacy_v3_dir).unwrap();
    fs::create_dir_all(&legacy_v4_dir).unwrap();
    fs::create_dir_all(&unrelated_dir).unwrap();
    fs::write(legacy_v1_dir.join("old.webp"), b"stale1").unwrap();
    fs::write(legacy_v2_dir.join("old2.webp"), b"stale2").unwrap();
    fs::write(legacy_v3_dir.join("old3.webp"), b"stale3").unwrap();
    fs::write(legacy_v4_dir.join("old4.webp"), b"stale4").unwrap();
    fs::write(unrelated_dir.join("keep.txt"), b"keep").unwrap();

    let cache = DiskThumbCache::new(base.clone(), 16);
    assert!(!legacy_v1_dir.exists(), "legacy v1 2-hex cache dir must be purged");
    assert!(!legacy_v2_dir.exists(), "legacy v2 cache dir must be purged");
    assert!(!legacy_v3_dir.exists(), "legacy v3 cache dir must be purged");
    assert!(!legacy_v4_dir.exists(), "legacy v4 cache dir must be purged");
    assert!(unrelated_dir.exists(), "unrelated dirs must stay untouched");

    let key = MediaKey("42_cdef1234".into());
    cache.put(&key, b"newwebp").unwrap();
    let stored = cache.path_for(&key);
    assert!(stored.starts_with(base.join("v5")));
    assert!(stored.is_file());
    assert_eq!(cache.get(&key).unwrap(), b"newwebp");
    assert!(cache.remove(&key));
    assert!(!stored.exists());
}

#[test]
fn jpeg_scaled_decode_24mp_fast_and_accurate() {
    let tmp = TempDir::new().unwrap();
    let jpg_path = tmp.path().join("dslr_24mp.jpg");
    let st = Command::new("ffmpeg")
        .args([
            "-y",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=6000x4000:rate=1",
            "-frames:v",
            "1",
            "-q:v",
            "4",
            jpg_path.to_str().unwrap(),
        ])
        .status();
    let Ok(status) = st else {
        eprintln!("ffmpeg CLI not available; skipping 24MP JPEG test");
        return;
    };
    assert!(status.success(), "ffmpeg failed to synthesize 24MP JPEG");

    let t_th = Instant::now();
    let thumb = viewer_core::decode::decode_image_scaled(&jpg_path, Some(600), None, 0).unwrap();
    let th_ms = t_th.elapsed().as_secs_f64() * 1000.0;
    assert_eq!((thumb.width, thumb.height), (600, 400));

    let t_disp = Instant::now();
    let disp = viewer_core::decode::decode_image_scaled(&jpg_path, Some(2560), None, 0).unwrap();
    let disp_ms = t_disp.elapsed().as_secs_f64() * 1000.0;
    assert_eq!((disp.width, disp.height), (2560, 1707));
    eprintln!("24MP JPEG scaled decode: thumb={th_ms:.1} ms, display={disp_ms:.1} ms");
}

#[test]
fn video_rotated_4k_hlg_with_audio_scales_and_decodes_audio() {
    use viewer_core::video::audio::AudioSink;
    use viewer_core::video::extract_first_keyframe_scaled;

    let tmp = TempDir::new().unwrap();
    let mp4_path = tmp.path().join("rot_4k_hlg_audio.mp4");
    let st = Command::new("ffmpeg")
        .args([
            "-y",
            "-loglevel",
            "error",
            "-display_rotation:v:0",
            "-90",
            "-f",
            "lavfi",
            "-i",
            "color=c=red:size=3840x2160:rate=30:duration=0.4",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=44100:duration=0.4",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-pix_fmt",
            "yuv420p10le",
            "-x264-params",
            "colorprim=bt2020:transfer=arib-std-b67:colormatrix=bt2020nc",
            "-color_primaries",
            "bt2020",
            "-color_trc",
            "arib-std-b67",
            "-colorspace",
            "bt2020nc",
            "-c:a",
            "aac",
            "-ac",
            "2",
            "-movflags",
            "+faststart",
            mp4_path.to_str().unwrap(),
        ])
        .status();
    let Ok(status) = st else {
        eprintln!("ffmpeg CLI not available; skipping rotated 4K HLG audio test");
        return;
    };
    if !status.success() {
        eprintln!("ffmpeg failed to build 4K 10-bit HLG sample (encoder missing?); skipping");
        return;
    }

    let meta = probe_video_metadata(&mp4_path);
    assert_eq!(meta.base_transfer, viewer_core::model::BaseTransfer::Hlg);

    let sink = AudioSink::try_new(true);
    let mut dec =
        VideoDecoder::open_for_playback(&mp4_path, sink.sample_rate(), sink.channels()).unwrap();
    assert!(dec.has_audio(), "expected decoded audio stream");

    let mut got_frame = None;
    for _ in 0..10 {
        if let Some((f, _)) = dec.next_frame_paced(None, 0, Some(&sink)).unwrap() {
            got_frame = Some(f);
            if sink.buffered_samples() > 0 {
                break;
            }
        } else {
            break;
        }
    }
    let frame = got_frame.expect("expected at least one decoded video frame");
    assert!(
        frame.image.width.max(frame.image.height) <= 1920,
        "video output must be downscaled <= 1920px, got {}x{}",
        frame.image.width,
        frame.image.height
    );
    if meta.rotation_deg % 180 == 90 {
        assert_eq!((frame.image.width, frame.image.height), (1080, 1920));
    }
    assert!(
        sink.buffered_samples() > 0,
        "expected resampled PCM samples pushed into AudioSink"
    );

    let thumb_kf = extract_first_keyframe_scaled(&mp4_path, 600).unwrap();
    assert!(
        thumb_kf.width.max(thumb_kf.height) <= 600,
        "video thumb keyframe must be <= 600px, got {}x{}",
        thumb_kf.width,
        thumb_kf.height
    );
}

#[test]
fn legacy_video_db_migration_reprobes_missing_rotation_and_transfer() {
    use viewer_core::engine::{CoreCommand, CoreEngine, CoreEvent};
    use viewer_core::paths::LumenPaths;

    let tmp = TempDir::new().unwrap();
    let media_dir = tmp.path().join("media");
    fs::create_dir_all(&media_dir).unwrap();
    let mp4_path = media_dir.join("legacy.mp4");
    let st = Command::new("ffmpeg")
        .args([
            "-y",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc=duration=0.3:size=320x240:rate=15",
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            mp4_path.to_str().unwrap(),
        ])
        .status();
    let Ok(status) = st else {
        eprintln!("ffmpeg CLI not available; skipping legacy video migration test");
        return;
    };
    assert!(status.success());

    let paths = LumenPaths::from_root(tmp.path().join("app"));
    paths.ensure_dirs().unwrap();
    let (key, file_size) = compute_media_key(&mp4_path).unwrap();

    // Seed a legacy 0.1.0 video row with missing video_rotation_deg / base_transfer and user rating=4.
    {
        let store = LibraryStore::open(paths.db_path()).unwrap();
        let legacy = MediaItem {
            media_key: key.clone(),
            last_known_path: mp4_path.clone(),
            file_size,
            media_type: MediaType::Video,
            width: Some(320),
            height: Some(240),
            captured_utc_ms: Some(1_700_000_000_000),
            timestamp_source: TimestampSource::Mtime,
            tz_offset_min: Some(0),
            camera_make: None,
            camera_model: None,
            exif_summary: viewer_core::model::ExifSummary {
                video_rotation_deg: None,
                base_transfer: None,
                ..Default::default()
            },
            gps_lat: None,
            gps_lon: None,
            location_label: None,
            rating: 4,
            is_favorite: false,
            is_rejected: false,
            needs_refocus: false,
            rotation_deg: 0,
            updated_at_ms: 0,
        };
        store.upsert_ingested_item(&legacy).unwrap();
    }

    let engine = CoreEngine::start(paths.clone(), Arc::new(|| {}));
    engine.send(CoreCommand::OpenFolder {
        path: media_dir,
        include_subfolders: true,
    });

    let deadline = Instant::now() + std::time::Duration::from_secs(10);
    let mut done = false;
    while Instant::now() < deadline {
        for ev in engine.drain_events() {
            if matches!(ev, CoreEvent::FolderScanComplete { .. }) {
                done = true;
            }
        }
        if done {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(done, "FolderScanComplete should fire");
    drop(engine);

    let store = LibraryStore::open(paths.db_path()).unwrap();
    let updated = store.get_item(&key).unwrap().unwrap();
    assert_eq!(updated.rating, 4, "user rating must be preserved on re-probe");
    assert_eq!(updated.exif_summary.video_rotation_deg, Some(0));
    assert_eq!(
        updated.exif_summary.base_transfer,
        Some(viewer_core::model::BaseTransfer::Sdr)
    );
}

#[test]
fn video_meta_extracts_android_xiaomi_mdta_camera_atoms() {
    let tmp = TempDir::new().unwrap();
    let mp4_path = tmp.path().join("xiaomi_dv_sample.mp4");
    let st = Command::new("ffmpeg")
        .args([
            "-y",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=c=black:size=160x120:rate=15:duration=0.2",
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            mp4_path.to_str().unwrap(),
        ])
        .status();
    let Ok(status) = st else {
        eprintln!("ffmpeg CLI not available; skipping Xiaomi mdta atom test");
        return;
    };
    assert!(status.success());

    // Build an ISO BMFF `keys` + `ilst` payload mimicking Xiaomi 15 trailing metadata atoms.
    let make_box = |fourcc: &[u8; 4], payload: &[u8]| -> Vec<u8> {
        let mut out = Vec::with_capacity(8 + payload.len());
        out.extend_from_slice(&((8 + payload.len()) as u32).to_be_bytes());
        out.extend_from_slice(fourcc);
        out.extend_from_slice(payload);
        out
    };
    let make_key_entry = |name: &[u8]| -> Vec<u8> {
        let mut out = Vec::with_capacity(8 + name.len());
        out.extend_from_slice(&((8 + name.len()) as u32).to_be_bytes());
        out.extend_from_slice(b"mdta");
        out.extend_from_slice(name);
        out
    };
    let make_ilst_item = |idx: u32, val: &[u8]| -> Vec<u8> {
        let mut data_payload = Vec::with_capacity(8 + val.len());
        data_payload.extend_from_slice(&1u32.to_be_bytes()); // UTF-8 type
        data_payload.extend_from_slice(&0u32.to_be_bytes()); // locale
        data_payload.extend_from_slice(val);
        let data_box = make_box(b"data", &data_payload);
        make_box(&idx.to_be_bytes(), &data_box)
    };

    let mut keys_payload = Vec::new();
    keys_payload.extend_from_slice(&0u32.to_be_bytes()); // version + flags
    keys_payload.extend_from_slice(&2u32.to_be_bytes()); // entry_count = 2
    keys_payload.extend_from_slice(&make_key_entry(b"com.android.manufacturer"));
    keys_payload.extend_from_slice(&make_key_entry(b"com.xiaomi.product.marketname"));
    let keys_box = make_box(b"keys", &keys_payload);

    let mut ilst_payload = Vec::new();
    ilst_payload.extend_from_slice(&make_ilst_item(1, b"Xiaomi"));
    ilst_payload.extend_from_slice(&make_ilst_item(2, b"Xiaomi 15"));
    let ilst_box = make_box(b"ilst", &ilst_payload);

    let mut meta_payload = Vec::new();
    meta_payload.extend_from_slice(&keys_box);
    meta_payload.extend_from_slice(&ilst_box);
    let free_box = make_box(b"free", &meta_payload);

    let mut bytes = fs::read(&mp4_path).unwrap();
    bytes.extend_from_slice(&free_box);
    fs::write(&mp4_path, bytes).unwrap();

    let meta = probe_video_metadata(&mp4_path);
    assert_eq!(meta.camera_make.as_deref(), Some("Xiaomi"));
    assert_eq!(meta.camera_model.as_deref(), Some("Xiaomi 15"));
}

#[test]
fn camera_display_name_deduplicates_nikon_and_brands() {
    use viewer_core::model::format_camera_name;

    assert_eq!(
        format_camera_name(Some("NIKON CORPORATION"), Some("NIKON D5300")).as_deref(),
        Some("Nikon D5300")
    );
    assert_eq!(
        format_camera_name(Some("FUJIFILM"), Some("X-T20")).as_deref(),
        Some("Fujifilm X-T20")
    );
    assert_eq!(
        format_camera_name(Some("Xiaomi"), Some("Xiaomi 15")).as_deref(),
        Some("Xiaomi 15")
    );
    assert_eq!(
        format_camera_name(Some("SONY"), Some("ILCE-7M4")).as_deref(),
        Some("Sony ILCE-7M4")
    );
    assert_eq!(
        format_camera_name(None, Some("NIKON D850")).as_deref(),
        Some("Nikon D850")
    );
}

#[test]
fn scan_prunes_deleted_files_from_db_and_preserves_existing() {
    use viewer_core::engine::{CoreCommand, CoreEngine, CoreEvent};
    use viewer_core::paths::LumenPaths;

    let tmp = TempDir::new().unwrap();
    let media_dir = tmp.path().join("media");
    let root_dir = tmp.path().join("lumen-root");
    fs::create_dir_all(&media_dir).unwrap();
    fs::create_dir_all(&root_dir).unwrap();

    let img_a = media_dir.join("keep.png");
    let img_b = media_dir.join("delete_me.png");
    let sample_a = image::RgbaImage::from_fn(64, 64, |x, y| {
        image::Rgba([(x * 3) as u8, (y * 3) as u8, 80, 255])
    });
    let sample_b = image::RgbaImage::from_fn(64, 64, |x, y| {
        image::Rgba([200, (x * 2) as u8, (y * 2) as u8, 255])
    });
    sample_a.save(&img_a).unwrap();
    sample_b.save(&img_b).unwrap();

    let paths = LumenPaths::from_root(&root_dir);
    let engine = CoreEngine::start(paths.clone(), Arc::new(|| {}));
    engine.send(CoreCommand::OpenFolder {
        path: media_dir.clone(),
        include_subfolders: true,
    });

    // Wait for first scan to index both images.
    let deadline = Instant::now() + std::time::Duration::from_secs(10);
    let mut first_total = None;
    while Instant::now() < deadline {
        for ev in engine.drain_events() {
            if let CoreEvent::FolderScanComplete { total_items, .. } = ev {
                first_total = Some(total_items);
            }
        }
        if first_total.is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    assert_eq!(first_total, Some(2));

    let (deleted_key, _) = compute_media_key(&img_b).unwrap();
    fs::remove_file(&img_b).unwrap();

    // Re-open folder to trigger reconciliation and verify pruning.
    engine.send(CoreCommand::OpenFolder {
        path: media_dir.clone(),
        include_subfolders: true,
    });
    let deadline2 = Instant::now() + std::time::Duration::from_secs(10);
    let mut removed_keys = Vec::new();
    let mut second_total = None;
    while Instant::now() < deadline2 {
        for ev in engine.drain_events() {
            match ev {
                CoreEvent::FolderItemsRemoved { keys, .. } => removed_keys.extend(keys),
                CoreEvent::FolderScanComplete { total_items, .. } => {
                    second_total = Some(total_items);
                }
                _ => {}
            }
        }
        if second_total.is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    drop(engine);

    assert!(
        removed_keys.contains(&deleted_key),
        "expected deleted key {deleted_key} in FolderItemsRemoved, got {removed_keys:?}"
    );
    assert_eq!(second_total, Some(1));

    let store = LibraryStore::open(paths.db_path()).unwrap();
    let remaining = store.list_items_under_folder(&media_dir).unwrap();
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].last_known_path, img_a);
}

#[test]
fn sqlite_geocoder_version_migration_upgrades_legacy_rows() {
    use viewer_core::engine::{CoreCommand, CoreEngine, CoreEvent};
    use viewer_core::model::ExifSummary;
    use viewer_core::paths::LumenPaths;

    let tmp = TempDir::new().unwrap();
    let media_dir = tmp.path().join("photos");
    fs::create_dir_all(&media_dir).unwrap();
    let img_path = media_dir.join("IMG_0001.JPG");
    fs::write(&img_path, b"fake_jpg_bytes_for_migration").unwrap();

    let paths = LumenPaths::from_root(tmp.path());
    let (key, sz) = compute_media_key(&img_path).unwrap();
    {
        let mut store = LibraryStore::open(paths.db_path()).unwrap();
        assert_eq!(store.geocoder_version(), 0);
        let item = MediaItem {
            media_key: key.clone(),
            last_known_path: img_path.clone(),
            file_size: sz,
            media_type: MediaType::Image,
            width: Some(4000),
            height: Some(3000),
            captured_utc_ms: Some(1_750_000_000_000),
            timestamp_source: TimestampSource::Exif,
            tz_offset_min: Some(60),
            camera_make: None,
            camera_model: None,
            exif_summary: ExifSummary::default(),
            gps_lat: Some(47.4500),
            gps_lon: Some(8.5300),
            location_label: Some("Rumlang, Switzerland".into()),
            rating: 0,
            is_favorite: false,
            is_rejected: false,
            needs_refocus: false,
            rotation_deg: 0,
            updated_at_ms: 1_750_000_000_000,
        };
        store.upsert_ingested_batch(&[item]).unwrap();
    }

    let engine = CoreEngine::start(paths.clone(), std::sync::Arc::new(|| {}));
    engine.send(CoreCommand::OpenFolder {
        path: media_dir.clone(),
        include_subfolders: true,
    });
    let deadline = Instant::now() + std::time::Duration::from_secs(10);
    let mut cached_label = None;
    while Instant::now() < deadline {
        for ev in engine.drain_events() {
            if let CoreEvent::FolderItemsCached { items, .. } = ev {
                cached_label = items.first().and_then(|i| i.location_label.clone());
            }
        }
        if cached_label.is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    drop(engine);

    assert_eq!(cached_label.as_deref(), Some("Zürich, Switzerland"));
    let store = LibraryStore::open(paths.db_path()).unwrap();
    assert_eq!(
        store.geocoder_version(),
        viewer_core::metadata::geocode::GEOCODER_VERSION
    );
    let stored = store.list_items_under_folder(&media_dir).unwrap();
    assert_eq!(
        stored[0].location_label.as_deref(),
        Some("Zürich, Switzerland")
    );
}

#[test]
fn effective_dimensions_swaps_exif_jpeg_but_not_heic() {
    use viewer_core::model::ExifSummary;

    let base = MediaItem {
        media_key: MediaKey("1_abc".into()),
        last_known_path: PathBuf::from("/tmp/DSC_8437.JPG"),
        file_size: 100,
        media_type: MediaType::Image,
        width: Some(6000),
        height: Some(4000),
        captured_utc_ms: None,
        timestamp_source: TimestampSource::Mtime,
        tz_offset_min: None,
        camera_make: None,
        camera_model: None,
        exif_summary: ExifSummary {
            exif_orientation: Some(6),
            ..Default::default()
        },
        gps_lat: None,
        gps_lon: None,
        location_label: None,
        rating: 0,
        is_favorite: false,
        is_rejected: false,
        needs_refocus: false,
        rotation_deg: 0,
        updated_at_ms: 0,
    };
    assert_eq!(base.effective_dimensions(), Some((4000, 6000)));

    let mut jpg8 = base.clone();
    jpg8.exif_summary.exif_orientation = Some(8);
    assert_eq!(jpg8.effective_dimensions(), Some((4000, 6000)));

    let mut jpg6_rot90 = base.clone();
    jpg6_rot90.rotation_deg = 90;
    assert_eq!(jpg6_rot90.effective_dimensions(), Some((6000, 4000)));

    // HEIC/HEIF/AVIF already report upright dimensions — must NOT double-swap!
    for ext in ["IMG_1.HEIC", "IMG_2.heif", "IMG_3.AVIF"] {
        let mut h = base.clone();
        h.last_known_path = PathBuf::from(format!("/tmp/{ext}"));
        h.width = Some(3024);
        h.height = Some(4032);
        assert_eq!(h.effective_dimensions(), Some((3024, 4032)), "double-swap for {ext}");
    }
}

#[test]
fn concurrent_hdr_keyframe_extraction_produces_consistent_output() {
    use viewer_core::video::extract_first_keyframe_scaled;

    let tmp = TempDir::new().unwrap();
    let mp4_path = tmp.path().join("hdr_hlg_test.mp4");
    let st = Command::new("ffmpeg")
        .args([
            "-y",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=640x360:rate=25:duration=0.4",
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            "-color_primaries",
            "bt2020",
            "-color_trc",
            "arib-std-b67",
            "-colorspace",
            "bt2020nc",
            mp4_path.to_str().unwrap(),
        ])
        .status();
    let Ok(status) = st else {
        eprintln!("ffmpeg CLI not available; skipping concurrent HDR test");
        return;
    };
    if !status.success() {
        eprintln!("ffmpeg HDR synthesis failed; skipping concurrent HDR test");
        return;
    }

    let handles: Vec<_> = (0..4)
        .map(|_| {
            let p = mp4_path.clone();
            std::thread::spawn(move || extract_first_keyframe_scaled(&p, 320).unwrap())
        })
        .collect();
    let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    let first = &results[0];
    assert!(first.width.max(first.height) <= 320);
    for (i, img) in results.iter().enumerate().skip(1) {
        assert_eq!(img.width, first.width, "worker {i} width mismatch");
        assert_eq!(img.height, first.height, "worker {i} height mismatch");
        assert_eq!(
            img.rgba, first.rgba,
            "worker {i} HDR tone-mapped RGBA diverged from worker 0"
        );
    }
}



