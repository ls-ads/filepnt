//! Every numeric bound, held once: the shared code checks against these and
//! the MCP schema publishes them, so the two faces cannot drift apart.

use anyhow::{Result, ensure};
use serde_json::{Value, json};

/// Rows on one page of a list.
pub(crate) const LIST: u64 = 100;
/// Longest `message` a write may carry, in characters (convention 7.10).
pub(crate) const MESSAGE: u64 = 1_000;
/// Files in one annotation batch.
pub(crate) const BATCH: u64 = 500;
pub(crate) const MEDIA_WORKERS: u64 = 4;
pub(crate) const PHOTO_CONCURRENCY: u64 = 16;
/// Days of history `prune` may keep.
pub(crate) const KEEP_DAYS: u64 = 36_500;
/// Minutes between scheduled scans.
pub(crate) const MINUTES: u64 = 1_440;
/// Tokens a model batch may spend.
pub(crate) const BUDGET_TOKENS: u64 = 100_000_000;
/// Character a read may start at.
pub(crate) const READ_OFFSET: u64 = 524_288;
/// Characters one read returns.
pub(crate) const READ_LIMIT: u64 = 12_000;

/// Refuse a value outside `min..=max`, never clamping it (convention 7.5).
pub(crate) fn check(name: &str, value: u64, min: u64, max: u64) -> Result<()> {
    ensure!(
        (min..=max).contains(&value),
        "{name} must be between {min} and {max}"
    );
    Ok(())
}

/// The JSON schema for the same bound.
pub(crate) fn schema(min: u64, max: u64) -> Value {
    json!({"type":"integer","minimum":min,"maximum":max})
}
