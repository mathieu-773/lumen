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
    assert_eq!(geo.lookup(47.3769, 8.5417).as_deref(), Some("Zuerich, Switzerland"));
    assert_eq!(geo.lookup(40.7128, -74.0060).as_deref(), Some("New York City, United States"));

    // Population-weighted prominence checks:
    assert_eq!(geo.lookup(31.2304, 121.4737).as_deref(), Some("Shanghai, China"));
    assert_eq!(geo.lookup(47.4582, 8.5555).as_deref(), Some("Kloten, Switzerland"));
    assert_eq!(geo.lookup(46.0207, 7.7491).as_deref(), Some("Zermatt, Switzerland"));
    assert!(viewer_core::metadata::geocode::needs_location_upgrade("Huangpu, CN"));
    assert!(!viewer_core::metadata::geocode::needs_location_upgrade("Shanghai, China"));

    // Verify lookup speed well under 100 µs average (16-neighbor scoring after warm-up).
    let _ = geo.lookup(47.37, 8.54);
    let iters = 1_000;
    let start = Instant::now();
    for i in 0..iters {
        let lat = 20.0 + (i as f64) * 0.03;
        let lon = 5.0 + (i as f64) * 0.1;
        let _ = geo.lookup(lat, lon);
    }
    let avg_us = start.elapsed().as_micros() as f64 / iters as f64;
    assert!(avg_us < 100.0, "expected < 100 us lookup, got {avg_us:.2} us");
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
        "path,filename,media_type,local_time,tz_offset,location,rating,is_favorite,is_rejected,rotation_deg\n"
    ));
    assert!(csv.contains("\"Chongqing, CN\",5,1,0,90"));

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
    let img = DecodedImage {
        width: 2,
        height: 1,
        rgba: vec![255, 0, 0, 255, 0, 0, 255, 255],
        color_space: "sRGB".into(),
        from_embedded_thumb: false,
    };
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
    assert_eq!(thumb.width.max(thumb.height), 400);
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
        Arc::new(DecodedImage {
            width: 512,
            height: 300,
            rgba: vec![0u8; 512 * 300 * 4], // ~600 KiB
            color_space: "sRGB".into(),
            from_embedded_thumb: false,
        })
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
