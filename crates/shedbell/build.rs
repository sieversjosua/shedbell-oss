fn main() {
    // screencapturekit ships a Swift bridge; the Swift runtime lives in the OS.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rustc-link-arg=-Wl,-rpath,/usr/lib/swift");
    }
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux") {
        println!("cargo:rerun-if-changed=src/linux/vaapi.c");
        cc::Build::new().file("src/linux/vaapi.c").flag_if_supported("-Wno-missing-field-initializers").compile("shedbell_vaapi");
        println!("cargo:rustc-link-lib=va");
        println!("cargo:rustc-link-lib=va-drm");
    }
}
