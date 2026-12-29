//! Two-stage thumbnail generator:
//! 1. Disk cache hit (`$XDG_CACHE_HOME/lumen/thumbs/<prefix>/<media_key>.webp`).
//! 2. Embedded EXIF/HEIF thumbnail (or first keyframe for video) if short edge >= 240 px.
//! 3. Otherwise downscaled decode (`max_edge = 400` BEFORE ICC transform) via SIMD `fast_image_resize`.
//! 4. Encode WebP quality 80 and persist atomically.

use std::path::Path;

use fast_image_resize::images::Image;
use fast_image_resize::{FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer};

use crate::cache::disk::DiskThumbCache;
use crate::decode::{decode_embedded_thumbnail, decode_image_scaled};
use crate::model::{DecodedImage, MediaKey, MediaType};
use crate::video::extract_first_keyframe;

pub const THUMB_LONG_EDGE: u32 = 400;
pub const EMBEDDED_THUMB_MIN_SHORT_EDGE: u32 = 240;
pub const THUMB_WEBP_QUALITY: f32 = 80.0;

/// Load a thumbnail from the disk cache, or generate, encode WebP, cache, and return it.
pub fn get_or_generate_thumbnail(
    disk_cache: &DiskThumbCache,
    media_key: &MediaKey,
    file_path: &Path,
    media_type: MediaType,
) -> Result<DecodedImage, String> {
    if let Some(cached_webp) = disk_cache.get(media_key) {
        if let Some(decoded) = decode_webp_bytes(&cached_webp) {
            return Ok(decoded);
        }
    }

    let resized = match media_type {
        MediaType::Image => {
            let embedded = decode_embedded_thumbnail(file_path).ok().flatten();
            match embedded {
                Some(img) if img.width.min(img.height) >= EMBEDDED_THUMB_MIN_SHORT_EDGE => {
                    resize_to_long_edge_owned(img, THUMB_LONG_EDGE)
                }
                _ => decode_image_scaled(file_path, Some(THUMB_LONG_EDGE), None, 0)
                    .map_err(|e| e.to_string())?,
            }
        }
        MediaType::Video => {
            let frame = extract_first_keyframe(file_path).map_err(|e| e.to_string())?;
            resize_to_long_edge_owned(frame, THUMB_LONG_EDGE)
        }
    };

    if let Ok(encoded) = encode_webp_quality(&resized, THUMB_WEBP_QUALITY) {
        let _ = disk_cache.put(media_key, &encoded);
    }
    Ok(resized)
}

/// Resize an RGBA8 image preserving aspect ratio so its long edge is at most `max_edge` px
/// using SIMD-accelerated `fast_image_resize` with Catmull-Rom filtering.
pub fn resize_to_long_edge(src: &DecodedImage, max_edge: u32) -> DecodedImage {
    let long = src.width.max(src.height);
    if long == 0 || long <= max_edge {
        return src.clone();
    }
    resize_to_long_edge_owned(src.clone(), max_edge)
}

/// In-place / zero-extra-clone resize for owned `DecodedImage` buffers.
pub fn resize_to_long_edge_owned(mut src: DecodedImage, max_edge: u32) -> DecodedImage {
    let long = src.width.max(src.height);
    if long == 0 || long <= max_edge {
        return src;
    }
    let scale = max_edge as f32 / long as f32;
    let dst_w = (src.width as f32 * scale).round().max(1.0) as u32;
    let dst_h = (src.height as f32 * scale).round().max(1.0) as u32;

    let Ok(src_view) = Image::from_slice_u8(src.width, src.height, &mut src.rgba, PixelType::U8x4)
    else {
        return src;
    };
    let mut dst_img = Image::new(dst_w, dst_h, PixelType::U8x4);
    let mut resizer = Resizer::new();
    let opts = ResizeOptions::new()
        .resize_alg(ResizeAlg::Convolution(FilterType::CatmullRom))
        .use_alpha(false);
    if resizer.resize(&src_view, &mut dst_img, &opts).is_err() {
        return src;
    }

    DecodedImage {
        width: dst_w,
        height: dst_h,
        rgba: dst_img.into_vec(),
        color_space: src.color_space,
        from_embedded_thumb: src.from_embedded_thumb,
    }
}

pub fn encode_webp_quality(img: &DecodedImage, quality: f32) -> Result<Vec<u8>, String> {
    let enc = webp::Encoder::from_rgba(&img.rgba, img.width, img.height);
    let mem = enc.encode(quality);
    Ok(mem.to_vec())
}

pub fn decode_webp_bytes(bytes: &[u8]) -> Option<DecodedImage> {
    let decoded = webp::Decoder::new(bytes).decode()?;
    let rgba = decoded.to_image().to_rgba8();
    let (w, h) = rgba.dimensions();
    Some(DecodedImage {
        width: w,
        height: h,
        rgba: rgba.into_raw(),
        color_space: "sRGB".to_string(),
        from_embedded_thumb: false,
    })
}
