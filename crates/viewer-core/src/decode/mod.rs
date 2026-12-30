//! Still image decoding pipeline: `libheif-rs` (HEIC/HEIF/AVIF), `zune-jpeg` (JPEG),
//! `webp` / `image` (WebP, PNG, TIFF), ICC color conversion, and EXIF orientation.
//!
//! Key performance & correctness guarantees:
//! - Never double-rotate HEIC/HEIF/AVIF: `libheif` already applies `irot`/`imir` transforms.
//! - Multi-threaded HEIF tile decoding (`set_max_decoding_threads(4)`).
//! - Direct `zune-jpeg` RGBA output (zero RGB->RGBA copy on 24-32 MP JPEGs).
//! - Downscale to display resolution (`max_edge`) *before* `lcms2` ICC conversion so 32 MP frames
//!   drop from 122 MiB -> ~19 MiB and ICC runs ~6x faster.

pub mod color;
pub mod orient;
pub mod thumb;

use std::fs;
use std::io::Cursor;
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use fast_image_resize::images::{Image, ImageRef};
use fast_image_resize::{FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer};
use image::ImageDecoder;
use libheif_rs::{ColorSpace, HeifContext, LibHeif, RgbChroma};
use zune_jpeg::zune_core::colorspace::ColorSpace as ZuneColorSpace;
use zune_jpeg::zune_core::options::DecoderOptions;
use zune_jpeg::{JpegDecoder, JpegScale};

use crate::decode::color::apply_icc_to_srgb;
use crate::decode::orient::{apply_exif_orientation, rotate_cw_owned};
use crate::decode::thumb::resize_to_long_edge_owned;
use crate::logging::{event_code, log_warn_event};
use crate::metadata::exif::{
    extract_ifd1_jpeg_from_heif_exif, extract_jpeg_embedded_thumbnail, extract_jpeg_icc_profile,
    extract_png_icc_profile, parse_image_exif,
};
use crate::model::DecodedImage;

const SLOW_FRAME_MS: u128 = 150;
/// Maximum long edge for display-resolution viewer frames (crystal-clear on 1440p/2x scaled
/// displays while cutting 32 MP RAM/VRAM from ~122 MiB to ~19 MiB).
pub const DISPLAY_MAX_EDGE: u32 = 2560;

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
pub fn decode_image_full(path: &Path) -> Result<DecodedImage, DecodeError> {
    decode_image_scaled(path, None, None, 0)
}

/// Decode a still image optionally downscaled to `max_edge` *before* ICC color conversion,
/// applying EXIF orientation (non-HEIF only — `libheif` applies `irot`/`imir` natively) and
/// non-destructive user `rotation_deg` directly on the worker thread.
pub fn decode_image_scaled(
    path: &Path,
    max_edge: Option<u32>,
    cached_exif_orient: Option<u16>,
    rotation_deg: u16,
) -> Result<DecodedImage, DecodeError> {
    let start = Instant::now();
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    let is_heif = matches!(ext.as_str(), "heic" | "heif" | "avif");
    let (mut decoded, icc_bytes) = match ext.as_str() {
        "heic" | "heif" | "avif" => decode_heif_raw(path, max_edge)?,
        "jpg" | "jpeg" => decode_jpeg_raw(path, max_edge)?,
        "webp" => (decode_webp(path)?, None),
        "png" => decode_png_raw(path)?,
        "tif" | "tiff" => decode_tiff_raw(path)?,
        other => return Err(DecodeError::Unsupported(other.to_string())),
    };

    // Per ISO/IEC 23008-12 (and matching Loupe/glycin), libheif already applies `irot`/`imir`
    // transformations unless `ignore_transformations` is set. Applying EXIF Orientation on top
    // double-rotates iPhone HEICs! Only apply EXIF Orientation for non-HEIF containers.
    if !is_heif {
        let orient = cached_exif_orient.or_else(|| parse_image_exif(path).orientation);
        decoded = apply_exif_orientation(decoded, orient);
    }

    // Apply non-destructive user rotation on the worker thread (zero UI-thread copy).
    if rotation_deg % 360 != 0 {
        decoded = rotate_cw_owned(decoded, rotation_deg);
    }

    // Downscale BEFORE running lcms2 ICC transform (huge speedup + 0 extra full-res buffer).
    if let Some(edge) = max_edge {
        decoded = resize_to_long_edge_owned(decoded, edge);
    }

    if let Some(ref prof) = icc_bytes {
        if let Some(slice) = Arc::get_mut(&mut decoded.rgba) {
            decoded.color_space = apply_icc_to_srgb(path, slice, prof);
        }
    }

    let elapsed_ms = start.elapsed().as_millis();
    if elapsed_ms > SLOW_FRAME_MS {
        log_warn_event(
            event_code::DECODE_SLOW_FRAME,
            path,
            &format!(
                "decode (max_edge={max_edge:?}) took {elapsed_ms} ms (> {SLOW_FRAME_MS} ms budget)"
            ),
        );
    }
    Ok(decoded)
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
            let mut ctx = match HeifContext::read_from_file(path_str) {
                Ok(c) => c,
                Err(_) => return Ok(None),
            };
            ctx.set_max_decoding_threads(2);
            let Ok(handle) = ctx.primary_image_handle() else {
                return Ok(None);
            };
            let mut thumb_ids = [0u32; 4];
            let count = handle.thumbnail_ids(&mut thumb_ids);
            if count > 0 {
                let Ok(thumb_handle) = handle.thumbnail(thumb_ids[0]) else {
                    return Ok(None);
                };
                let lib_heif = LibHeif::new();
                let Ok(img) =
                    lib_heif.decode(&thumb_handle, ColorSpace::Rgb(RgbChroma::Rgba), None)
                else {
                    return Ok(None);
                };
                let (mut out, icc) =
                    heif_image_to_decoded(&img, thumb_handle.color_profile_raw(), true, None)?;
                if let Some(ref prof) = icc {
                    if let Some(slice) = Arc::get_mut(&mut out.rgba) {
                        out.color_space = apply_icc_to_srgb(path, slice, prof);
                    }
                }
                // Do NOT apply EXIF Orientation after libheif decode (already transformed natively).
                return Ok(Some(out));
            }

            // Fallback: check HEIF `Exif` metadata block for an embedded IFD1 JPEG thumbnail
            // (used by Xiaomi 15 HEICs, avoiding a ~1s full-res HEVC decode just for a grid thumb!).
            let mut meta_ids: [libheif_rs::ItemId; 8] = [0; 8];
            let meta_count = handle.metadata_block_ids(&mut meta_ids, b"Exif");
            if meta_count == 0 {
                return Ok(None);
            }
            let Ok(exif_raw) = handle.metadata(meta_ids[0]) else {
                return Ok(None);
            };
            let Some((thumb_bytes, orient)) = extract_ifd1_jpeg_from_heif_exif(&exif_raw) else {
                return Ok(None);
            };
            let opts = DecoderOptions::default().jpeg_set_out_colorspace(ZuneColorSpace::RGBA);
            let mut dec = JpegDecoder::new_with_options(Cursor::new(&thumb_bytes), opts);
            let Ok(pixels) = dec.decode() else {
                return Ok(None);
            };
            let Some(info) = dec.info() else {
                return Ok(None);
            };
            let rgba = ensure_rgba(pixels, info.width as usize, info.height as usize);
            let out = DecodedImage::from_rgba_vec(
                info.width as u32,
                info.height as u32,
                rgba,
                "sRGB",
                true,
            );
            let primary_landscape = handle.width() >= handle.height();
            let thumb_landscape = info.width >= info.height;
            let needs_orient = orient
                .map(|o| (5..=8).contains(&o) && (thumb_landscape != primary_landscape))
                .unwrap_or(false);
            let out = if needs_orient {
                apply_exif_orientation(out, orient)
            } else {
                out
            };
            Ok(Some(out))
        }
        "jpg" | "jpeg" => {
            let Some((thumb_bytes, orient)) = extract_jpeg_embedded_thumbnail(path) else {
                return Ok(None);
            };
            let opts = DecoderOptions::default().jpeg_set_out_colorspace(ZuneColorSpace::RGBA);
            let mut dec = JpegDecoder::new_with_options(Cursor::new(&thumb_bytes), opts);
            let Ok(pixels) = dec.decode() else {
                return Ok(None);
            };
            let Some(info) = dec.info() else {
                return Ok(None);
            };
            let rgba = ensure_rgba(pixels, info.width as usize, info.height as usize);
            let out = DecodedImage::from_rgba_vec(
                info.width as u32,
                info.height as u32,
                rgba,
                "sRGB",
                true,
            );
            Ok(Some(apply_exif_orientation(out, orient)))
        }
        _ => Ok(None),
    }
}

fn decode_heif_raw(
    path: &Path,
    max_edge: Option<u32>,
) -> Result<(DecodedImage, Option<Vec<u8>>), DecodeError> {
    let path_str = path
        .to_str()
        .ok_or_else(|| DecodeError::Heif("non-UTF8 path".to_string()))?;
    let mut ctx =
        HeifContext::read_from_file(path_str).map_err(|e| DecodeError::Heif(e.to_string()))?;
    let threads = if max_edge.is_some_and(|e| e <= 800) {
        1
    } else {
        std::thread::available_parallelism()
            .map(|n| n.get().clamp(2, 4) as u32)
            .unwrap_or(2)
    };
    ctx.set_max_decoding_threads(threads);
    let handle = ctx
        .primary_image_handle()
        .map_err(|e| DecodeError::Heif(e.to_string()))?;
    let lib_heif = LibHeif::new();
    let img = lib_heif
        .decode(&handle, ColorSpace::Rgb(RgbChroma::Rgba), None)
        .map_err(|e| DecodeError::Heif(e.to_string()))?;
    heif_image_to_decoded(&img, handle.color_profile_raw(), false, max_edge)
}

fn heif_image_to_decoded(
    img: &libheif_rs::Image,
    icc_profile: Option<libheif_rs::ColorProfileRaw>,
    from_embedded_thumb: bool,
    max_edge: Option<u32>,
) -> Result<(DecodedImage, Option<Vec<u8>>), DecodeError> {
    let planes = img.planes();
    let interleaved = planes
        .interleaved
        .ok_or_else(|| DecodeError::Heif("missing interleaved RGBA plane".to_string()))?;
    let w = interleaved.width as usize;
    let h = interleaved.height as usize;
    let stride = interleaved.stride;
    let data = interleaved.data;
    let icc_bytes = icc_profile.map(|p| p.data.to_vec());

    let row_bytes = w * 4;
    // Fast path: resize directly from libheif's interleaved plane when tightly packed so a
    // 32 MP Xiaomi HEIC never allocates/copies a transient 128 MB RGBA buffer before downscaling.
    if let Some(edge) = max_edge {
        let long = (w as u32).max(h as u32);
        if long > edge && stride == row_bytes && data.len() >= row_bytes * h {
            let scale = edge as f32 / long as f32;
            let dst_w = (w as f32 * scale).round().max(1.0) as u32;
            let dst_h = (h as f32 * scale).round().max(1.0) as u32;
            if let Ok(src_view) = ImageRef::new(
                w as u32,
                h as u32,
                &data[..row_bytes * h],
                PixelType::U8x4,
            ) {
                let mut dst_img = Image::new(dst_w, dst_h, PixelType::U8x4);
                let mut resizer = Resizer::new();
                let opts = ResizeOptions::new()
                    .resize_alg(ResizeAlg::Convolution(FilterType::CatmullRom))
                    .use_alpha(false);
                if resizer.resize(&src_view, &mut dst_img, &opts).is_ok() {
                    return Ok((
                        DecodedImage::from_rgba_vec(
                            dst_w,
                            dst_h,
                            dst_img.into_vec(),
                            "sRGB",
                            from_embedded_thumb,
                        ),
                        icc_bytes,
                    ));
                }
            }
        }
    }

    let rgba = if stride == row_bytes && data.len() >= row_bytes * h {
        data[..row_bytes * h].to_vec()
    } else {
        let mut buf = vec![0u8; row_bytes * h];
        for y in 0..h {
            let src_start = y * stride;
            let dst_start = y * row_bytes;
            if src_start + row_bytes > data.len() {
                return Err(DecodeError::Heif("truncated plane data".to_string()));
            }
            buf[dst_start..dst_start + row_bytes]
                .copy_from_slice(&data[src_start..src_start + row_bytes]);
        }
        buf
    };

    Ok((
        DecodedImage::from_rgba_vec(w as u32, h as u32, rgba, "sRGB", from_embedded_thumb),
        icc_bytes,
    ))
}

fn decode_jpeg_raw(
    path: &Path,
    max_edge: Option<u32>,
) -> Result<(DecodedImage, Option<Vec<u8>>), DecodeError> {
    let bytes = fs::read(path)?;
    let icc = extract_jpeg_icc_profile(&bytes);
    let opts = DecoderOptions::default().jpeg_set_out_colorspace(ZuneColorSpace::RGBA);
    let mut dec = JpegDecoder::new_with_options(Cursor::new(&bytes), opts);
    dec.decode_headers()
        .map_err(|e| DecodeError::Jpeg(format!("{e:?}")))?;

    if let (Some(edge), Some(info)) = (max_edge, dec.info()) {
        let long = (info.width as u32).max(info.height as u32);
        let scale = if long >= edge.saturating_mul(8) {
            Some(JpegScale::Eighth)
        } else if long >= edge.saturating_mul(4) {
            Some(JpegScale::Quarter)
        } else if long >= edge.saturating_mul(2) {
            Some(JpegScale::Half)
        } else {
            None
        };
        if let Some(sc) = scale {
            if let (Some((sw, sh)), Some(buf_len)) = (
                dec.scaled_dimensions(sc),
                dec.scaled_output_buffer_size(sc),
            ) {
                let mut pixels = vec![0u8; buf_len];
                if dec.decode_scaled_into(sc, &mut pixels).is_ok() {
                    let rgba = ensure_rgba(pixels, sw, sh);
                    return Ok((
                        DecodedImage::from_rgba_vec(sw as u32, sh as u32, rgba, "sRGB", false),
                        icc,
                    ));
                }
                // Fallback for lossless or unsupported SOF frames: recreate clean decoder.
                dec = JpegDecoder::new_with_options(Cursor::new(&bytes), opts);
            }
        }
    }

    let pixels = dec
        .decode()
        .map_err(|e| DecodeError::Jpeg(format!("{e:?}")))?;
    let info = dec
        .info()
        .ok_or_else(|| DecodeError::Jpeg("missing JPEG dimensions".to_string()))?;
    let rgba = ensure_rgba(pixels, info.width as usize, info.height as usize);
    Ok((
        DecodedImage::from_rgba_vec(info.width as u32, info.height as u32, rgba, "sRGB", false),
        icc,
    ))
}

fn decode_webp(path: &Path) -> Result<DecodedImage, DecodeError> {
    let bytes = fs::read(path)?;
    if let Some(decoded) = webp::Decoder::new(&bytes).decode() {
        let dyn_img = decoded.to_image();
        let rgba = dyn_img.to_rgba8();
        let (w, h) = rgba.dimensions();
        return Ok(DecodedImage::from_rgba_vec(
            w,
            h,
            rgba.into_raw(),
            "sRGB",
            false,
        ));
    }
    let dyn_img = image::load_from_memory(&bytes)?;
    let rgba = dyn_img.to_rgba8();
    let (w, h) = rgba.dimensions();
    Ok(DecodedImage::from_rgba_vec(
        w,
        h,
        rgba.into_raw(),
        "sRGB",
        false,
    ))
}

fn decode_png_raw(path: &Path) -> Result<(DecodedImage, Option<Vec<u8>>), DecodeError> {
    let bytes = fs::read(path)?;
    let icc = extract_png_icc_profile(&bytes);
    let dyn_img = image::load_from_memory_with_format(&bytes, image::ImageFormat::Png)?;
    let rgba_img = dyn_img.to_rgba8();
    let (w, h) = rgba_img.dimensions();
    Ok((
        DecodedImage::from_rgba_vec(w, h, rgba_img.into_raw(), "sRGB", false),
        icc,
    ))
}

fn decode_tiff_raw(path: &Path) -> Result<(DecodedImage, Option<Vec<u8>>), DecodeError> {
    let bytes = fs::read(path)?;
    let mut icc: Option<Vec<u8>> = None;
    if let Ok(mut dec) = image::codecs::tiff::TiffDecoder::new(Cursor::new(&bytes)) {
        icc = dec.icc_profile().ok().flatten();
    }
    let dyn_img = image::load_from_memory_with_format(&bytes, image::ImageFormat::Tiff)?;
    let rgba_img = dyn_img.to_rgba8();
    let (w, h) = rgba_img.dimensions();
    Ok((
        DecodedImage::from_rgba_vec(w, h, rgba_img.into_raw(), "sRGB", false),
        icc,
    ))
}

fn ensure_rgba(pixels: Vec<u8>, width: usize, height: usize) -> Vec<u8> {
    let count = width * height;
    if count == 0 {
        return Vec::new();
    }
    if pixels.len() == count * 4 {
        return pixels;
    }
    let channels = pixels.len() / count;
    match channels {
        3 => {
            let mut out = Vec::with_capacity(count * 4);
            for c in pixels.chunks_exact(3) {
                out.extend_from_slice(&[c[0], c[1], c[2], 255]);
            }
            out
        }
        1 => {
            let mut out = Vec::with_capacity(count * 4);
            for &g in &pixels {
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
