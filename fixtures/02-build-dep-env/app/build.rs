fn main() {
    println!("cargo:rustc-check-cfg=cfg(from_dep)");
    if std::env::var("DEP_LIB_WITH_BUILD_KEY").as_deref() == Ok("hello-from-build-script") {
        println!("cargo:rustc-cfg=from_dep");
    }
}
