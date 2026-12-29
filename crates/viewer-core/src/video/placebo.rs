//! Safe Rust wrapper around the `libplacebo` Vulkan HDR-to-SDR tone-mapping shim, with a clean
//! perceptual CPU fallback (HLG/PQ -> BT.2020->BT.709 gamut matrix -> soft roll-off -> sRGB).

use crate::model::BaseTransfer;

#[repr(C)]
struct LumenPlacebo {
    _opaque: [u8; 0],
}

unsafe extern "C" {
    fn lumen_pl_create() -> *mut LumenPlacebo;
    fn lumen_pl_destroy(ctx: *mut LumenPlacebo);
    fn lumen_pl_tonemap_rgba8(
        ctx: *mut LumenPlacebo,
        src_rgba: *const u8,
        width: i32,
        height: i32,
        base_transfer: i32,
        out_rgba: *mut u8,
    ) -> i32;
    fn lumen_pl_tonemap_yuv(
        ctx: *mut LumenPlacebo,
        fmt_id: i32,
        width: i32,
        height: i32,
        p0: *const u8,
        stride0: i32,
        p1: *const u8,
        stride1: i32,
        p2: *const u8,
        stride2: i32,
        dst_w: i32,
        dst_h: i32,
        rotation_cw: i32,
        base_transfer: i32,
        full_range: i32,
        is_bt2020: i32,
        out_rgba: *mut u8,
    ) -> i32;
}

/// Supported direct-upload YUV formats for GPU `libplacebo` conversion & tone-mapping.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum YuvFormat {
    Nv12 = 1,
    P010Le = 2,
    Yuv420p = 3,
    Yuv420p10Le = 4,
}

pub struct PlToneMapper {
    ptr: *mut LumenPlacebo,
}

// `LumenPlacebo` is exclusively accessed via `&mut self`.
unsafe impl Send for PlToneMapper {}

impl PlToneMapper {
    /// Attempt to initialize GPU `libplacebo` over Vulkan. Returns `None` on GPU-less/headless
    /// hosts, allowing callers to use `tonemap_cpu_fallback`.
    pub fn try_new() -> Option<Self> {
        #[cfg(lumen_have_libplacebo)]
        {
            let ptr = unsafe { lumen_pl_create() };
            if !ptr.is_null() {
                tracing::info!("libplacebo Vulkan HDR tone-mapper initialized");
                return Some(Self { ptr });
            }
            tracing::info!("libplacebo Vulkan unavailable; using CPU HDR-to-SDR fallback");
            None
        }
        #[cfg(not(lumen_have_libplacebo))]
        {
            None
        }
    }

    pub fn is_gpu_active(&self) -> bool {
        !self.ptr.is_null()
    }

    fn base_transfer_code(t: BaseTransfer) -> i32 {
        match t {
            BaseTransfer::Sdr => 0,
            BaseTransfer::Pq => 1,
            BaseTransfer::Hlg => 2,
        }
    }

    /// Direct planar/semi-planar YUV -> downscaled, rotated, tone-mapped sRGB RGBA8 on GPU via `libplacebo`.
    #[allow(clippy::too_many_arguments)]
    pub fn tonemap_yuv(
        &mut self,
        fmt: YuvFormat,
        width: u32,
        height: u32,
        p0: &[u8],
        stride0: usize,
        p1: &[u8],
        stride1: usize,
        p2: Option<(&[u8], usize)>,
        dst_w: u32,
        dst_h: u32,
        rotation_cw: u16,
        base_transfer: BaseTransfer,
        full_range: bool,
        is_bt2020: bool,
    ) -> Option<Vec<u8>> {
        if self.ptr.is_null() || width == 0 || height == 0 || dst_w == 0 || dst_h == 0 {
            return None;
        }
        let expected = (dst_w as usize) * (dst_h as usize) * 4;
        let mut out = vec![0u8; expected];
        let (p2_ptr, stride2) = match p2 {
            Some((b, s)) => (b.as_ptr(), s as i32),
            None => (std::ptr::null(), 0),
        };
        let rc = unsafe {
            lumen_pl_tonemap_yuv(
                self.ptr,
                fmt as i32,
                width as i32,
                height as i32,
                p0.as_ptr(),
                stride0 as i32,
                p1.as_ptr(),
                stride1 as i32,
                p2_ptr,
                stride2,
                dst_w as i32,
                dst_h as i32,
                (rotation_cw % 360) as i32,
                Self::base_transfer_code(base_transfer),
                full_range as i32,
                is_bt2020 as i32,
                out.as_mut_ptr(),
            )
        };
        if rc == 0 {
            Some(out)
        } else {
            tracing::warn!(rc, "libplacebo YUV tone-map failed; falling back to CPU");
            None
        }
    }

    /// Tone-map `src_rgba` (`width * height * 4`) from `base_transfer` into SDR sRGB RGBA8.
    pub fn tonemap_rgba8(
        &mut self,
        src_rgba: &[u8],
        width: u32,
        height: u32,
        base_transfer: BaseTransfer,
        is_bt2020: bool,
    ) -> Vec<u8> {
        let expected = (width as usize) * (height as usize) * 4;
        if base_transfer == BaseTransfer::Sdr || src_rgba.len() < expected {
            return src_rgba.to_vec();
        }
        if !self.ptr.is_null() {
            let mut out = vec![0u8; expected];
            let rc = unsafe {
                lumen_pl_tonemap_rgba8(
                    self.ptr,
                    src_rgba.as_ptr(),
                    width as i32,
                    height as i32,
                    Self::base_transfer_code(base_transfer),
                    out.as_mut_ptr(),
                )
            };
            if rc == 0 {
                return out;
            }
            tracing::warn!(rc, "libplacebo tone-map failed; falling back to CPU tone-map");
        }
        tonemap_cpu_fallback(src_rgba, base_transfer, is_bt2020)
    }
}

impl Drop for PlToneMapper {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            unsafe { lumen_pl_destroy(self.ptr) };
            self.ptr = std::ptr::null_mut();
        }
    }
}

/// Perceptual CPU HDR-to-SDR tone-mapping fallback:
/// 1. Uses the exact base-layer EOTF (`Hlg` for HLG & Dolby Vision P8.4, `Pq` for HDR10 & P8.1).
/// 2. Applies exact linear **BT.2020 -> BT.709/sRGB** gamut conversion (prevents oversaturation!).
/// 3. Soft shoulder highlight compression + sRGB OETF.
pub fn tonemap_cpu_fallback(
    src_rgba: &[u8],
    base_transfer: BaseTransfer,
    is_bt2020: bool,
) -> Vec<u8> {
    if base_transfer == BaseTransfer::Sdr {
        return src_rgba.to_vec();
    }
    let mut out = vec![0u8; src_rgba.len()];
    for (src, dst) in src_rgba.chunks_exact(4).zip(out.chunks_exact_mut(4)) {
        let r = src[0] as f32 / 255.0;
        let g = src[1] as f32 / 255.0;
        let b = src[2] as f32 / 255.0;

        let (mut lr, mut lg, mut lb) = match base_transfer {
            BaseTransfer::Pq => (pq_eotf(r), pq_eotf(g), pq_eotf(b)),
            BaseTransfer::Hlg => (hlg_eotf(r), hlg_eotf(g), hlg_eotf(b)),
            BaseTransfer::Sdr => (r, g, b),
        };

        // BT.2020 -> BT.709 linear gamut conversion prevents neon/oversaturated reds and greens.
        if is_bt2020 {
            let nr = 1.6605 * lr - 0.5876 * lg - 0.0728 * lb;
            let ng = -0.1246 * lr + 1.1329 * lg - 0.0083 * lb;
            let nb = -0.0182 * lr - 0.1006 * lg + 1.1187 * lb;
            lr = nr.max(0.0);
            lg = ng.max(0.0);
            lb = nb.max(0.0);
        }

        // Normalize 203 cd/m² SDR diffuse white to 1.0, then apply soft highlight shoulder.
        let scale = match base_transfer {
            BaseTransfer::Pq => 10000.0 / 203.0,
            BaseTransfer::Hlg => 1000.0 / 203.0,
            BaseTransfer::Sdr => 1.0,
        };
        let (tr, tg, tb) = (
            compress_sdr(lr * scale),
            compress_sdr(lg * scale),
            compress_sdr(lb * scale),
        );
        dst[0] = (linear_to_srgb(tr) * 255.0).round().clamp(0.0, 255.0) as u8;
        dst[1] = (linear_to_srgb(tg) * 255.0).round().clamp(0.0, 255.0) as u8;
        dst[2] = (linear_to_srgb(tb) * 255.0).round().clamp(0.0, 255.0) as u8;
        dst[3] = src[3];
    }
    out
}

#[inline]
fn pq_eotf(v: f32) -> f32 {
    const M1: f32 = 2610.0 / 16384.0;
    const M2: f32 = 2523.0 / 4096.0 * 128.0;
    const C1: f32 = 3424.0 / 4096.0;
    const C2: f32 = 2413.0 / 4096.0 * 32.0;
    const C3: f32 = 2392.0 / 4096.0 * 32.0;
    let p = v.clamp(0.0, 1.0).powf(1.0 / M2);
    let num = (p - C1).max(0.0);
    let den = (C2 - C3 * p).max(1e-6);
    (num / den).powf(1.0 / M1)
}

#[inline]
fn hlg_eotf(v: f32) -> f32 {
    const A: f32 = 0.17883277;
    const B: f32 = 0.28466892;
    const C: f32 = 0.55991073;
    let e = v.clamp(0.0, 1.0);
    let oetf_inv = if e <= 0.5 {
        (e * e) / 3.0
    } else {
        (((e - C) / A).exp() + B) / 12.0
    };
    oetf_inv.clamp(0.0, 1.0)
}

#[inline]
fn compress_sdr(x: f32) -> f32 {
    let x = x.max(0.0);
    x / (1.0 + 0.35 * x)
}

#[inline]
fn linear_to_srgb(x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    if x <= 0.0031308 {
        12.92 * x
    } else {
        1.055 * x.powf(1.0 / 2.4) - 0.055
    }
}
