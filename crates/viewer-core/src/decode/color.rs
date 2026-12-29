//! ICC color profile transformation (e.g., Display P3 -> sRGB) using `lcms2`.
//! Uses a small row-strip scratch buffer instead of allocating a duplicate full-frame RGBA buffer.

use std::path::Path;

use lcms2::{Intent, PixelFormat, Profile, Transform};

use crate::logging::{event_code, log_warn_event};

const STRIP_PIXELS: usize = 4096; // 16 KiB scratch buffer

/// Transform `rgba` bytes in-place from an embedded ICC profile into standard sRGB.
/// Returns the resolved color space description (`"sRGB"`, `"Display P3 -> sRGB"`, etc.).
/// Emits `color.icc_transform_failed` WARN and keeps raw pixels if transformation fails.
pub fn apply_icc_to_srgb(file_path: &Path, rgba: &mut [u8], icc_bytes: &[u8]) -> String {
    if icc_bytes.is_empty() {
        return "sRGB".to_string();
    }

    let src_profile = match Profile::new_icc(icc_bytes) {
        Ok(p) => p,
        Err(e) => {
            log_warn_event(
                event_code::COLOR_ICC_TRANSFORM_FAILED,
                file_path,
                &format!("failed to parse embedded ICC profile: {e}"),
            );
            return "sRGB (raw)".to_string();
        }
    };

    let desc = src_profile
        .info(lcms2::InfoType::Description, lcms2::Locale::none())
        .unwrap_or_else(|| "Embedded ICC".to_string());
    let desc_lower = desc.to_ascii_lowercase();

    // Fast path: skip transform when profile is already standard sRGB.
    if desc_lower.contains("srgb") && !desc_lower.contains("p3") && !desc_lower.contains("display") {
        return "sRGB".to_string();
    }

    let dst_profile = Profile::new_srgb();
    let transform = match Transform::new(
        &src_profile,
        PixelFormat::RGBA_8,
        &dst_profile,
        PixelFormat::RGBA_8,
        Intent::Perceptual,
    ) {
        Ok(t) => t,
        Err(e) => {
            log_warn_event(
                event_code::COLOR_ICC_TRANSFORM_FAILED,
                file_path,
                &format!("failed to create lcms2 transform from '{desc}' to sRGB: {e}"),
            );
            return format!("{desc} (raw)");
        }
    };

    if rgba.len() < 4 {
        return "sRGB".to_string();
    }

    // Transform in small 16 KiB strips (0 MiB peak overhead vs +122 MiB on 32 MP frames),
    // preserving the original alpha channel verbatim.
    let strip_bytes = STRIP_PIXELS * 4;
    let mut scratch = vec![0u8; strip_bytes.min(rgba.len())];
    for chunk in rgba.chunks_mut(strip_bytes) {
        let len = chunk.len() & !3;
        if len == 0 {
            continue;
        }
        let dst = &mut scratch[..len];
        transform.transform_pixels(&chunk[..len], dst);
        for (src_px, dst_px) in chunk[..len].chunks_exact_mut(4).zip(dst.chunks_exact(4)) {
            src_px[0] = dst_px[0];
            src_px[1] = dst_px[1];
            src_px[2] = dst_px[2];
        }
    }

    format!("{desc} -> sRGB")
}
