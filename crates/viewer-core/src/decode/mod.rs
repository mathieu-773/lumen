//! Still image decoding pipeline: `libheif-rs` (HEIC/HEIF/AVIF), `zune-jpeg` (JPEG),
//! `webp` / `image` (WebP, PNG, TIFF), ICC color conversion, and EXIF orientation.

pub mod color;
pub mod orient;
pub mod thumb;

use std::fs;
use std::io::Cursor;
use std::path::Path;
use std::time::Instant;

use image::ImageDecoder;
use libheif_rs::{ColorSpace, HeifContext, LibHeif, RgbChroma};
use zune_jpeg::JpegDecoder;

use crate::decode::color::apply_icc_to_srgb;
use crate::decode::orient::apply_exif_orientation;
use crate::logging::{event_code, log_warn_event};
use crate::metadata::exif::{
    extract_jpeg_embedded_thumbnail, extract_jpeg_icc_profile, extract_png_icc_profile,
    parse_image_exif,
};
use crate::model::DecodedImage;

const SLOW_FRAME_MS: u128 = 150;

#[derive(Debug, thiserror::Error)]
pub enum DecodeError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("heif decode error: {0}")]
    Heif(String),
    #[error("jpeg decode error: {0}")]
    Jpeg(String),
    #[error("image decode error: {0}")]
    Image(#[from] image::ImageError),
    #[error("unsupported format: {0}")]
    Unsupported(String),
}

/// Decode a full-resolution still image into upright sRGB RGBA8.
/// Emits `decode.slow_frame` WARN if decode time exceeds 150 ms.
pub fn decode_image_full(path: &Path) -> Result<DecodedImage, DecodeError> {
    let start = Instant::now();
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    let exif_orient = parse_image_exif(path).orientation;

    let decoded = match ext.as_str() {
        "heic" | "heif" | "avif" => decode_heif(path)?,
        "jpg" | "jpeg" => decode_jpeg(path)?,
        "webp" => decode_webp(path)?,
        "png" => decode_png(path)?,
        "tif" | "tiff" => decode_tiff(path)?,
        other => return Err(DecodeError::Unsupported(other.to_string())),
    };

    let upright = apply_exif_orientation(decoded, exif_orient);

    let elapsed_ms = start.elapsed().as_millis();
    if elapsed_ms > SLOW_FRAME_MS {
        log_warn_event(
            event_code::DECODE_SLOW_FRAME,
            path,
            &format!("full frame decode took {elapsed_ms} ms (> {SLOW_FRAME_MS} ms budget)"),
        );
    }
    Ok(upright)
}

/// Attempt to extract an embedded EXIF/HEIF thumbnail without decoding the full-res image.
/// Returns `Ok(Some(img))` only when an embedded thumbnail exists; callers enforce the
/// `short_edge >= 240 px` policy.
pub fn decode_embedded_thumbnail(path: &Path) -> Result<Option<DecodedImage>, DecodeError> {
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    match ext.as_str() {
        "heic" | "heif" | "avif" => {
            let Some(path_str) = path.to_str() else {
                return Ok(None);
            };
            let ctx = match HeifContext::read_from_file(path_str) {
                Ok(c) => c,
                Err(_) => return Ok(None),
            };
            let Ok(handle) = ctx.primary_image_handle() else {
                return Ok(None);
            };
            let mut thumb_ids = [0u32; 4];
            let count = handle.thumbnail_ids(&mut thumb_ids);
            if count == 0 {
                return Ok(None);
            }
            let Ok(thumb_handle) = handle.thumbnail(thumb_ids[0]) else {
                return Ok(None);
            };
            let lib_heif = LibHeif::new();
            let Ok(img) = lib_heif.decode(&thumb_handle, ColorSpace::Rgb(RgbChroma::Rgba), None)
            else {
                return Ok(None);
            };
            let mut out = heif_image_to_decoded(path, &img, thumb_handle.color_profile_raw(), true)?;
            if let Some(orient) = parse_image_exif(path).orientation {
                out = apply_exif_orientation(out, Some(orient));
            }
            Ok(Some(out))
        }
        "jpg" | "jpeg" => {
            let Some(thumb_bytes) = extract_jpeg_embedded_thumbnail(path) else {
                return Ok(None);
            };
            let mut dec = JpegDecoder::new(Cursor::new(&thumb_bytes));
            let Ok(pixels) = dec.decode() else {
                return Ok(None);
            };
            let Some(info) = dec.info() else {
                return Ok(None);
            };
            let rgba = rgb_like_to_rgba(&pixels, info.width as usize, info.height as usize);
            let mut out = DecodedImage {
                width: info.width as u32,
                height: info.height as u32,
                rgba,
                color_space: "sRGB".to_string(),
                from_embedded_thumb: true,
            };
            if let Some(orient) = parse_image_exif(path).orientation {
                out = apply_exif_orientation(out, Some(orient));
            }
            Ok(Some(out))
        }
        _ => Ok(None),
    }
}

fn decode_heif(path: &Path) -> Result<DecodedImage, DecodeError> {
    let path_str = path
        .to_str()
        .ok_or_else(|| DecodeError::Heif("non-UTF8 path".to_string()))?;
    let ctx = HeifContext::read_from_file(path_str).map_err(|e| DecodeError::Heif(e.to_string()))?;
    let handle = ctx
        .primary_image_handle()
        .map_err(|e| DecodeError::Heif(e.to_string()))?;
    let lib_heif = LibHeif::new();
    let img = lib_heif
        .decode(&handle, ColorSpace::Rgb(RgbChroma::Rgba), None)
        .map_err(|e| DecodeError::Heif(e.to_string()))?;
    heif_image_to_decoded(path, &img, handle.color_profile_raw(), false)
}

fn heif_image_to_decoded(
    path: &Path,
    img: &libheif_rs::Image,
    icc_profile: Option<libheif_rs::ColorProfileRaw>,
    from_embedded_thumb: bool,
) -> Result<DecodedImage, DecodeError> {
    let planes = img.planes();
    let interleaved = planes
        .interleaved
        .ok_or_else(|| DecodeError::Heif("missing interleaved RGBA plane".to_string()))?;
    let w = interleaved.width as usize;
    let h = interleaved.height as usize;
    let stride = interleaved.stride;
    let data = interleaved.data;

    let row_bytes = w * 4;
    let mut rgba = vec![0u8; row_bytes * h];
    for y in 0..h {
        let src_start = y * stride;
        let dst_start = y * row_bytes;
        if src_start + row_bytes > data.len() {
            return Err(DecodeError::Heif("truncated plane data".to_string()));
        }
        rgba[dst_start..dst_start + row_bytes]
            .copy_from_slice(&data[src_start..src_start + row_bytes]);
    }

    let color_space = if let Some(raw_prof) = icc_profile {
        apply_icc_to_srgb(path, &mut rgba, raw_prof.data.as_slice())
    } else {
        "sRGB".to_string()
    };

    Ok(DecodedImage {
        width: w as u32,
        height: h as u32,
        rgba,
        color_space,
        from_embedded_thumb,
    })
}

fn decode_jpeg(path: &Path) -> Result<DecodedImage, DecodeError> {
    let bytes = fs::read(path)?;
    let icc = extract_jpeg_icc_profile(&bytes);
    let mut dec = JpegDecoder::new(Cursor::new(&bytes));
    let pixels = dec
        .decode()
        .map_err(|e| DecodeError::Jpeg(format!("{e:?}")))?;
    let info = dec
        .info()
        .ok_or_else(|| DecodeError::Jpeg("missing JPEG dimensions".to_string()))?;
    let mut rgba = rgb_like_to_rgba(&pixels, info.width as usize, info.height as usize);
    let color_space = match icc {
        Some(ref prof) => apply_icc_to_srgb(path, &mut rgba, prof),
        None => "sRGB".to_string(),
    };
    Ok(DecodedImage {
        width: info.width as u32,
        height: info.height as u32,
        rgba,
        color_space,
        from_embedded_thumb: false,
    })
}

fn decode_webp(path: &Path) -> Result<DecodedImage, DecodeError> {
    let bytes = fs::read(path)?;
    if let Some(decoded) = webp::Decoder::new(&bytes).decode() {
        let dyn_img = decoded.to_image();
        let rgba = dyn_img.to_rgba8();
        let (w, h) = rgba.dimensions();
        return Ok(DecodedImage {
            width: w,
            height: h,
            rgba: rgba.into_raw(),
            color_space: "sRGB".to_string(),
            from_embedded_thumb: false,
        });
    }
    let dyn_img = image::load_from_memory(&bytes)?;
    let rgba = dyn_img.to_rgba8();
    let (w, h) = rgba.dimensions();
    Ok(DecodedImage {
        width: w,
        height: h,
        rgba: rgba.into_raw(),
        color_space: "sRGB".to_string(),
        from_embedded_thumb: false,
    })
}

fn decode_png(path: &Path) -> Result<DecodedImage, DecodeError> {
    let bytes = fs::read(path)?;
    let icc = extract_png_icc_profile(&bytes);
    let dyn_img = image::load_from_memory_with_format(&bytes, image::ImageFormat::Png)?;
    let rgba_img = dyn_img.to_rgba8();
    let (w, h) = rgba_img.dimensions();
    let mut rgba = rgba_img.into_raw();
    let color_space = match icc {
        Some(ref prof) => apply_icc_to_srgb(path, &mut rgba, prof),
        None => "sRGB".to_string(),
    };
    Ok(DecodedImage {
        width: w,
        height: h,
        rgba,
        color_space,
        from_embedded_thumb: false,
    })
}

fn decode_tiff(path: &Path) -> Result<DecodedImage, DecodeError> {
    let bytes = fs::read(path)?;
    let mut icc: Option<Vec<u8>> = None;
    if let Ok(mut dec) = image::codecs::tiff::TiffDecoder::new(Cursor::new(&bytes)) {
        icc = dec.icc_profile().ok().flatten();
    }
    let dyn_img = image::load_from_memory_with_format(&bytes, image::ImageFormat::Tiff)?;
    let rgba_img = dyn_img.to_rgba8();
    let (w, h) = rgba_img.dimensions();
    let mut rgba = rgba_img.into_raw();
    let color_space = match icc {
        Some(ref prof) => apply_icc_to_srgb(path, &mut rgba, prof),
        None => "sRGB".to_string(),
    };
    Ok(DecodedImage {
        width: w,
        height: h,
        rgba,
        color_space,
        from_embedded_thumb: false,
    })
}

fn rgb_like_to_rgba(pixels: &[u8], width: usize, height: usize) -> Vec<u8> {
    let count = width * height;
    if count == 0 {
        return Vec::new();
    }
    let channels = pixels.len() / count;
    match channels {
        4 => pixels.to_vec(),
        3 => {
            let mut out = Vec::with_capacity(count * 4);
            for c in pixels.chunks_exact(3) {
                out.extend_from_slice(&[c[0], c[1], c[2], 255]);
            }
            out
        }
        1 => {
            let mut out = Vec::with_capacity(count * 4);
            for &g in pixels {
                out.extend_from_slice(&[g, g, g, 255]);
            }
            out
        }
        _ => {
            let mut out = vec![0u8; count * 4];
            let copy_len = out.len().min(pixels.len());
            out[..copy_len].copy_from_slice(&pixels[..copy_len]);
            out
        }
    }
}
