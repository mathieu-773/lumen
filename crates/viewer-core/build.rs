fn main() {
    println!("cargo::rustc-check-cfg=cfg(lumen_have_libplacebo)");
    println!("cargo:rerun-if-changed=src/video/placebo_shim.c");
    println!("cargo:rerun-if-changed=build.rs");

    match pkg_config::Config::new()
        .atleast_version("5.229")
        .probe("libplacebo")
    {
        Ok(lib) => {
            let mut build = cc::Build::new();
            build.file("src/video/placebo_shim.c");
            for inc in &lib.include_paths {
                build.include(inc);
            }
            build.define("LUMEN_HAVE_LIBPLACEBO", Some("1"));
            build.flag_if_supported("-Wno-unused-parameter");
            build.compile("lumen_placebo_shim");
            println!("cargo:rustc-cfg=lumen_have_libplacebo");
        }
        Err(err) => {
            println!("cargo:warning=libplacebo not found via pkg-config ({err}); using CPU HDR tone-mapping fallback");
        }
    }
}
