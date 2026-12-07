//! Antigravity subscription limits, read live via `agy -p "/usage"` or from
//! the snapshot captured by the `antigravity-usage-bridge` statusline helper.
#[cfg(windows)]
pub(crate) mod cli_setup;
pub mod discovery;
pub mod install;
pub mod live;
pub use agent_bridge::antigravity as shared;
pub mod source;
pub(crate) mod workspace;
