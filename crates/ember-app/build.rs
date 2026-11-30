//! The Pi's libmpv (V4L2-request build) lives in /opt/ember/lib, outside the loader's default
//! path. When linking against it (`EMBER_MPV_LIB_DIR`, see crates/ember-player/build.rs), bake
//! that directory into the binary's rpath so it runs without LD_LIBRARY_PATH.

fn main() {
    println!("cargo:rerun-if-env-changed=EMBER_MPV_LIB_DIR");
    println!("cargo:rerun-if-env-changed=EMBER_MPV_RPATH");
    if std::env::var_os("EMBER_MPV_LIB_DIR").is_some() {
        let rpath = std::env::var("EMBER_MPV_RPATH").unwrap_or_else(|_| "/opt/ember/lib".into());
        println!("cargo:rustc-link-arg-bins=-Wl,-rpath,{rpath}");
    }
}
