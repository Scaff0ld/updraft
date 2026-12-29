use anyhow::Result;

use crate::cli::{Cmd, StoreCmd};
use crate::store;

use super::Cx;

pub(crate) fn run(cx: &Cx, command: Cmd) -> Result<()> {
    let _ = cx;
    let Cmd::Store { cmd } = command else {
        unreachable!("`Store` is dispatched by its own variant")
    };

    let store = store::Store::open()?;
    match cmd {
        StoreCmd::Path => println!("{}", store.root().display()),
        StoreCmd::Put { file } => {
            let hash = store.put_file(&file)?;
            println!("{}", hash.0);
        }
        StoreCmd::Get { hash, out } => {
            store.link(&store::Hash(hash), &out)?;
            println!("linked -> {}", out.display());
        }
    }

    Ok(())
}
