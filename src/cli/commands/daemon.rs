use anyhow::Result;

use crate::daemon;

pub(crate) fn serve() -> Result<()> {
    daemon::serve()
}

pub(crate) fn stop() -> Result<()> {
    daemon::stop()
}
