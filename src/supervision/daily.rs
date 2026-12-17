//! Cross-profile MCP admission, charged on the UTC day of dispatch.
//! Reserve before network I/O. A crash cannot refund an uncertain request.
use super::Permit;
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, TransactionBehavior, params};
use serde::Deserialize;
use serde_json::Value;
use std::{fs, path::Path, time::Duration};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Limit {
    tokens: i64,
}

fn read_limit(path: &Path) -> Result<Option<i64>> {
    let bytes = match fs::read(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        other => other.context("cannot read Filepnt daily budget")?,
    };
    let limit: Limit = serde_json::from_slice(&bytes)
        .map_err(|_| anyhow::anyhow!("invalid Filepnt daily-budget.json"))?;
    ensure!(limit.tokens >= 0, "negative daily token budget");
    Ok(Some(limit.tokens))
}

struct Hold {
    db: Connection,
    day: String,
    amount: i64,
}

impl Hold {
    fn reserve(path: &Path, limit: i64, amount: i64) -> Result<Self> {
        let mut db = Connection::open(path)?;
        db.busy_timeout(Duration::from_secs(5))?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS daily (
                day TEXT PRIMARY KEY, tokens INTEGER NOT NULL CHECK(tokens >= 0)
             ) STRICT;",
        )?;
        let day: String = tx.query_row("SELECT date('now')", [], |row| row.get(0))?;
        tx.execute("INSERT OR IGNORE INTO daily VALUES (?1, 0)", [&day])?;
        ensure!(
            tx.execute(
                "UPDATE daily SET tokens=tokens+?2 WHERE day=?1 AND tokens<=?3",
                params![day, amount, limit - amount],
            )? == 1,
            "registered MCP request exceeds remaining daily token budget"
        );
        tx.commit()?;
        Ok(Self { db, day, amount })
    }

    fn settle(self, actual: u64) -> Result<()> {
        // Saturate instead of overflowing SQLite's signed integer on bad usage.
        let actual = i64::try_from(actual).unwrap_or(i64::MAX);
        ensure!(
            self.db.execute(
                "UPDATE daily SET tokens=min(tokens-?2, ?3)+?4 WHERE day=?1 AND tokens>=?2",
                params![self.day, self.amount, i64::MAX - actual, actual],
            )? == 1,
            "cannot settle Filepnt daily tokens"
        );
        Ok(())
    }
}

impl Permit {
    pub(crate) fn dispatch(
        &self,
        bytes: usize,
        max_tokens: u64,
        send: impl FnOnce() -> Result<Value>,
    ) -> Result<Value> {
        if self.0.is_none() {
            return send();
        }
        self.check()?;
        let config = crate::folders::os_config_dir()?.join("daily-budget.json");
        let Some(limit) = read_limit(&config)? else {
            self.check()?;
            return send();
        };
        let data = crate::folders::os_data_dir()?;
        fs::create_dir_all(&data)?;
        let amount = i64::try_from(bytes)?.saturating_add(i64::try_from(max_tokens)?);
        let hold = Hold::reserve(&data.join("daily-usage.sqlite3"), limit, amount)?;
        if let Err(error) = self.check() {
            // The pause arrived while waiting for the ledger. Nothing was sent.
            hold.settle(0)?;
            return Err(error);
        }
        let response = send()?;
        if let Some(actual) = response["usage"]["total_tokens"]
            .as_u64()
            .filter(|n| *n > 0)
        {
            hold.settle(actual)?;
        }
        Ok(response)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Barrier};

    fn scratch(test: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!(
            "filepnt-{}-{test}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ))
    }

    #[test]
    fn disabled_only_if_absent() -> Result<()> {
        let path = scratch("limit");
        assert_eq!(read_limit(&path)?, None);
        for invalid in [r#"{"tokens":-1}"#, "{}", r#"{"tokens":0,"other":true}"#] {
            fs::write(&path, invalid)?;
            assert!(read_limit(&path).is_err());
        }
        fs::write(&path, r#"{"tokens":0}"#)?;
        assert_eq!(read_limit(&path)?, Some(0));
        fs::remove_file(path)?;
        Ok(())
    }

    #[test]
    fn restart_keeps_unknown_usage_and_accounts_for_actual_overage() -> Result<()> {
        let path = scratch("usage");
        Hold::reserve(&path, 100, 80)?.settle(20)?;
        drop(Hold::reserve(&path, 100, 60)?);
        assert!(Hold::reserve(&path, 100, 21).is_err());
        Hold::reserve(&path, 100, 20)?.settle(35)?;
        assert!(Hold::reserve(&path, 115, 1).is_err());
        Hold::reserve(&path, 116, 1)?.settle(u64::MAX)?;
        assert!(Hold::reserve(&path, i64::MAX, 1).is_err());
        fs::remove_file(path)?;
        Ok(())
    }

    #[test]
    fn simultaneous_reservations_share_one_allowance() -> Result<()> {
        let path = scratch("race");
        let gate = Arc::new(Barrier::new(2));
        let handles: Vec<_> = (0..2)
            .map(|_| {
                let path = path.clone();
                let gate = gate.clone();
                std::thread::spawn(move || {
                    gate.wait();
                    Hold::reserve(&path, 100, 60).is_ok()
                })
            })
            .collect();
        assert_eq!(
            handles
                .into_iter()
                .filter_map(|h| h.join().ok())
                .filter(|ok| *ok)
                .count(),
            1
        );
        assert!(Hold::reserve(&path, 100, 41).is_err());
        fs::remove_file(path)?;
        Ok(())
    }
}
