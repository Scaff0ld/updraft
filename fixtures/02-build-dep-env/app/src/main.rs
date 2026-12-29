fn main() {
    #[cfg(not(from_dep))]
    compile_error!("DEP_* metadata from a dependency build script was not propagated");

    println!("dep metadata propagated ok");
}
