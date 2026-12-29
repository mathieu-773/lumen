//! ICC color profile transformation (e.g., Display P3 -> sRGB) using `lcms2`.

use std::path::Path;

use lcms2::{Intent, PixelFormat, Profile, Transform};

use crate::logging::{event_code, log_warn_event};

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

    let pixel_count = rgba.len() / 4;
    if pixel_count == 0 {
        return "sRGB".to_string();
    }

    // Transform in-place slice by slice (rgba8 packed pixels).
    let mut dst = vec![0u8; rgba.len()];
    transform.transform_pixels(rgba, &mut dst);
    // Preserve original alpha channel cleanly (lcms2 ignores/copies alpha inconsistently across profiles).
    for (src_px, dst_px) in rgba.chunks_exact_mut(4).zip(dst.chunks_exact(4)) {
        src_px[0] = dst_px[0];
        src_px[1] = dst_px[1];
        src_px[2] = dst_px[2];
    }

    format!("{desc} -> sRGB")
}
