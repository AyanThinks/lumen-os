//! Link as a static Lumen user executable (only when building for the Lumen target).
fn main() {
    if std::env::var("TARGET").as_deref() == Ok("x86_64-unknown-none") {
        let dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
        let root =
            std::path::Path::new(&dir).ancestors().find(|p| p.join("user/user.ld").exists()).unwrap().to_path_buf();
        println!("cargo:rustc-link-arg=-T{}", root.join("user/user.ld").display());
        println!("cargo:rerun-if-changed={}", root.join("user/user.ld").display());
    }
}
