//! Shared HTTP agent construction, configured by `[http]` values exported as
//! `UPDRAFT_HTTP_*` environment variables.

use std::{env, time::Duration};

use ureq::AgentBuilder;

pub fn agent(default_timeout: Duration) -> ureq::Agent {
    let seconds = env::var("UPDRAFT_HTTP_TIMEOUT")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(default_timeout.as_secs());
    let mut builder = AgentBuilder::new().timeout(Duration::from_secs(seconds));
    if let Ok(proxy) = env::var("UPDRAFT_HTTP_PROXY")
        && let Ok(proxy) = ureq::Proxy::new(&proxy)
    {
        builder = builder.proxy(proxy);
    }
    if let Ok(user_agent) = env::var("UPDRAFT_HTTP_USER_AGENT") {
        builder = builder.user_agent(&user_agent);
    }
    builder.build()
}
