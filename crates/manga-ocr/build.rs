//! ONNX Runtime's prebuilt library checks the OS version (`@available`),
//! which needs `___isPlatformVersionAtLeast` from Apple's compiler runtime.
//! On the Mac, Rust links the program and doesn't include that runtime, so
//! it's added here. On iOS the app is linked by Xcode, which includes it.

fn main() {
    let target = std::env::var("TARGET").unwrap_or_default();
    if !target.contains("apple-darwin") {
        return;
    }
    let Ok(out) = std::process::Command::new("xcrun").args(["clang", "-print-resource-dir"]).output() else { return };
    let dir = String::from_utf8_lossy(&out.stdout).trim().to_string();
    println!("cargo::rustc-link-search=native={dir}/lib/darwin");
    println!("cargo::rustc-link-lib=static=clang_rt.osx");
}
