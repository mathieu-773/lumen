//! Deterministic synthetic sample library and procedural RGBA8 images for headless `--scene`
//! previews and automated UI tests.

use std::collections::HashMap;
use std::path::PathBuf;

use chrono::{TimeZone, Utc};
use rune::Pixels;
use viewer_core::model::{
    ExifSummary, HdrTransfer, MediaItem, MediaKey, MediaType, TimestampSource,
};

pub struct DemoDataset {
    pub items: Vec<MediaItem>,
    pub thumbs: HashMap<MediaKey, Pixels>,
    pub fulls: HashMap<MediaKey, Pixels>,
}

/// Generate a rich synthetic travel library matching the specification scenarios:
/// Chongqing (Xiaomi 15 HEIC/Dolby Vision), Zurich (Fujifilm), panoramic 16:9 shot,
/// WhatsApp filename-fallback JPEG, rotated photo, and rejected photo.
pub fn build_demo_dataset() -> DemoDataset {
    let specs: Vec<(
        &str,
        &str,
        MediaType,
        u32,
        u32,
        i64,
        TimestampSource,
        Option<i32>,
        Option<&str>,
        Option<&str>,
        Option<&str>,
        ExifSummary,
        u8,
        bool,
        bool,
        u16,
        [u8; 3],
        [u8; 3],
    )> = vec![
        (
            "demo_01_cq_night",
            "IMG_4821.HEIC",
            MediaType::Image,
            4032,
            3024,
            Utc.with_ymd_and_hms(2026, 10, 4, 11, 42, 0).unwrap().timestamp_millis(),
            TimestampSource::Exif,
            Some(480),
            Some("Xiaomi"),
            Some("Xiaomi 15"),
            Some("Chongqing, China"),
            ExifSummary {
                format_badge: Some("HEIC".into()),
                focal_length_mm: Some(23.0),
                aperture_f: Some(1.6),
                shutter_speed: Some("1/120s".into()),
                iso: Some(320),
                color_space: Some("Display P3 -> sRGB".into()),
                ..Default::default()
            },
            4,
            true,
            false,
            0,
            [26, 46, 86],
            [235, 118, 62],
        ),
        (
            "demo_02_cq_river",
            "IMG_4822.HEIC",
            MediaType::Image,
            4032,
            3024,
            Utc.with_ymd_and_hms(2026, 10, 4, 11, 48, 0).unwrap().timestamp_millis(),
            TimestampSource::Exif,
            Some(480),
            Some("Xiaomi"),
            Some("Xiaomi 15"),
            Some("Chongqing, China"),
            ExifSummary {
                format_badge: Some("HEIC".into()),
                focal_length_mm: Some(60.0),
                aperture_f: Some(2.0),
                shutter_speed: Some("1/60s".into()),
                iso: Some(500),
                color_space: Some("Display P3 -> sRGB".into()),
                ..Default::default()
            },
            3,
            false,
            false,
            0,
            [18, 34, 62],
            [62, 168, 210],
        ),
        (
            "demo_03_cq_pano",
            "PANO_4823.HEIC",
            MediaType::Image,
            5120,
            2400,
            Utc.with_ymd_and_hms(2026, 10, 4, 12, 10, 0).unwrap().timestamp_millis(),
            TimestampSource::Exif,
            Some(480),
            Some("Xiaomi"),
            Some("Xiaomi 15"),
            Some("Chongqing, China"),
            ExifSummary {
                format_badge: Some("HEIC".into()),
                focal_length_mm: Some(14.0),
                aperture_f: Some(2.2),
                shutter_speed: Some("1/250s".into()),
                iso: Some(100),
                color_space: Some("Display P3 -> sRGB".into()),
                ..Default::default()
            },
            5,
            true,
            false,
            0,
            [40, 28, 72],
            [246, 162, 92],
        ),
        (
            "demo_04_cq_dv",
            "VID_20261004_201500.mp4",
            MediaType::Video,
            3840,
            2160,
            Utc.with_ymd_and_hms(2026, 10, 4, 12, 15, 0).unwrap().timestamp_millis(),
            TimestampSource::Exif,
            Some(480),
            Some("Xiaomi"),
            Some("Xiaomi 15"),
            Some("Chongqing, China"),
            ExifSummary {
                format_badge: Some("MP4 · DV".into()),
                duration_ms: Some(14_000),
                fps: Some(60.0),
                video_codec: Some("HEVC".into()),
                hdr_transfer: Some(HdrTransfer::DolbyVision),
                ..Default::default()
            },
            0,
            false,
            false,
            0,
            [14, 24, 38],
            [128, 72, 198],
        ),
        (
            "demo_05_cq_reject",
            "IMG_4825.HEIC",
            MediaType::Image,
            4032,
            3024,
            Utc.with_ymd_and_hms(2026, 10, 4, 12, 22, 0).unwrap().timestamp_millis(),
            TimestampSource::Exif,
            Some(480),
            Some("Xiaomi"),
            Some("Xiaomi 15"),
            Some("Chongqing, China"),
            ExifSummary {
                format_badge: Some("HEIC".into()),
                focal_length_mm: Some(23.0),
                aperture_f: Some(1.6),
                shutter_speed: Some("1/15s".into()),
                iso: Some(1600),
                ..Default::default()
            },
            0,
            false,
            true,
            0,
            [52, 42, 44],
            [118, 92, 96],
        ),
        (
            "demo_06_wa_strip",
            "IMG-20261005-WA0014.jpg",
            MediaType::Image,
            1600,
            1200,
            Utc.with_ymd_and_hms(2026, 10, 5, 12, 0, 0).unwrap().timestamp_millis(),
            TimestampSource::Filename,
            None,
            None,
            None,
            None,
            ExifSummary {
                format_badge: Some("JPG".into()),
                ..Default::default()
            },
            2,
            false,
            false,
            0,
            [36, 72, 68],
            [140, 206, 152],
        ),
        (
            "demo_07_taipei_rot",
            "DSCF1042.JPG",
            MediaType::Image,
            6240,
            4160,
            Utc.with_ymd_and_hms(2026, 10, 5, 8, 30, 0).unwrap().timestamp_millis(),
            TimestampSource::Exif,
            Some(480),
            Some("FUJIFILM"),
            Some("X-T5"),
            Some("Taipei, Taiwan"),
            ExifSummary {
                format_badge: Some("JPG".into()),
                focal_length_mm: Some(35.0),
                aperture_f: Some(2.0),
                shutter_speed: Some("1/1000s".into()),
                iso: Some(160),
                ..Default::default()
            },
            5,
            true,
            false,
            90,
            [24, 62, 104],
            [238, 198, 132],
        ),
        (
            "demo_08_zh_lake",
            "DSCF1088.JPG",
            MediaType::Image,
            6240,
            4160,
            Utc.with_ymd_and_hms(2026, 10, 12, 14, 15, 0).unwrap().timestamp_millis(),
            TimestampSource::Exif,
            Some(120),
            Some("FUJIFILM"),
            Some("X-T5"),
            Some("Zürich, Switzerland"),
            ExifSummary {
                format_badge: Some("JPG".into()),
                focal_length_mm: Some(23.0),
                aperture_f: Some(4.0),
                shutter_speed: Some("1/500s".into()),
                iso: Some(125),
                ..Default::default()
            },
            4,
            false,
            false,
            0,
            [38, 86, 136],
            [182, 214, 240],
        ),
        (
            "demo_09_zh_mov",
            "DSCF1090.MOV",
            MediaType::Video,
            3840,
            2160,
            Utc.with_ymd_and_hms(2026, 10, 12, 14, 22, 0).unwrap().timestamp_millis(),
            TimestampSource::Exif,
            Some(120),
            Some("FUJIFILM"),
            Some("X-T5"),
            Some("Zürich, Switzerland"),
            ExifSummary {
                format_badge: Some("MOV · HLG".into()),
                duration_ms: Some(28_000),
                fps: Some(29.97),
                video_codec: Some("HEVC".into()),
                hdr_transfer: Some(HdrTransfer::Hlg),
                ..Default::default()
            },
            3,
            false,
            false,
            0,
            [22, 54, 78],
            [102, 184, 172],
        ),
        (
            "demo_10_alps",
            "DSCF1102.JPG",
            MediaType::Image,
            6240,
            4160,
            Utc.with_ymd_and_hms(2026, 10, 12, 15, 5, 0).unwrap().timestamp_millis(),
            TimestampSource::Exif,
            Some(120),
            Some("FUJIFILM"),
            Some("X-T5"),
            Some("Lucerne, Switzerland"),
            ExifSummary {
                format_badge: Some("JPG".into()),
                focal_length_mm: Some(50.0),
                aperture_f: Some(2.8),
                shutter_speed: Some("1/800s".into()),
                iso: Some(200),
                ..Default::default()
            },
            4,
            true,
            false,
            0,
            [32, 48, 72],
            [236, 226, 212],
        ),
    ];

    let mut items = Vec::with_capacity(specs.len());
    let mut thumbs = HashMap::new();
    let mut fulls = HashMap::new();

    for (idx, sp) in specs.into_iter().enumerate() {
        let key = MediaKey(format!("1024_{}", sp.0));
        let item = MediaItem {
            media_key: key.clone(),
            last_known_path: PathBuf::from(format!("/home/user/Trips/2026-10/{}", sp.1)),
            file_size: 2_800_000 + (idx as u64) * 640_000,
            media_type: sp.2,
            width: Some(sp.3),
            height: Some(sp.4),
            captured_utc_ms: Some(sp.5),
            timestamp_source: sp.6,
            tz_offset_min: sp.7,
            camera_make: sp.8.map(Into::into),
            camera_model: sp.9.map(Into::into),
            exif_summary: sp.11,
            gps_lat: None,
            gps_lon: None,
            location_label: sp.10.map(Into::into),
            rating: sp.12,
            is_favorite: sp.13,
            is_rejected: sp.14,
            needs_refocus: false,
            rotation_deg: sp.15,
            updated_at_ms: sp.5,
        };

        let aspect = (sp.3 as f32) / (sp.4.max(1) as f32);
        let tw = 240u32;
        let th = ((tw as f32) / aspect).round().clamp(112.0, 220.0) as u32;
        let fw = 640u32;
        let fh = ((fw as f32) / aspect).round().clamp(280.0, 560.0) as u32;

        let t_rgba = render_procedural_landscape(tw, th, sp.16, sp.17, idx as u32 + 1);
        let f_rgba = render_procedural_landscape(fw, fh, sp.16, sp.17, idx as u32 + 1);

        thumbs.insert(key.clone(), Pixels::from_rgba(tw, th, t_rgba));
        fulls.insert(key, Pixels::from_rgba(fw, fh, f_rgba));
        items.push(item);
    }

    DemoDataset {
        items,
        thumbs,
        fulls,
    }
}

/// Generate a smooth photographic-style synthetic mountain/skyline scene with a crisp horizon,
/// glowing sun/moon disc, layered ridges, and subtle vignette so screenshots look like real photos.
pub(crate) fn render_procedural_landscape(
    w: u32,
    h: u32,
    top_rgb: [u8; 3],
    horizon_rgb: [u8; 3],
    seed: u32,
) -> Vec<u8> {
    let mut out = vec![0u8; (w as usize) * (h as usize) * 4];
    let wf = w as f32;
    let hf = h as f32;
    let sun_x = 0.25 + ((seed * 37) % 50) as f32 / 100.0;
    let sun_y = 0.26 + ((seed * 19) % 24) as f32 / 100.0;
    let phase = seed as f32 * 1.17;

    for y in 0..h {
        let ny = y as f32 / hf;
        for x in 0..w {
            let nx = x as f32 / wf;
            let sky_t = (ny / 0.68).clamp(0.0, 1.0);
            let mut r = lerp(top_rgb[0] as f32, horizon_rgb[0] as f32, sky_t);
            let mut g = lerp(top_rgb[1] as f32, horizon_rgb[1] as f32, sky_t);
            let mut b = lerp(top_rgb[2] as f32, horizon_rgb[2] as f32, sky_t);

            // Soft sun/moon glow
            let dx = (nx - sun_x) * (wf / hf);
            let dy = ny - sun_y;
            let dist = (dx * dx + dy * dy).sqrt();
            let glow = (1.0 - dist / 0.42).clamp(0.0, 1.0).powi(2) * 0.55;
            r += glow * 255.0;
            g += glow * 224.0;
            b += glow * 175.0;
            if dist < 0.055 {
                r = 252.0;
                g = 246.0;
                b = 228.0;
            }

            // Layered silhouettes (far, mid, near ridges)
            let ridge1 = 0.56 + 0.09 * (nx * 4.5 + phase).sin() + 0.04 * (nx * 11.0 + phase * 2.0).cos();
            let ridge2 = 0.66 + 0.08 * (nx * 5.8 + phase + 2.1).cos() + 0.03 * (nx * 14.0).sin();
            let ridge3 = 0.78 + 0.05 * (nx * 3.7 + phase + 4.0).sin();

            if ny > ridge1 {
                r = lerp(r, top_rgb[0] as f32 * 0.55 + 18.0, 0.68);
                g = lerp(g, top_rgb[1] as f32 * 0.58 + 20.0, 0.68);
                b = lerp(b, top_rgb[2] as f32 * 0.65 + 26.0, 0.68);
            }
            if ny > ridge2 {
                r = lerp(r, top_rgb[0] as f32 * 0.34 + 10.0, 0.80);
                g = lerp(g, top_rgb[1] as f32 * 0.36 + 12.0, 0.80);
                b = lerp(b, top_rgb[2] as f32 * 0.42 + 16.0, 0.80);
            }
            if ny > ridge3 {
                // Foreground water/reflection sheen
                let shimmer = ((nx * 38.0 + phase).sin() * 0.5 + 0.5) * 0.08;
                r = r * 0.35 + horizon_rgb[0] as f32 * shimmer;
                g = g * 0.35 + horizon_rgb[1] as f32 * shimmer;
                b = b * 0.42 + horizon_rgb[2] as f32 * shimmer;
            }

            // Gentle optical vignette
            let vx = (nx - 0.5) * 2.0;
            let vy = (ny - 0.5) * 2.0;
            let vig = (1.0 - (vx * vx + vy * vy) * 0.16).clamp(0.62, 1.0);

            let i = ((y * w + x) as usize) * 4;
            out[i] = (r * vig).clamp(0.0, 255.0) as u8;
            out[i + 1] = (g * vig).clamp(0.0, 255.0) as u8;
            out[i + 2] = (b * vig).clamp(0.0, 255.0) as u8;
            out[i + 3] = 255;
        }
    }
    out
}

#[inline]
fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}
