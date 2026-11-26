fn main() {
    // screencapturekit's Swift bridge links the system Swift runtime via @rpath.
    println!("cargo:rustc-link-arg=-Wl,-rpath,/usr/lib/swift");
    tauri_build::build()
}
