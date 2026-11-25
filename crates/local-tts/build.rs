// ONNX Runtime's CoreML code calls `__isPlatformVersionAtLeast` (`@available`), which lives in
// clang's compiler runtime; rustc links with -nodefaultlibs, so add it explicitly.
fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    if let Ok(out) = std::process::Command::new("xcrun").args(["clang", "-print-resource-dir"]).output() {
        let dir = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        if !dir.is_empty() {
            println!("cargo:rustc-link-search=native={dir}/lib/darwin");
            println!("cargo:rustc-link-lib=static=clang_rt.osx");
        }
    }
}
