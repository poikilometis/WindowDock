//! Read-only context for MCP clients and optional agent status services.

#[cfg(windows)]
pub mod cloud;
#[cfg(windows)]
mod http_json;
#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
pub mod mcp;
#[cfg(windows)]
pub mod summary;

pub fn timestamp(ticks: i64) -> Option<jiff::Timestamp> {
    const UNIX_EPOCH_TICKS: i64 = 621_355_968_000_000_000;
    let since_epoch = ticks.checked_sub(UNIX_EPOCH_TICKS)?;
    jiff::Timestamp::from_millisecond(since_epoch.div_euclid(10_000)).ok()
}
