//! The analysis worker or a companion publishes aggregate counts. Opening the
//! viewer never writes a checkpoint or reconstructs a persisted preview.
use super::{Timing, preview::Preview};
use crate::{inventory::Inventory, media_queue};
use anyhow::{Context, Result};
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use std::time::Duration;

pub(crate) fn timing(groups: Option<&Value>) -> Timing {
    groups
        .and_then(|g| serde_json::from_value(g["timing"].clone()).ok())
        .unwrap_or(Timing {
            burst_gap_ms: 2000,
            burst_span_ms: 30000,
            session_gap_s: 1800,
        })
}

pub(crate) fn latest_timing(inv: &Inventory) -> Result<Timing> {
    let last:Option<String>=inv.db.query_row(
        "SELECT after FROM events WHERE root=?1 AND kind='media_grouped' ORDER BY id DESC LIMIT 1",
        [&inv.root_key],|row|row.get(0)).optional()?;
    Ok(timing(
        last.and_then(|s| serde_json::from_str(&s).ok()).as_ref(),
    ))
}

fn target(q: &Value) -> i64 {
    q["cursor"]
        .as_i64()
        .unwrap_or(if q["processed"].as_u64().unwrap_or(0) > 0 {
            i64::MAX
        } else {
            0
        })
}

pub(crate) fn load(inv: &Inventory, q: &Value) -> Result<Option<Value>> {
    let row:Option<(i64,String)>=inv.db.query_row(
        "SELECT through_id,summary FROM media_preview
         WHERE root=?1 AND scan=?2 AND tools=?3 AND processed<=?4 AND elapsed_ms<=?5 AND through_id<=?6",
        params![inv.root_key,q["scan"].as_i64(),q["tools"].as_str(),q["processed"].as_i64(),q["elapsed_ms"].as_i64(),target(q)],
        |r| Ok((r.get(0)?,r.get(1)?))).optional()?;
    let Some((through, raw)) = row else {
        return Ok(None);
    };
    let Ok(mut v) = serde_json::from_str::<Value>(&raw) else {
        return Ok(None);
    };
    if !v.is_object() {
        return Ok(None);
    }
    v["catching_up"] = json!(through < target(q));
    Ok(Some(v))
}

pub(crate) fn advance(inv: &Inventory, p: &mut Preview, q: &Value, timing: Timing) -> Result<()> {
    p.update(inv, q, timing)?;
    let Some(summary) = p.summary.as_ref() else {
        return Ok(());
    };
    // One atomic write, guarded against another publisher racing ahead,
    // a queue reset and an old reader publishing after a new scan.
    inv.db.execute(
        "INSERT INTO media_preview(root,scan,tools,processed,elapsed_ms,through_id,summary)
         SELECT root,?2,?3,?4,?5,?6,?7 FROM media_queue
         WHERE root=?1 AND json_extract(progress,'$.scan')=?2
          AND json_extract(progress,'$.tools')=?3 AND json_extract(progress,'$.processed')>=?4
          AND json_extract(progress,'$.elapsed_ms')>=?5
          AND coalesce(json_extract(progress,'$.cursor'),9223372036854775807)>=?6
         ON CONFLICT(root) DO UPDATE SET scan=excluded.scan,tools=excluded.tools,
          processed=excluded.processed,elapsed_ms=excluded.elapsed_ms,
          through_id=excluded.through_id,summary=excluded.summary
         WHERE media_preview.scan<>excluded.scan OR media_preview.tools<>excluded.tools
          OR media_preview.through_id<excluded.through_id
          OR media_preview.processed>json_extract((SELECT progress FROM media_queue WHERE root=?1),'$.processed')",
        params![inv.root_key,q["scan"].as_i64(),q["tools"].as_str(),q["processed"].as_i64(),q["elapsed_ms"].as_i64(),p.through(),summary.to_string()])?;
    Ok(())
}

pub(crate) fn follow(inv: &Inventory) -> Result<Value> {
    let timing = latest_timing(inv)?;
    let mut progress = crate::progress::Progress::start(inv, crate::progress::Job::Follow, None);
    let mut p = Preview::default();
    let mut last = None;
    let mut retries = 0;
    loop {
        let q = media_queue::load(inv)?.context("no media pass")?;
        let running = q["state"] == "running";
        if last.as_ref() != Some(&q) || p.pending() {
            if let Err(e) = advance(inv, &mut p, &q, timing) {
                if retries >= 30 {
                    return Err(e);
                }
                retries += 1;
                std::thread::sleep(Duration::from_secs(1));
                continue;
            }
            if let Some(summary) = &p.summary {
                progress.set(summary["current"].as_u64().unwrap_or(0), 0);
            }
            last = Some(q.clone());
            retries = 0;
        }
        if !running && !p.pending() {
            return Ok(load(inv, &q)?.unwrap_or_default());
        }
        std::thread::sleep(if p.pending() {
            Duration::from_millis(350)
        } else {
            Duration::from_secs(2)
        });
    }
}
