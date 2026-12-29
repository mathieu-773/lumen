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
    pl_tex dst_tex;
    int tex_w;
    int tex_h;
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
        pl_tex_destroy(ctx->vk->gpu, &ctx->dst_tex);
    }
    pl_renderer_destroy(&ctx->renderer);
    pl_vulkan_destroy(&ctx->vk);
    pl_log_destroy(&ctx->log);
    free(ctx);
}

/*
 * Tone-map an RGBA16F (linear-ish or normalized) or RGBA8 frame tagged with HDR transfer:
 *   transfer_kind: 0 = SDR (BT.709/sRGB), 1 = HDR10 (PQ / BT.2020), 2 = HLG, 3 = Dolby Vision
 * Outputs RGBA8 sRGB bytes in `out_rgba`.
 * Returns 0 on success, non-zero on failure.
 */
int lumen_pl_tonemap_rgba8(
    LumenPlacebo *ctx,
    const uint8_t *src_rgba,
    int width,
    int height,
    int transfer_kind,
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

    struct pl_color_space src_csp = pl_color_space_bt709;
    if (transfer_kind == 1 || transfer_kind == 3) {
        src_csp = pl_color_space_hdr10;
    } else if (transfer_kind == 2) {
        src_csp = pl_color_space_bt2020_hlg;
    }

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
    int transfer_kind,
    uint8_t *out_rgba
) {
    (void)ctx; (void)src_rgba; (void)width; (void)height; (void)transfer_kind; (void)out_rgba;
    return -1;
}

#endif
