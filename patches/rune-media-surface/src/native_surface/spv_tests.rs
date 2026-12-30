//! Unit tests for `rune-media-surface`'s crate-local precompiled native-surface SPIR-V 1.3 shader archive
//! (`surface_vulkan.spv`: `video.wgsl` and `dmabuf_format`).

use super::{dmabuf_format, spv};

#[test]
fn surface_spv_archive_and_table_are_valid_and_sorted() {
    let bytes = spv::LIBRARY.as_bytes();
    assert_eq!(bytes.as_ptr().addr() % 4, 0, "surface_vulkan.spv must be 4-byte aligned");
    assert_eq!(bytes.len() % 4, 0, "surface_vulkan.spv length must be a multiple of 4");
    assert!(bytes.len() > 256, "surface_vulkan.spv must not be empty");
    assert_eq!(spv::LIBRARY.as_words()[0], rune_gpu::builtin_spv::SPIRV_MAGIC);
    assert_eq!(
        rune_core::blake3::hash(bytes).to_hex().as_str(),
        spv::table::ARCHIVE_BLAKE3,
        "surface_vulkan.spv payload hash must match ARCHIVE_BLAKE3"
    );

    assert_eq!(
        spv::table::ENTRIES.len(),
        3,
        "expected 3 precompiled surface SPIR-V shaders (video + 2 dmabuf)"
    );
    for pair in spv::table::ENTRIES.windows(2) {
        assert!(pair[0].key < pair[1].key, "surface SPV ENTRIES must be strictly sorted");
    }
    for entry in spv::table::ENTRIES {
        let words = spv::LIBRARY
            .slice_entry(*entry)
            .unwrap_or_else(|| panic!("invalid surface SPV entry {:?}", entry.key));
        assert_eq!(words[0], rune_gpu::builtin_spv::SPIRV_MAGIC);
        assert_eq!(words[1], rune_gpu::builtin_spv::SPIRV_VERSION_1_3);
    }

    // Registration must be safe and idempotent on all platforms.
    spv::register_builtin_library();
    spv::register_builtin_library();
    rune_gpu::register_builtin_spv_library(spv::LIBRARY, spv::table::ENTRIES);
    for (label, wgsl) in [
        ("video.wgsl", include_str!("video.wgsl")),
        ("dmabuf ALPHA_FILL_WGSL", dmabuf_format::ALPHA_FILL_WGSL),
        ("dmabuf SWAP_RB_WGSL", dmabuf_format::SWAP_RB_WGSL),
    ] {
        assert!(
            rune_gpu::lookup_builtin_spv(wgsl).is_some(),
            "{label} must resolve via lookup_builtin_spv after registration"
        );
    }
}

#[test]
fn lean_wgsl_sentinel_matches_video_shader_and_archive() {
    // Lean Linux/Android builds replace the WGSL source with a `b3:<blake3>` sentinel; it must be
    // kept in sync with `video.wgsl` when the precompiled `surface_vulkan.spv` is regenerated.
    let generated = include_str!("wgsl_gen.rs.inc");
    let sentinel = generated
        .lines()
        .find(|line| line.contains("const WGSL: &str = \"b3:"))
        .and_then(|line| line.split('"').nth(1))
        .expect("wgsl_gen.rs.inc must contain a lean WGSL hash sentinel");
    let expected = format!(
        "b3:{}",
        rune_gpu::builtin_spv::source_hash(include_str!("video.wgsl")).to_hex()
    );
    assert_eq!(
        sentinel, expected,
        "lean WGSL sentinel must match video.wgsl; regenerate surface_vulkan.spv and the sentinel"
    );
    rune_gpu::register_builtin_spv_library(spv::LIBRARY, spv::table::ENTRIES);
    assert!(
        rune_gpu::lookup_builtin_spv(sentinel).is_some(),
        "lean WGSL sentinel must resolve in the registered surface SPV archive"
    );
}