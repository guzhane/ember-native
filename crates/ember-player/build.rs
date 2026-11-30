//! Links libmpv.
//!
//! Default: `pkg-config mpv` (desktop libmpv 2.x). The Pi's libmpv lives in `/opt/ember`, and its
//! `mpv.pc` lists a long `Requires.private` chain (vulkan, libplacebo, ...) that a cross sysroot
//! need not carry, so `EMBER_MPV_LIB_DIR=<dir>` skips pkg-config and links `<dir>/libmpv.so`
//! directly. `PKG_CONFIG_PATH=/opt/ember/lib/pkgconfig` also works where the private deps exist.
//!
//! Only the search path and `-lmpv` propagate to dependents; a runtime rpath (or
//! `LD_LIBRARY_PATH`, or an ld.so.conf entry) for `/opt/ember/lib` is the final binary's job.

fn main() {
    println!("cargo:rerun-if-env-changed=EMBER_MPV_LIB_DIR");
    if let Ok(dir) = std::env::var("EMBER_MPV_LIB_DIR") {
        println!("cargo:rustc-link-search=native={dir}");
        println!("cargo:rustc-link-lib=dylib=mpv");
        return;
    }
    // Client API 2.1 added mpv_render_context with DRM_DISPLAY_V2 and the node-map loadfile we use.
    if let Err(e) = pkg_config::Config::new()
        .atleast_version("2.1")
        .probe("mpv")
    {
        panic!(
            "libmpv >= 2.1 not found via pkg-config ({e}); set EMBER_MPV_LIB_DIR to its lib dir"
        );
    }
}
