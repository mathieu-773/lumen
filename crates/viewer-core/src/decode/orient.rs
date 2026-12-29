//! EXIF orientation (1..=8) and non-destructive user rotation (0/90/180/270) transforms.

use crate::model::DecodedImage;

/// Apply EXIF orientation tag (`1..=8`) to RGBA8 pixels.
pub fn apply_exif_orientation(img: DecodedImage, orientation: Option<u16>) -> DecodedImage {
    let Some(orient) = orientation else {
        return img;
    };
    if orient <= 1 || orient > 8 {
        return img;
    }

    let (w, h) = (img.width as usize, img.height as usize);
    let src = &img.rgba;
    if src.len() < w * h * 4 {
        return img;
    }

    let (new_w, new_h) = if (5..=8).contains(&orient) {
        (h, w)
    } else {
        (w, h)
    };
    let mut dst = vec![0u8; new_w * new_h * 4];

    for y in 0..h {
        let row_src = y * w;
        for x in 0..w {
            let (dx, dy) = match orient {
                2 => (w - 1 - x, y),
                3 => (w - 1 - x, h - 1 - y),
                4 => (x, h - 1 - y),
                5 => (y, x),
                6 => (h - 1 - y, x),
                7 => (h - 1 - y, w - 1 - x),
                8 => (y, w - 1 - x),
                _ => (x, y),
            };
            let si = (row_src + x) * 4;
            let di = (dy * new_w + dx) * 4;
            dst[di..di + 4].copy_from_slice(&src[si..si + 4]);
        }
    }

    DecodedImage {
        width: new_w as u32,
        height: new_h as u32,
        rgba: dst,
        color_space: img.color_space,
        from_embedded_thumb: img.from_embedded_thumb,
    }
}

/// Rotate an RGBA8 image clockwise by `rotation_deg` (`0`, `90`, `180`, or `270`).
pub fn rotate_cw(img: &DecodedImage, rotation_deg: u16) -> DecodedImage {
    let deg = rotation_deg % 360;
    if deg == 0 {
        return img.clone();
    }
    rotate_cw_owned(img.clone(), deg)
}

/// Rotate an owned RGBA8 image clockwise with zero extra copy when `rotation_deg % 360 == 0`.
pub fn rotate_cw_owned(img: DecodedImage, rotation_deg: u16) -> DecodedImage {
    let orient = match rotation_deg % 360 {
        90 => Some(6),
        180 => Some(3),
        270 => Some(8),
        _ => return img,
    };
    apply_exif_orientation(img, orient)
}
