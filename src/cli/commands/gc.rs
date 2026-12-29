use anyhow::Result;

use crate::report::{Reporter, State};
use crate::store;

pub(crate) fn run_gc(dry_run: bool, reporter: &Reporter) -> Result<()> {
    if dry_run {
        reporter.info("dry run: skipping global cache deletion");
        return Ok(());
    }
    reporter.status(
        "gc",
        State::Resolving,
        "collecting unreferenced blobs",
        0,
        0,
    );
    let store = store::Store::open()?;
    let gc = store.gc()?;
    reporter.info(&format!(
        "gc: {} blobs ({} bytes), {} invalid entries",
        gc.blobs_removed, gc.bytes_reclaimed, gc.cache_entries_removed
    ));
    reporter.finish("gc");
    Ok(())
}
