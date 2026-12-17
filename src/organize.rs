use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use rusqlite::{OptionalExtension, params};
use serde::Serialize;
use serde_json::{Value, json};

use crate::{
    fs_scope,
    inventory::{Inventory, path_key},
    policy,
};

#[derive(Serialize)]
struct Move {
    id: i64,
    file_id: i64,
    source: String,
    target: String,
    #[serde(skip_serializing)]
    revision: String,
    status: String,
    detail: Option<String>,
}

const SCHEMES: &[(&str, &str, &[&str])] = &[
    (
        "photo-camera",
        "image",
        &["make", "model", "year", "month", "day"],
    ),
    (
        "photo-date",
        "image",
        &["year", "month", "day", "make", "model"],
    ),
    ("documents", "document", &["extension", "year", "month"]),
    ("audio", "audio", &["artist", "album", "disc"]),
    ("video", "video", &["year", "month", "extension"]),
    ("archives", "archive", &["extension", "year"]),
    ("other", "other", &["extension"]),
];

/// Whether a scheme's target paths come from tags read inside the files
/// (EXIF make, model and capture date; audio artist, album and disc): those
/// paths are content (convention 8.2).
pub(crate) fn uses_embedded_tags(scheme: &str) -> bool {
    SCHEMES
        .iter()
        .any(|(name, kind, _)| *name == scheme && matches!(*kind, "image" | "audio"))
}

impl Inventory {
    /// Plans whose paths come from embedded tags: those built with such a
    /// scheme, and the reversals of them (ORG-003).
    pub(crate) fn tag_plans(&self) -> Result<std::collections::HashSet<i64>> {
        let mut statement = self
            .db
            .prepare("SELECT id, scheme FROM plans WHERE root=?1 ORDER BY id")?;
        let rows = statement
            .query_map([&self.root_key], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut tagged = std::collections::HashSet::new();
        for (id, scheme) in rows {
            // A scheme that cannot be read counts as built from tags.
            let Ok(scheme) = serde_json::from_str::<Value>(&scheme) else {
                tagged.insert(id);
                continue;
            };
            let from_tags = scheme["preset"].as_str().is_some_and(uses_embedded_tags)
                || scheme["undo"]
                    .as_i64()
                    .is_some_and(|original| tagged.contains(&original));
            if from_tags {
                tagged.insert(id);
            }
        }
        Ok(tagged)
    }
}

pub fn schemes() -> Value {
    json!(
        SCHEMES
            .iter()
            .map(
                |(name, kind, components)| json!({"name":name,"kind":kind,"components":components})
            )
            .collect::<Vec<_>>()
    )
}

fn safe_component(value: &str) -> String {
    let value: String = value
        .chars()
        .take(70)
        .map(|c| {
            if c.is_control() || "<>:\"/\\|?*".contains(c) {
                '_'
            } else {
                c
            }
        })
        .collect();
    let value = value.trim_matches(['.', ' ']);
    let stem = value
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    if value.is_empty() {
        return "_unknown".into();
    }
    if matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || ((stem.starts_with("COM") || stem.starts_with("LPT")) && stem.chars().count() == 4)
    {
        return format!("_{value}");
    }
    value.to_owned()
}

fn component(metadata: &Value, part: &str) -> String {
    let date = metadata["format"]["capture_date"]
        .as_str()
        .or_else(|| metadata["modified_date"].as_str());
    let date_part = |start, end| {
        date.and_then(|date| date.get(start..end))
            .filter(|digits| digits.bytes().all(|byte| byte.is_ascii_digit()))
    };
    let value = match part {
        "year" => date_part(0, 4),
        "month" => date_part(5, 7),
        "day" => date_part(8, 10),
        "extension" => metadata["extension"].as_str(),
        field => metadata["format"][field].as_str(),
    };
    safe_component(value.unwrap_or("_unknown"))
}

impl Inventory {
    /// Plans newest first; `before` is the last plan_id of the previous page,
    /// or 0 for the first.
    pub fn plans(&self, before: i64, limit: u32) -> Result<Value> {
        let mut statement = self.db.prepare(
            "SELECT p.id,p.scheme,p.status,
            (SELECT count(*) FROM moves m WHERE m.plan=p.id AND m.status='ready')
            FROM plans p WHERE p.root=?1 AND (?2 = 0 OR p.id < ?2) ORDER BY p.id DESC LIMIT ?3",
        )?;
        crate::limits::check("limit", u64::from(limit), 1, crate::limits::LIST)?;
        let rows = statement.query_map(params![self.root_key, before, limit + 1], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, i64>(3)?,
            ))
        })?;
        let mut plans = Vec::new();
        for row in rows {
            let (id, scheme, status, ready) = row?;
            plans.push(
                json!({"plan_id":id,"scheme":serde_json::from_str::<Value>(&scheme)?,
                "status":status,"ready":ready}),
            );
        }
        let more = plans.len() > limit as usize;
        plans.truncate(limit as usize);
        let next = plans
            .last()
            .filter(|_| more)
            .map(|plan| plan["plan_id"].clone());
        Ok(json!({"items":plans,"next_after":next}))
    }

    pub fn plan(&mut self, scheme: &str, order: Option<&str>, actor: &str) -> Result<Value> {
        let (_, kind, defaults) = SCHEMES
            .iter()
            .find(|(name, _, _)| *name == scheme)
            .context("unknown scheme; use schemes to see available presets")?;
        let order: Vec<_> = order
            .map(|order| order.split(',').map(str::trim).collect())
            .unwrap_or_else(|| defaults.to_vec());
        let mut distinct = std::collections::HashSet::new();
        let allowed = if *kind == "image" {
            SCHEMES[0].2
        } else {
            defaults
        };
        if order.is_empty()
            || order
                .iter()
                .any(|part| !allowed.contains(part) || !distinct.insert(part))
        {
            bail!("component order must contain distinct components from the selected scheme");
        }
        let _lock = self.writer_lock()?;
        self.reconcile()?;
        let scan = self.scan_locked(actor)?["run_id"]
            .as_i64()
            .context("invalid scan ID")?;
        let mut progress = crate::progress::Progress::start(self, crate::progress::Job::Plan, None);
        let tx = self.db.unchecked_transaction()?;
        tx.execute(
            "INSERT INTO plans(root,scan,scheme) VALUES (?1,?2,?3)",
            params![
                self.root_key,
                scan,
                json!({"preset":scheme,"components":order}).to_string()
            ],
        )?;
        let plan = tx.last_insert_rowid();
        {
            let mut files = tx.prepare("SELECT id,path,native_path,metadata FROM files WHERE root=?1 AND json_extract(metadata,'$.kind')=?2")?;
            let mut rows = files.query(params![self.root_key, kind])?;
            while let Some(row) = rows.next()? {
                progress.step(false);
                let file: i64 = row.get(0)?;
                let source: String = row.get(1)?;
                let key: Vec<u8> = row.get(2)?;
                let metadata: Value = serde_json::from_str(&row.get::<_, String>(3)?)?;
                let source_path = Path::new(&source);
                let mut target = PathBuf::new();
                for part in &order {
                    target.push(component(&metadata, part));
                }
                target.push(fs_scope::filename(source_path)?);
                let mut detail = None;
                let mut revision = String::new();
                let status = if path_key(source_path) != key {
                    detail = Some("path requires native encoding");
                    "skipped"
                } else if self.is_sensitive(source_path, &metadata)?
                    || self.is_private_path(source_path)?
                {
                    detail = Some("sensitive file");
                    "skipped"
                } else if target == source_path {
                    "unchanged"
                } else if policy::target_excluded(&self.root, &target)? {
                    detail = Some("destination excluded by inventory policy");
                    "skipped"
                } else if fs_scope::exists(&self.root, &target).unwrap_or(true) {
                    detail = Some("destination exists or cannot be safely opened");
                    "conflict"
                } else {
                    match fs_scope::quick_revision(&self.root, source_path) {
                        Ok(value) => {
                            revision = value;
                            "ready"
                        }
                        Err(_) => {
                            detail = Some("source cannot be verified");
                            "conflict"
                        }
                    }
                };
                tx.execute(
                    "INSERT INTO moves(plan,file,source,target,revision,status,detail)
                    VALUES (?1,?2,?3,?4,?5,?6,?7)",
                    params![
                        plan,
                        file,
                        source,
                        target.to_string_lossy(),
                        revision,
                        status,
                        detail
                    ],
                )?;
            }
        }
        tx.execute("UPDATE moves SET status='conflict',detail='multiple files share destination'
            WHERE plan=?1 AND status='ready' AND lower(target) IN
            (SELECT lower(target) FROM moves WHERE plan=?1 AND status='ready' GROUP BY lower(target) HAVING count(*)>1)",
            [plan])?;
        tx.execute(
            "INSERT INTO events(root,run,actor,kind,path) VALUES (?1,?2,?3,'plan_created',?4)",
            params![self.root_key, scan, actor, plan.to_string()],
        )?;
        tx.commit()?;
        self.show_plan(plan, 0)
    }

    pub fn show_plan(&self, plan: i64, after: i64) -> Result<Value> {
        self.show_plan_page(plan, after, 50)
    }

    /// One page of a plan's moves, `limit` (1 to 100) at a time.
    pub fn show_plan_page(&self, plan: i64, after: i64, limit: u32) -> Result<Value> {
        crate::limits::check("limit", u64::from(limit), 1, crate::limits::LIST)?;
        let (scan, scheme, status): (i64, String, String) = self
            .db
            .query_row(
                "SELECT scan,scheme,status FROM plans WHERE id=?1 AND root=?2",
                params![plan, self.root_key],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .context("unknown plan for this root")?;
        let mut statement = self
            .db
            .prepare("SELECT status,count(*) FROM moves WHERE plan=?1 GROUP BY status")?;
        let counts = statement
            .query_map([plan], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })?
            .collect::<rusqlite::Result<HashMap<_, _>>>()?;
        let mut moves = self.moves(plan, after, None, limit + 1)?;
        let more = moves.len() > limit as usize;
        moves.truncate(limit as usize);
        Ok(
            json!({"plan_id":plan,"scan_id":scan,"scheme":serde_json::from_str::<Value>(&scheme)?,
            "status":status,"counts":counts,"next_after":moves.last().filter(|_| more).map(|item| item.id),"items":moves}),
        )
    }

    fn moves(&self, plan: i64, after: i64, status: Option<&str>, limit: u32) -> Result<Vec<Move>> {
        let mut statement = self.db.prepare(
            "SELECT id,file,source,target,revision,status,detail FROM moves
             WHERE plan=?1 AND id>?2 AND (?3 IS NULL OR status=?3) ORDER BY id LIMIT ?4",
        )?;
        Ok(statement
            .query_map(params![plan, after, status, limit], |r| {
                Ok(Move {
                    id: r.get(0)?,
                    file_id: r.get(1)?,
                    source: r.get(2)?,
                    target: r.get(3)?,
                    revision: r.get(4)?,
                    status: r.get(5)?,
                    detail: r.get(6)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn undo(&mut self, original: i64, actor: &str) -> Result<Value> {
        let _lock = self.writer_lock()?;
        self.reconcile()?;
        self.show_plan(original, 0)?;
        let scan = self.scan_locked(actor)?["run_id"]
            .as_i64()
            .context("invalid scan ID")?;
        let tx = self.db.unchecked_transaction()?;
        tx.execute(
            "INSERT INTO plans(root,scan,scheme) VALUES (?1,?2,?3)",
            params![self.root_key, scan, json!({"undo":original}).to_string()],
        )?;
        let plan = tx.last_insert_rowid();
        let mut progress = crate::progress::Progress::start(self, crate::progress::Job::Undo, None);
        let mut after = 0;
        loop {
            let batch = self.moves(original, after, Some("moved"), 128)?;
            if batch.is_empty() {
                break;
            }
            for item in batch {
                after = item.id;
                progress.step(false);
                let source = Path::new(&item.target);
                let target = Path::new(&item.source);
                let ready = !fs_scope::exists(&self.root, target).unwrap_or(true)
                    && !policy::target_excluded(&self.root, target)?
                    && fs_scope::quick_revision(&self.root, source)
                        .is_ok_and(|rev| rev == item.revision);
                let status = if ready { "ready" } else { "conflict" };
                tx.execute(
                    "INSERT INTO moves(plan,file,source,target,revision,status,detail)
                    VALUES (?1,?2,?3,?4,?5,?6,?7)",
                    params![
                        plan,
                        item.file_id,
                        item.target,
                        item.source,
                        item.revision,
                        status,
                        (!ready).then_some("source changed or original path unavailable")
                    ],
                )?;
            }
        }
        tx.execute(
            "INSERT INTO events(root,run,actor,kind,path) VALUES (?1,?2,?3,'undo_plan_created',?4)",
            params![self.root_key, scan, actor, plan.to_string()],
        )?;
        tx.commit()?;
        let mut preview = self.show_plan(plan, 0)?;
        preview["note"] = json!(format!(
            "nothing has moved yet: apply plan {plan} to reverse plan {original}"
        ));
        Ok(preview)
    }

    pub fn apply(&mut self, plan: i64, actor: &str) -> Result<Value> {
        let _lock = self.writer_lock()?;
        self.reconcile()?;
        let preview = self.show_plan(plan, 0)?;
        if preview["status"] == "applied" {
            return Ok(preview);
        }
        let scan: Option<i64> = self.db.query_row(
            "SELECT max(run) FROM events WHERE root=?1 AND kind='scan_completed'",
            [&self.root_key],
            |row| row.get(0),
        )?;
        if preview["status"] != "preview" && preview["status"] != "applying" {
            bail!("plan cannot be applied");
        }
        if preview["scan_id"] != json!(scan) {
            bail!("plan is stale; create a fresh preview");
        }
        if preview["counts"]["conflict"].as_u64().unwrap_or(0) != 0 {
            bail!("plan contains conflicts; resolve them and create a fresh preview");
        }
        let mut progress = crate::progress::Progress::start(
            self,
            crate::progress::Job::Validate,
            preview["counts"]["ready"].as_u64(),
        );
        let mut after = 0;
        loop {
            let batch = self.moves(plan, after, Some("ready"), 128)?;
            if batch.is_empty() {
                break;
            }
            for item in batch {
                after = item.id;
                self.validate_move(&item)?;
                progress.step(false);
            }
        }
        self.db
            .execute("UPDATE plans SET status='applying' WHERE id=?1", [plan])?;
        drop(progress);
        let mut progress = crate::progress::Progress::start(
            self,
            crate::progress::Job::Move,
            preview["counts"]["ready"].as_u64(),
        );
        let mut after = 0;
        loop {
            let batch = self.moves(plan, after, Some("ready"), 128)?;
            if batch.is_empty() {
                break;
            }
            for item in batch {
                after = item.id;
                self.validate_move(&item)?;
                self.db
                    .execute("UPDATE moves SET status='intent' WHERE id=?1", [item.id])?;
                fs_scope::rename(&self.root, Path::new(&item.source), Path::new(&item.target))
                    .with_context(|| format!("move {} to {}", item.source, item.target))?;
                if fs_scope::quick_revision(&self.root, Path::new(&item.target))? != item.revision {
                    bail!("destination changed during move; operation requires reconciliation");
                }
                self.finish_move(plan, &item, actor)?;
                progress.step(false);
            }
        }
        self.db
            .execute("UPDATE plans SET status='applied' WHERE id=?1", [plan])?;
        self.show_plan(plan, 0)
    }

    fn validate_move(&self, item: &Move) -> Result<()> {
        let source = Path::new(&item.source);
        let target = Path::new(&item.target);
        let (_, metadata) = self.indexed_path(item.file_id)?;
        if self.is_sensitive(source, &metadata)?
            || self.is_private_path(source)?
            || self.is_private_path(target)?
            || policy::target_excluded(&self.root, target)?
            || fs_scope::exists(&self.root, target)?
            || fs_scope::quick_revision(&self.root, source)? != item.revision
        {
            bail!("move precondition changed for {}", item.source);
        }
        Ok(())
    }

    fn finish_move(&self, plan: i64, item: &Move, actor: &str) -> Result<()> {
        let tx = self.db.unchecked_transaction()?;
        tx.execute(
            "UPDATE files SET native_path=?1,path=?2 WHERE id=?3 AND root=?4",
            params![
                path_key(Path::new(&item.target)),
                item.target,
                item.file_id,
                self.root_key
            ],
        )?;
        // The file's record goes with it, in the same transaction (AUG-007).
        let (_, metadata) = self.indexed_path(item.file_id)?;
        if let Ok(identity) = crate::annotations::identity(&metadata) {
            let store = crate::annotations::Store::Main(&tx);
            let source = self.root.join(&item.source);
            if store.own(&identity, &source, &self.root)?.is_some() {
                store.follow(&identity, &identity, &self.root.join(&item.target))?;
            }
        }
        tx.execute("UPDATE moves SET status='moved' WHERE id=?1", [item.id])?;
        tx.execute(
            "INSERT INTO events(root,actor,kind,path,native_path,before,after)
            VALUES (?1,?2,'moved',?3,?4,?5,?6)",
            params![
                self.root_key,
                actor,
                item.target,
                path_key(Path::new(&item.target)),
                json!({"path":item.source,"plan_id":plan}).to_string(),
                json!({"path":item.target,"plan_id":plan}).to_string()
            ],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn reconcile(&self) -> Result<()> {
        self.db.execute(
            "INSERT INTO events(root,run,actor,kind)
            SELECT ?1,start.id,'recovery','scan_interrupted' FROM events start
            WHERE start.root=?1 AND start.kind='scan_started' AND NOT EXISTS
            (SELECT 1 FROM events finish WHERE finish.run=start.id
             AND finish.kind IN ('scan_completed','scan_failed','scan_interrupted'))",
            [&self.root_key],
        )?;
        loop {
            let plan: Option<i64> = self.db.query_row(
                "SELECT p.id FROM plans p JOIN moves m ON m.plan=p.id WHERE p.root=?1 AND m.status='intent' LIMIT 1",
                [&self.root_key], |r| r.get(0)).optional()?;
            let Some(plan) = plan else {
                break;
            };
            for item in self.moves(plan, 0, Some("intent"), 128)? {
                let source = Path::new(&item.source);
                let target = Path::new(&item.target);
                let at_source = fs_scope::quick_revision(&self.root, source)
                    .is_ok_and(|rev| rev == item.revision);
                let at_target = fs_scope::quick_revision(&self.root, target)
                    .is_ok_and(|rev| rev == item.revision);
                match (at_source, at_target) {
                    (true, false) => {
                        self.db
                            .execute("UPDATE moves SET status='ready' WHERE id=?1", [item.id])?;
                    }
                    (false, true) if !fs_scope::exists(&self.root, source)? => {
                        self.finish_move(plan, &item, "recovery")?
                    }
                    _ => {
                        let tx = self.db.unchecked_transaction()?;
                        tx.execute("UPDATE moves SET status='ambiguous', detail='verify source and destination manually' WHERE id=?1",[item.id])?;
                        tx.execute("UPDATE plans SET status='attention' WHERE id=?1", [plan])?;
                        tx.execute(
                            "INSERT INTO events(root,actor,kind,path,after)
                            VALUES (?1,'recovery','move_ambiguous',?2,?3)",
                            params![
                                self.root_key,
                                item.source,
                                json!({"target":item.target,"plan_id":plan}).to_string()
                            ],
                        )?;
                        tx.commit()?;
                    }
                }
            }
        }
        Ok(())
    }
}
