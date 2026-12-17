//! Opaque cursors bound to their query (convention A11).
//!
//! A cursor is the position to continue after, masked with a fingerprint of
//! the tool and the arguments that pick the rows. A cursor from another list
//! or another query, or one this server did not issue, does not decode, so it
//! is refused rather than answered with the wrong rows. Both faces build the
//! same fingerprint from the same arguments, so `--json` and MCP agree.

use std::collections::BTreeMap;

use anyhow::{Result, bail};
use serde_json::Value;

/// Arguments that page or tune a call without changing which rows it lists.
const NOT_QUERY: [&str; 13] = [
    "workers",
    "cursor",
    "offset",
    "after",
    "limit",
    "budget_tokens",
    "skip_indexing",
    "model",
    "directory",
    "db",
    "root",
    "adapters",
    "json",
];

/// Lists whose rows are all shown: a cursor that yields none is past the end.
/// (A batch may skip every remaining file, which is a page, not an error.)
const LISTS: [&str; 5] = [
    "list_files",
    "search",
    "list_events",
    "list_plans",
    "show_plan",
];

/// The arguments that define a query, as text, whichever face they came from.
pub(crate) fn query(arguments: &Value) -> BTreeMap<String, String> {
    let mut query = BTreeMap::new();
    let Some(object) = arguments.as_object() else {
        return query;
    };
    for (key, value) in object {
        if NOT_QUERY.contains(&key.as_str()) {
            continue;
        }
        let text = match value {
            Value::Null | Value::Bool(false) => continue,
            Value::String(text) if text.is_empty() => continue,
            Value::String(text) => text.clone(),
            Value::Array(items) => items
                .iter()
                .map(|item| match item {
                    Value::String(text) => text.clone(),
                    other => other.to_string(),
                })
                .collect::<Vec<_>>()
                .join(","),
            other => other.to_string(),
        };
        query.insert(key.clone(), text);
    }
    query
}

fn fingerprint(tool: &str, query: &BTreeMap<String, String>) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"filepnt cursor 1\0");
    hasher.update(tool.as_bytes());
    for (key, value) in query {
        hasher.update(b"\0");
        hasher.update(key.as_bytes());
        hasher.update(b"=");
        hasher.update(value.as_bytes());
    }
    *hasher.finalize().as_bytes()
}

fn mask(print: &[u8; 32]) -> u64 {
    u64::from_le_bytes(print[..8].try_into().unwrap_or_default())
}

/// Binds the position to the query, so an edited cursor is refused too.
fn check(print: &[u8; 32], after: u64) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(print);
    hasher.update(&after.to_le_bytes());
    hasher.finalize().as_bytes()[..6]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

pub(crate) fn encode(tool: &str, query: &BTreeMap<String, String>, after: i64) -> String {
    let print = fingerprint(tool, query);
    format!(
        "{:016x}{}",
        (after as u64) ^ mask(&print),
        check(&print, after as u64)
    )
}

pub(crate) fn decode(tool: &str, query: &BTreeMap<String, String>, cursor: &str) -> Result<i64> {
    let print = fingerprint(tool, query);
    let refused = || {
        anyhow::anyhow!(
            "cursor is not one this list issued for these arguments; pass next_cursor unchanged with the same arguments"
        )
    };
    if cursor.len() != 28 || !cursor.is_ascii() {
        return Err(refused());
    }
    let masked = u64::from_str_radix(&cursor[..16], 16).map_err(|_| refused())?;
    let after = masked ^ mask(&print);
    if cursor[16..] != check(&print, after) || after > i64::MAX as u64 {
        return Err(refused());
    }
    Ok(after as i64)
}

/// Refuse a cursor that has run past the end of a list.
pub(crate) fn check_page(tool: &str, had_cursor: bool, result: &Value) -> Result<()> {
    if had_cursor && LISTS.contains(&tool) && result["items"].as_array().is_some_and(Vec::is_empty)
    {
        bail!("cursor is past the end of this list; start again without one");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn cursors_round_trip_only_for_their_query() {
        let files = query(&json!({"limit":2,"fields":["path","kind"]}));
        let cursor = encode("list_files", &files, 41);
        assert_eq!(decode("list_files", &files, &cursor).unwrap(), 41);
        // Another list, other arguments, a bare number or an edit are refused.
        assert!(decode("list_events", &files, &cursor).is_err());
        let other = query(&json!({"fields":["path"]}));
        assert!(decode("list_files", &other, &cursor).is_err());
        assert!(decode("list_files", &files, "41").is_err());
        let mut edited = cursor.clone();
        edited.replace_range(0..1, if cursor.starts_with('0') { "1" } else { "0" });
        assert!(decode("list_files", &files, &edited).is_err());
        // Paging and defaults do not change the query.
        assert_eq!(
            query(&json!({"limit":5,"pending":false,"text":"","cursor":"x"})),
            BTreeMap::new()
        );
        assert!(check_page("list_files", true, &json!({"items":[]})).is_err());
        assert!(check_page("list_files", false, &json!({"items":[]})).is_ok());
        assert!(check_page("annotate_files", true, &json!({"items":[]})).is_ok());
    }
}
