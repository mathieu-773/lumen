#ifdef LUMEN_HAVE_LIBPLACEBO

#include <libplacebo/colorspace.h>
#include <libplacebo/log.h>
#include <libplacebo/renderer.h>
#include <libplacebo/shaders/colorspace.h>
#include <libplacebo/vulkan.h>

#include <stdint.h>
#include <stdlib.h>
#include <string.h>

typedef struct LumenPlacebo {
    pl_log log;
    pl_vulkan vk;
    pl_renderer renderer;
    pl_tex src_tex;
    pl_tex plane_tex[3];
    pl_tex dst_tex;
    int tex_w;
    int tex_h;
    int plane_w[3];
    int plane_h[3];
    int plane_fmt_id;
} LumenPlacebo;

LumenPlacebo *lumen_pl_create(void) {
    LumenPlacebo *ctx = (LumenPlacebo *)calloc(1, sizeof(LumenPlacebo));
    if (!ctx) {
        return NULL;
    }

    struct pl_log_params log_params = {
        .log_level = PL_LOG_WARN,
    };
    ctx->log = pl_log_create(PL_API_VER, &log_params);

    struct pl_vulkan_params vk_params = {
        .allow_software = false,
        .async_transfer = true,
        .async_compute = true,
    };
    ctx->vk = pl_vulkan_create(ctx->log, &vk_params);
    if (!ctx->vk) {
        pl_log_destroy(&ctx->log);
        free(ctx);
        return NULL;
    }

    ctx->renderer = pl_renderer_create(ctx->log, ctx->vk->gpu);
    if (!ctx->renderer) {
        pl_vulkan_destroy(&ctx->vk);
        pl_log_destroy(&ctx->log);
        free(ctx);
        return NULL;
    }

    return ctx;
}

void lumen_pl_destroy(LumenPlacebo *ctx) {
    if (!ctx) {
        return;
    }
    if (ctx->vk) {
        pl_tex_destroy(ctx->vk->gpu, &ctx->src_tex);
        for (int i = 0; i < 3; i++) {
            pl_tex_destroy(ctx->vk->gpu, &ctx->plane_tex[i]);
        }
        pl_tex_destroy(ctx->vk->gpu, &ctx->dst_tex);
    }
    pl_renderer_destroy(&ctx->renderer);
    pl_vulkan_destroy(&ctx->vk);
    pl_log_destroy(&ctx->log);
    free(ctx);
}

static struct pl_color_space pick_src_csp(int base_transfer) {
    /* base_transfer: 0 = SDR (BT.709), 1 = PQ (HDR10 / DV P8.1), 2 = HLG (BT.2020 / DV P8.4) */
    if (base_transfer == 1) {
        return pl_color_space_hdr10;
    }
    if (base_transfer == 2) {
        return pl_color_space_bt2020_hlg;
    }
    return pl_color_space_bt709;
}

/*
 * Tone-map an RGBA8 frame using the exact base_transfer:
 *   base_transfer: 0 = SDR (BT.709/sRGB), 1 = PQ (HDR10), 2 = HLG (BT.2020 / DV P8.4)
 */
int lumen_pl_tonemap_rgba8(
    LumenPlacebo *ctx,
    const uint8_t *src_rgba,
    int width,
    int height,
    int base_transfer,
    uint8_t *out_rgba
) {
    if (!ctx || !src_rgba || !out_rgba || width <= 0 || height <= 0) {
        return -1;
    }

    pl_gpu gpu = ctx->vk->gpu;
    if (!ctx->src_tex || !ctx->dst_tex || ctx->tex_w != width || ctx->tex_h != height) {
        pl_tex_destroy(gpu, &ctx->src_tex);
        pl_tex_destroy(gpu, &ctx->dst_tex);

        struct pl_tex_params src_params = {
            .w = width,
            .h = height,
            .format = pl_find_named_fmt(gpu, "rgba8"),
            .sampleable = true,
            .host_writable = true,
        };
        struct pl_tex_params dst_params = {
            .w = width,
            .h = height,
            .format = pl_find_named_fmt(gpu, "rgba8"),
            .renderable = true,
            .host_readable = true,
        };
        if (!src_params.format || !dst_params.format) {
            return -2;
        }
        ctx->src_tex = pl_tex_create(gpu, &src_params);
        ctx->dst_tex = pl_tex_create(gpu, &dst_params);
        if (!ctx->src_tex || !ctx->dst_tex) {
            return -3;
        }
        ctx->tex_w = width;
        ctx->tex_h = height;
    }

    struct pl_tex_transfer_params up = {
        .tex = ctx->src_tex,
        .row_pitch = (size_t)width * 4,
        .ptr = (void *)src_rgba,
    };
    if (!pl_tex_upload(gpu, &up)) {
        return -4;
    }

    struct pl_color_space src_csp = pick_src_csp(base_transfer);
    struct pl_frame image = {
        .num_planes = 1,
        .planes = {{
            .texture = ctx->src_tex,
            .components = 4,
            .component_mapping = {0, 1, 2, 3},
        }},
        .repr = pl_color_repr_rgb,
        .color = src_csp,
    };
    struct pl_frame target = {
        .num_planes = 1,
        .planes = {{
            .texture = ctx->dst_tex,
            .components = 4,
            .component_mapping = {0, 1, 2, 3},
        }},
        .repr = pl_color_repr_rgb,
        .color = pl_color_space_srgb,
    };

    struct pl_render_params render_params = pl_render_fast_params;
    render_params.color_map_params = &pl_color_map_default_params;

    if (!pl_render_image(ctx->renderer, &image, &target, &render_params)) {
        return -5;
    }

    struct pl_tex_transfer_params dl = {
        .tex = ctx->dst_tex,
        .row_pitch = (size_t)width * 4,
        .ptr = (void *)out_rgba,
    };
    if (!pl_tex_download(gpu, &dl)) {
        return -6;
    }

    return 0;
}

/*
 * Direct YUV -> tone-mapped sRGB RGBA8 on GPU via libplacebo (bypasses lossy CPU sws_scale
 * matrix/transfer mangling and preserves full 10-bit precision for HLG/PQ/DV P8.4!).
 *
 * fmt_id:
 *   1 = NV12      (2 planes: r8 Y, rg8 UV, 8-bit)
 *   2 = P010LE    (2 planes: r16 Y, rg16 UV, 10-bit MSB-aligned: sample_depth=16, color_depth=10, bit_shift=6)
 *   3 = YUV420P   (3 planes: r8 Y, r8 U, r8 V, 8-bit)
 *   4 = YUV420P10 (3 planes: r16 Y, r16 U, r16 V, 10-bit LSB-aligned: sample_depth=16, color_depth=10, bit_shift=0)
 *
 * base_transfer: 0 = SDR (BT.709), 1 = PQ (HDR10), 2 = HLG (BT.2020 / DV P8.4)
 * full_range: 0 = TV/limited, 1 = PC/full
 * is_bt2020: 0 = BT.709 matrix, 1 = BT.2020 NCL matrix
 * dst_w, dst_h: output upright texture dimensions (may differ from source when downscaled/rotated)
 * rotation_cw: clockwise rotation in degrees (0, 90, 180, 270) applied on GPU
 */
int lumen_pl_tonemap_yuv(
    LumenPlacebo *ctx,
    int fmt_id,
    int width,
    int height,
    const uint8_t *p0, int stride0,
    const uint8_t *p1, int stride1,
    const uint8_t *p2, int stride2,
    int dst_w,
    int dst_h,
    int rotation_cw,
    int base_transfer,
    int full_range,
    int is_bt2020,
    uint8_t *out_rgba
) {
    if (!ctx || !p0 || !p1 || !out_rgba || width <= 0 || height <= 0 || dst_w <= 0 || dst_h <= 0) {
        return -1;
    }
    int num_planes = (fmt_id == 3 || fmt_id == 4) ? 3 : 2;
    if (num_planes == 3 && !p2) {
        return -1;
    }

    pl_gpu gpu = ctx->vk->gpu;
    int cw = (width + 1) / 2;
    int ch = (height + 1) / 2;
    const char *y_fmt_name = (fmt_id == 2 || fmt_id == 4) ? "r16" : "r8";
    const char *c_fmt_name = (fmt_id == 2) ? "rg16" : (fmt_id == 1) ? "rg8" : y_fmt_name;

    int pw[3] = { width, cw, cw };
    int ph[3] = { height, ch, ch };
    const char *fn[3] = { y_fmt_name, c_fmt_name, c_fmt_name };

    if (!ctx->dst_tex || ctx->tex_w != dst_w || ctx->tex_h != dst_h) {
        pl_tex_destroy(gpu, &ctx->dst_tex);
        struct pl_tex_params dst_params = {
            .w = dst_w,
            .h = dst_h,
            .format = pl_find_named_fmt(gpu, "rgba8"),
            .renderable = true,
            .host_readable = true,
        };
        if (!dst_params.format) {
            return -2;
        }
        ctx->dst_tex = pl_tex_create(gpu, &dst_params);
        if (!ctx->dst_tex) {
            return -3;
        }
        ctx->tex_w = dst_w;
        ctx->tex_h = dst_h;
    }

    for (int i = 0; i < num_planes; i++) {
        if (!ctx->plane_tex[i] || ctx->plane_w[i] != pw[i] || ctx->plane_h[i] != ph[i] || ctx->plane_fmt_id != fmt_id) {
            pl_tex_destroy(gpu, &ctx->plane_tex[i]);
            pl_fmt fmt = pl_find_named_fmt(gpu, fn[i]);
            if (!fmt) {
                return -2;
            }
            struct pl_tex_params tp = {
                .w = pw[i],
                .h = ph[i],
                .format = fmt,
                .sampleable = true,
                .host_writable = true,
            };
            ctx->plane_tex[i] = pl_tex_create(gpu, &tp);
            if (!ctx->plane_tex[i]) {
                return -3;
            }
            ctx->plane_w[i] = pw[i];
            ctx->plane_h[i] = ph[i];
        }
    }
    ctx->plane_fmt_id = fmt_id;

    const uint8_t *ptrs[3] = { p0, p1, p2 };
    int strides[3] = { stride0, stride1, stride2 };
    for (int i = 0; i < num_planes; i++) {
        struct pl_tex_transfer_params up = {
            .tex = ctx->plane_tex[i],
            .row_pitch = (size_t)strides[i],
            .ptr = (void *)ptrs[i],
        };
        if (!pl_tex_upload(gpu, &up)) {
            return -4;
        }
    }

    struct pl_color_repr repr = is_bt2020 ? pl_color_repr_uhdtv : pl_color_repr_hdtv;
    repr.levels = full_range ? PL_COLOR_LEVELS_FULL : PL_COLOR_LEVELS_LIMITED;
    if (fmt_id == 2) {
        repr.bits.sample_depth = 16;
        repr.bits.color_depth = 10;
        repr.bits.bit_shift = 6;
    } else if (fmt_id == 4) {
        repr.bits.sample_depth = 16;
        repr.bits.color_depth = 10;
        repr.bits.bit_shift = 0;
    } else {
        repr.bits.sample_depth = 8;
        repr.bits.color_depth = 8;
        repr.bits.bit_shift = 0;
    }

    pl_rotation pl_rot = PL_ROTATION_0;
    if (rotation_cw == 90) pl_rot = PL_ROTATION_90;
    else if (rotation_cw == 180) pl_rot = PL_ROTATION_180;
    else if (rotation_cw == 270) pl_rot = PL_ROTATION_270;

    struct pl_frame image = {
        .num_planes = num_planes,
        .repr = repr,
        .color = pick_src_csp(base_transfer),
        .rotation = pl_rot,
    };
    if (num_planes == 2) {
        image.planes[0] = (struct pl_plane){
            .texture = ctx->plane_tex[0],
            .components = 1,
            .component_mapping = {0, -1, -1, -1},
        };
        image.planes[1] = (struct pl_plane){
            .texture = ctx->plane_tex[1],
            .components = 2,
            .component_mapping = {1, 2, -1, -1},
            .shift_x = 0.0f,
            .shift_y = 0.0f,
        };
    } else {
        image.planes[0] = (struct pl_plane){
            .texture = ctx->plane_tex[0],
            .components = 1,
            .component_mapping = {0, -1, -1, -1},
        };
        image.planes[1] = (struct pl_plane){
            .texture = ctx->plane_tex[1],
            .components = 1,
            .component_mapping = {1, -1, -1, -1},
        };
        image.planes[2] = (struct pl_plane){
            .texture = ctx->plane_tex[2],
            .components = 1,
            .component_mapping = {2, -1, -1, -1},
        };
    }

    struct pl_frame target = {
        .num_planes = 1,
        .planes = {{
            .texture = ctx->dst_tex,
            .components = 4,
            .component_mapping = {0, 1, 2, 3},
        }},
        .repr = pl_color_repr_rgb,
        .color = pl_color_space_srgb,
    };

    struct pl_render_params render_params = pl_render_fast_params;
    render_params.color_map_params = &pl_color_map_default_params;

    if (!pl_render_image(ctx->renderer, &image, &target, &render_params)) {
        return -5;
    }

    struct pl_tex_transfer_params dl = {
        .tex = ctx->dst_tex,
        .row_pitch = (size_t)dst_w * 4,
        .ptr = (void *)out_rgba,
    };
    if (!pl_tex_download(gpu, &dl)) {
        return -6;
    }
    return 0;
}

#else

#include <stddef.h>
#include <stdint.h>

typedef struct LumenPlacebo LumenPlacebo;

LumenPlacebo *lumen_pl_create(void) { return NULL; }
void lumen_pl_destroy(LumenPlacebo *ctx) { (void)ctx; }
int lumen_pl_tonemap_rgba8(
    LumenPlacebo *ctx,
    const uint8_t *src_rgba,
    int width,
    int height,
    int base_transfer,
    uint8_t *out_rgba
) {
    (void)ctx; (void)src_rgba; (void)width; (void)height; (void)base_transfer; (void)out_rgba;
    return -1;
}
int lumen_pl_tonemap_yuv(
    LumenPlacebo *ctx,
    int fmt_id,
    int width,
    int height,
    const uint8_t *p0, int stride0,
    const uint8_t *p1, int stride1,
    const uint8_t *p2, int stride2,
    int dst_w,
    int dst_h,
    int rotation_cw,
    int base_transfer,
    int full_range,
    int is_bt2020,
    uint8_t *out_rgba
) {
    (void)ctx; (void)fmt_id; (void)width; (void)height;
    (void)p0; (void)stride0; (void)p1; (void)stride1; (void)p2; (void)stride2;
    (void)dst_w; (void)dst_h; (void)rotation_cw;
    (void)base_transfer; (void)full_range; (void)is_bt2020; (void)out_rgba;
    return -1;
}

#endif
