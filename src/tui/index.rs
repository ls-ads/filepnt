//! The cursor is an ordinal within this root. SQLite IDs can have gaps.
use super::{Action, App, Inventory, ROWS, Result, TableState, catalog};
use rusqlite::params;

#[derive(Default)]
pub(super) struct Index {
    pub(super) position: usize,
    pub(super) total: usize,
    start: usize,
    scan: i64,
    pub(super) query: String,
    pub(super) hits: Vec<usize>,
}

impl Index {
    fn search(&mut self, inv: &Inventory) -> Result<()> {
        self.hits.clear();
        if self.query.is_empty() {
            return Ok(());
        }
        let needle = self.query.to_lowercase();
        // Match indexed strings only. No filesystem traversal, annotation lookup
        // or media decoding. Store only the positions needed by n and N.
        let (field, term) = if let Some(s) = needle.strip_prefix("kind:") {
            ("json_extract(metadata,'$.kind')", s.trim())
        } else if let Some(s) = needle.strip_prefix("id:") {
            ("CAST(id AS TEXT)", s.trim())
        } else {
            ("path", needle.as_str())
        };
        if term.is_empty() {
            return Ok(());
        }
        let all = catalog::all(inv);
        let filter = if all { "" } else { "WHERE root=?1" };
        let mut stmt = inv.db.prepare(&format!(
            "SELECT {field},root FROM files {filter} ORDER BY id"
        ))?;
        let mut rows = if all {
            stmt.query([])?
        } else {
            stmt.query([&inv.root_key])?
        };
        let mut previous = Vec::new();
        let mut prefix = String::new();
        let mut pos = 0;
        while let Some(r) = rows.next()? {
            let value = r.get_ref(0)?.as_str_or_null()?.unwrap_or_default();
            let matched = if all && field == "path" {
                let key = r.get_ref(1)?.as_blob()?;
                if key != previous.as_slice() {
                    prefix = catalog::label(&crate::inventory::key_path(key)).to_lowercase();
                    previous = key.to_vec();
                }
                format!("{prefix}{}{value}", std::path::MAIN_SEPARATOR)
                    .to_lowercase()
                    .contains(term)
            } else if field == "path" {
                value.to_lowercase().contains(term)
            } else {
                value == term
            };
            if matched {
                self.hits.push(pos);
            }
            pos += 1;
        }
        Ok(())
    }
    pub(super) fn label(&self, name: &str) -> String {
        let mut label = format!(" {name} · {} of {} ", self.position + 1, self.total);
        if !self.query.is_empty() {
            let result = match self.hits.binary_search(&self.position) {
                Ok(n) => format!("match {}/{}", n + 1, self.hits.len()),
                Err(_) if self.hits.is_empty() => "no matches".to_owned(),
                Err(_) => format!("{} matches", self.hits.len()),
            };
            label.push_str(&format!("· {result} · /{} ", self.query));
        }
        label
    }
}

impl App {
    pub(super) fn read_index(&mut self, inv: &Inventory) -> Result<()> {
        let (scan, total) = if catalog::all(inv) {
            inv.db.query_row("SELECT (SELECT coalesce(max(id),0) FROM events WHERE kind='scan_completed'),(SELECT count(*) FROM files)",[],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,i64>(1)?)))?
        } else {
            let scan: i64 = inv.db.query_row(
                "SELECT coalesce(max(id),0) FROM events WHERE root=?1 AND kind='scan_completed'",
                [&inv.root_key],
                |r| r.get(0),
            )?;
            let total = inv.db.query_row(
                "SELECT count(*) FROM files WHERE root=?1",
                [&inv.root_key],
                |r| r.get::<_, i64>(0),
            )?;
            (scan, total)
        };
        let total = usize::try_from(total)?;
        if scan != self.index.scan || total != self.index.total {
            self.index.scan = scan;
            self.index.total = total;
            self.index.search(inv)?;
        }
        self.jump(inv, self.index.position, true)
    }
    pub(super) fn navigation(&self) -> &Index {
        if self.view == 0 {
            &self.activity.nav
        } else {
            &self.index
        }
    }
    pub(super) fn jump(&mut self, inv: &Inventory, to: usize, reload: bool) -> Result<()> {
        let i = self.navigation();
        let to = to.min(i.total.saturating_sub(1));
        let moved = to != i.position;
        let width = ROWS as usize;
        let old_top = i.start + self.table.offset();
        if reload || to < i.start || to >= i.start + self.rows.len() {
            // Overlap the old and new windows so a single j/k shifts the
            // viewport by one row, including across a fetch boundary.
            let start = if reload && to >= i.start && to < i.start + width {
                i.start
            } else {
                to.saturating_sub(width / 2)
            }
            .min(i.total.saturating_sub(width));

            if self.view == 0 {
                self.rows = self.activity.window(inv, start)?;
            } else if catalog::all(inv) {
                self.rows = catalog::files(inv, start)?;
            } else {
                let cursor = if start == 0 {
                    0
                } else {
                    inv.db.query_row(
                        "SELECT id FROM files WHERE root=?1 ORDER BY id LIMIT 1 OFFSET ?2",
                        params![inv.root_key, (start - 1) as i64],
                        |r| r.get(0),
                    )?
                };
                let page = inv.files(cursor, ROWS, None)?;
                self.rows = match page {
                    serde_json::Value::Object(mut obj) => match obj.remove("items") {
                        Some(serde_json::Value::Array(rows)) => rows,
                        _ => Vec::new(),
                    },
                    _ => Vec::new(),
                };
            }
            if self.view == 0 {
                self.activity.nav.start = start;
            } else {
                self.index.start = start;
            }
            let top = old_top
                .min(to)
                .max(to.saturating_sub(self.height.saturating_sub(1)));
            self.table = TableState::default().with_offset(top.saturating_sub(start));
        }
        let i = if self.view == 0 {
            &mut self.activity.nav
        } else {
            &mut self.index
        };
        i.position = to;
        let local = to - i.start;
        self.table.select(Some(local));
        if moved {
            self.detail_scroll = 0;
        }
        if self.view == 1
            && let Some(row) = self.rows.get_mut(local)
            && row.get("media").is_none()
            && let Some(id) = row["file_id"].as_i64()
            && let Ok(Some(info)) = catalog::summary(inv, id)
        {
            row["media"] = info;
        }
        Ok(())
    }
    pub(super) fn find_index(
        &mut self,
        inv: &Inventory,
        forward: bool,
        query: Option<String>,
    ) -> Result<()> {
        if let Some(q) = query {
            if self.view == 0 {
                self.activity.nav.query = q;
                self.activity.search(inv, 0)?;
            } else {
                self.index.query = q;
                self.index.search(inv)?;
            }
        }
        let hits = &self.navigation().hits;
        if hits.is_empty() {
            return Ok(());
        }
        let pos = self.navigation().position;
        let n = if forward {
            hits.partition_point(|p| *p <= pos) % hits.len()
        } else {
            hits.partition_point(|p| *p < pos)
                .checked_sub(1)
                .unwrap_or(hits.len() - 1)
        };
        let target = hits[n];
        self.detail_focus = false;
        self.jump(inv, target, false)
    }
    pub(super) fn index_action(&mut self, a: Action, inv: &Inventory) -> Result<bool> {
        let pos = self.navigation().position;
        let half = (self.height / 2).max(1);
        let to = match a {
            Action::Down(n) => pos.saturating_add(n),
            Action::Up(n) => pos.saturating_sub(n),
            Action::HalfDown => pos.saturating_add(half),
            Action::HalfUp => pos.saturating_sub(half),
            Action::Page(true) => pos.saturating_add(ROWS as usize),
            Action::Page(false) => pos.saturating_sub(ROWS as usize),
            Action::Top => 0,
            Action::GoTo(n) => n.saturating_sub(1),
            Action::Bottom => usize::MAX,
            Action::Next | Action::Previous => {
                self.find_index(inv, a == Action::Next, None)?;
                return Ok(true);
            }
            _ => return Ok(false),
        };
        self.detail_focus = false;
        self.jump(inv, to, false)?;
        Ok(true)
    }
}
