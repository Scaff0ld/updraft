use std::{env, process::Command};

use anyhow::Result;

use crate::cli::Cmd;
use crate::{
    index::{self},
    store,
};

use super::Cx;

pub(crate) fn run(cx: &Cx, command: Cmd) -> Result<()> {
    let _ = cx;
    let Cmd::Environment = command else {
        unreachable!("`Environment` is dispatched by its own variant")
    };

    println!("updraft {}", env!("CARGO_PKG_VERSION"));
    for tool in ["rustc", "cargo"] {
        match Command::new(tool).arg("--version").output() {
            Ok(out) if out.status.success() => {
                println!("{tool}: {}", String::from_utf8_lossy(&out.stdout).trim());
            }
            _ => println!("{tool}: not available"),
        }
    }
    println!("store: {}", store::Store::open()?.root().display());
    println!(
        "index: {}",
        index::SparseIndex::open(true)?
            .cache_path("serde")
            .display()
    );

    Ok(())
}
