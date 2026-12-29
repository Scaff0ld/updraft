fn main() {
    println!("cargo:rustc-check-cfg=cfg(has_meta)");
    println!("cargo:key=hello-from-build-script");
    println!("cargo:rustc-cfg=has_meta");
}
