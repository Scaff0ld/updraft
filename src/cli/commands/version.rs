use crate::cli::cargo_bridge::GlobalFlags;
use crate::{platform, store};

pub(crate) fn print_version(verbose: u8) {
    println!("updraft {}", env!("CARGO_PKG_VERSION"));
    if verbose > 0 {
        if let Ok(plat) = platform::Platform::host() {
            println!("host: {}", plat.triple);
            println!("rustc: {}", plat.rust_version);
        }
        if let Ok(store) = store::Store::open() {
            println!("store: {}", store.root().display());
        }
    }
}

pub(crate) fn run(globals: GlobalFlags<'_>) {
    print_version(globals.verbose);
}
