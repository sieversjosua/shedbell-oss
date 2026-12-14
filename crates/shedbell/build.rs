fn main() {
    // screencapturekit ships a Swift bridge; the Swift runtime lives in the OS.
    println!("cargo:rustc-link-arg=-Wl,-rpath,/usr/lib/swift");
}
