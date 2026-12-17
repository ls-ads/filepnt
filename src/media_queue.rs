//! A resumable local analysis pass. No model calls and no background scheduling.
use crate::{inventory::Inventory, media};
use anyhow::{Result, bail, ensure};
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};

pub(crate) fn load(inv: &Inventory) -> Result<Option<Value>> {
    let data = inv
        .db
        .query_row(
            "SELECT progress FROM media_queue WHERE root=?1",
            [&inv.root_key],
            |row| row.get::<_, String>(0),
        )
        .optional()?;
    Ok(data.map(|s| serde_json::from_str(&s)).transpose()?)
}

pub(crate) fn status(inv: &Inventory) -> Result<Option<Value>> {
    let mut v = load(inv)?;
    if let Some(state) = v.as_mut()
        && let Some(summary) = crate::groups::checkpoint::load(inv, state)?
    {
        state["preview"] = summary;
    }
    if let Some(object) = v.as_mut().and_then(Value::as_object_mut) {
        object.remove("cursor");
        object.remove("tools");
    }
    Ok(v)
}

fn save(inv: &Inventory, state: &Value) -> Result<()> {
    inv.db.execute(
        "INSERT OR REPLACE INTO media_queue(root,progress) VALUES(?1,?2)",
        params![inv.root_key, state.to_string()],
    )?;
    Ok(())
}

fn scan(inv: &Inventory) -> Result<i64> {
    Ok(inv.db.query_row(
        "SELECT COALESCE(MAX(id),0) FROM events WHERE root=?1 AND kind='scan_completed'",
        [&inv.root_key],
        |r| r.get(0),
    )?)
}

fn control(inv: &Inventory, mode: &str, actor: &str) -> Result<Value> {
    let tx = inv.db.unchecked_transaction()?;
    let Some(mut state) = load(inv)? else {
        bail!("no media pass")
    };
    ensure!(
        matches!(state["state"].as_str(), Some("running" | "paused")),
        "no active media pass"
    );
    state["state"] = json!(if mode == "pause" {
        "paused"
    } else {
        "cancelled"
    });
    save(inv, &state)?;
    inv.db.execute(
        "INSERT INTO events(root,actor,kind,after) VALUES(?1,?2,'media_control',?3)",
        params![inv.root_key, actor, state["state"].to_string()],
    )?;
    tx.commit()?;
    Ok(status(inv)?.unwrap_or_default())
}

pub(super) fn lease(inv: &Inventory) -> Result<std::fs::File> {
    // Per-inventory OS lease expires on process exit. Control commands do not take it.
    let lease = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(inv.database.with_added_extension("media.lock"))?;
    lease
        .try_lock()
        .map_err(|_| anyhow::anyhow!("a media pass is already active"))?;
    Ok(lease)
}

pub(crate) fn run(
    inv: &Inventory,
    mode: &str,
    limit: u32,
    workers: u32,
    actor: &str,
) -> Result<Value> {
    if matches!(mode, "pause" | "cancel") {
        return control(inv, mode, actor);
    }
    ensure!(
        matches!(mode, "run" | "step"),
        "queue must be step, run, pause or cancel"
    );
    let _lease = lease(inv)?;
    let scan_id = scan(inv)?;
    ensure!(scan_id > 0, "index the folder before analysis");
    let version = media::version()?;
    let mut state = match load(inv)? {
        Some(v)
            if v["scan"] == scan_id
                && v["tools"] == version
                && matches!(v["state"].as_str(), Some("paused" | "running")) =>
        {
            v
        }
        _ => {
            inv.db
                .execute("DELETE FROM media_preview WHERE root=?1", [&inv.root_key])?;
            let total=inv.db.query_row("SELECT count(*) FROM files WHERE root=?1 AND json_extract(metadata,'$.kind') IN ('image','video')",[&inv.root_key],|r|r.get::<_,i64>(0))?;
            json!({"scan":scan_id,"tools":version,"total":total,"processed":0,"cursor":0,"elapsed_ms":0,"counts":{}})
        }
    };
    state["state"] = json!("running");
    save(inv, &state)?;
    let mut preview = crate::groups::preview::Preview::default();
    let timing = crate::groups::checkpoint::latest_timing(inv).ok();
    loop {
        let _lock = inv.writer_lock()?;
        if load(inv)?.is_some_and(|v| v["state"] != "running") {
            break;
        }
        ensure!(
            scan(inv)? == scan_id && version == media::version()?,
            "inventory or converters changed, start the pass again"
        );
        let after = state["cursor"].as_i64().unwrap_or(0);
        let page = media::page(inv, after, limit, workers, actor, true)?;
        for item in page["items"].as_array().into_iter().flatten() {
            let key = item["status"].as_str().unwrap_or("failed");
            let count = state["counts"][key].as_u64().unwrap_or(0);
            state["counts"][key] = json!(count + 1);
        }
        for field in ["processed", "elapsed_ms"] {
            state[field] = json!(
                state[field].as_u64().unwrap_or_default()
                    + page[field].as_u64().unwrap_or_default()
            );
        }
        state["cursor"] = page["next_after"].clone();
        let elapsed = state["elapsed_ms"].as_f64().unwrap_or(0.0) / 1000.0;
        let done = state["processed"].as_f64().unwrap_or_default();
        if done > 0.0 && elapsed > 0.0 {
            state["files_per_second"] = json!(done / elapsed);
            state["remaining_seconds"] = json!(
                ((state["total"].as_f64().unwrap_or_default() - done).max(0.0) * elapsed / done)
                    .ceil()
            );
        }
        if state["counts"]["setup_required"]
            .as_u64()
            .unwrap_or_default()
            > 0
        {
            state["state"] = json!("needs_setup");
        } else if state["cursor"].is_null() {
            state["state"] = json!(if state["counts"]["failed"].as_u64().unwrap_or(0) > 0 {
                "completed_with_errors"
            } else {
                "completed"
            });
        } else if mode == "step" {
            state["state"] = json!("paused");
        }
        if inv.db.execute("UPDATE media_queue SET progress=?2 WHERE root=?1 AND json_extract(progress,'$.state')='running'",params![inv.root_key,state.to_string()])?==0{break;}
        drop(_lock);
        // Derived dashboard data must never fail a committed analysis page.
        if let Some(timing) = timing {
            let _ = crate::groups::checkpoint::advance(inv, &mut preview, &state, timing);
        }
        if state["state"] != "running" {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    Ok(status(inv)?.unwrap_or_default())
}
