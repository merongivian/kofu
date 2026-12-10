//! Compiles in `private/` (repository root, left out of git) when it exists:
//! a build's own extra sources (see `src/extra.rs`).

fn main() {
    println!("cargo::rustc-check-cfg=cfg(kotoba_private)");
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let private = root.join("private/mod.rs");
    // The repository root changes when `private/` comes or goes (a moved-in
    // folder keeps its own old time); `mod.rs` when it's edited.
    println!("cargo::rerun-if-changed={}", root.display());
    println!("cargo::rerun-if-changed={}", private.display());
    if private.exists() {
        println!("cargo::rustc-cfg=kotoba_private");
    }
}
