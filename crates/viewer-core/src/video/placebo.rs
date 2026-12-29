//! Safe Rust wrapper around the `libplacebo` Vulkan HDR-to-SDR tone-mapping shim, with a clean
//! perceptual CPU fallback (PQ/HLG -> BT.2390-style roll-off -> sRGB) for headless/GPU-less hosts.

use crate::model::HdrTransfer;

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
        transfer_kind: i32,
        out_rgba: *mut u8,
    ) -> i32;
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

    /// Tone-map `src_rgba` (`width * height * 4`) from `transfer` into SDR sRGB RGBA8.
    pub fn tonemap_rgba8(
        &mut self,
        src_rgba: &[u8],
        width: u32,
        height: u32,
        transfer: HdrTransfer,
    ) -> Vec<u8> {
        let expected = (width as usize) * (height as usize) * 4;
        if transfer == HdrTransfer::Sdr || src_rgba.len() < expected {
            return src_rgba.to_vec();
        }
        if !self.ptr.is_null() {
            let mut out = vec![0u8; expected];
            let kind = match transfer {
                HdrTransfer::Sdr => 0,
                HdrTransfer::Hdr10 => 1,
                HdrTransfer::Hlg => 2,
                HdrTransfer::DolbyVision => 3,
            };
            let rc = unsafe {
                lumen_pl_tonemap_rgba8(
                    self.ptr,
                    src_rgba.as_ptr(),
                    width as i32,
                    height as i32,
                    kind,
                    out.as_mut_ptr(),
                )
            };
            if rc == 0 {
                return out;
            }
            tracing::warn!(rc, "libplacebo tone-map failed; falling back to CPU tone-map");
        }
        tonemap_cpu_fallback(src_rgba, transfer)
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

/// Perceptual CPU HDR-to-SDR tone-mapping fallback (SMPTE ST 2084 PQ / ARIB STD-B67 HLG -> sRGB)
/// with soft Reinhard-like highlight roll-off so HDR/Dolby Vision frames never look grey/clipped.
pub fn tonemap_cpu_fallback(src_rgba: &[u8], transfer: HdrTransfer) -> Vec<u8> {
    if transfer == HdrTransfer::Sdr {
        return src_rgba.to_vec();
    }
    let mut out = vec![0u8; src_rgba.len()];
    for (src, dst) in src_rgba.chunks_exact(4).zip(out.chunks_exact_mut(4)) {
        let r = src[0] as f32 / 255.0;
        let g = src[1] as f32 / 255.0;
        let b = src[2] as f32 / 255.0;

        let (lr, lg, lb) = match transfer {
            HdrTransfer::Hdr10 | HdrTransfer::DolbyVision => (pq_eotf(r), pq_eotf(g), pq_eotf(b)),
            HdrTransfer::Hlg => (hlg_eotf(r), hlg_eotf(g), hlg_eotf(b)),
            HdrTransfer::Sdr => (r, g, b),
        };

        // Normalize 203 cd/m² SDR diffuse white to 1.0, then apply soft shoulder compression.
        let scale = match transfer {
            HdrTransfer::Hdr10 | HdrTransfer::DolbyVision => 10000.0 / 203.0,
            HdrTransfer::Hlg => 1000.0 / 203.0,
            HdrTransfer::Sdr => 1.0,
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
    // Hable-inspired soft shoulder preserving midtones and gently rolling off specular peaks.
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
