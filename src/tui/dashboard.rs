//! Read queue checkpoints and advance a bounded preview of the root store.
use super::{Action, Theme};
use crate::{inventory::Inventory, media_queue};
use anyhow::Result;
use ratatui::{
    Frame,
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::Paragraph,
};
use rusqlite::{OptionalExtension, params};
use serde_json::Value;

#[derive(Default)]
pub(super) struct Dashboard {
    jobs: Vec<String>,
    other_queues: Vec<String>,
    selected: Vec<u8>,
    queue: Option<Value>,
    groups: Option<Value>,
    saved: Option<Value>,
    preview: crate::groups::preview::Preview,
    waiting: bool,
    through: i64,
    scroll: usize,
    max_scroll: usize,
}

fn number(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}
fn clock(s: u64) -> String {
    format!("{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}
fn count(v: &Value, key: &str) -> u64 {
    v[key].as_u64().unwrap_or(0)
}

impl Dashboard {
    pub(super) fn read(&mut self, inv: &Inventory) -> Result<()> {
        let tx = inv.db.unchecked_transaction()?;
        self.selected = inv.root_key.clone();
        let queue = media_queue::load(inv)?;
        self.saved = queue
            .as_ref()
            .map(|q| crate::groups::checkpoint::load(inv, q))
            .transpose()?
            .flatten();
        let latest: i64 = tx.query_row(
            "SELECT coalesce(max(id),0) FROM events WHERE root=?1",
            [&inv.root_key],
            |r| r.get(0),
        )?;
        // The initial lookup walks back to the most recent grouping. Subsequent
        // refreshes inspect only new events, even on a very large inventory.
        let since = if latest < self.through {
            0
        } else {
            self.through
        };
        let snapshot:Option<String>=tx.query_row(
            "SELECT after FROM events WHERE root=?1 AND id>?2 AND kind='media_grouped' ORDER BY id DESC LIMIT 1",
            params![inv.root_key,since],|r|r.get(0)).optional()?;
        tx.commit()?;
        if since == 0 || snapshot.is_some() {
            self.groups = snapshot.and_then(|s| serde_json::from_str(&s).ok());
        }
        self.through = latest;
        self.queue = queue;
        if self.saved.is_some() {
            self.preview = Default::default();
            self.waiting = false;
        } else {
            self.advance(inv);
        }
        Ok(())
    }
    pub(super) fn read_jobs(&mut self, inv: &Inventory) -> Result<()> {
        self.poll_jobs(inv);
        self.other_queues.clear();
        if super::catalog::all(inv) {
            let mut stmt=inv.db.prepare("SELECT root,json_extract(progress,'$.processed'),json_extract(progress,'$.total') FROM media_queue WHERE root<>?1 AND json_extract(progress,'$.state')='running' ORDER BY root")?;
            let mut rows = stmt.query([&self.selected])?;
            while let Some(r) = rows.next()? {
                let folder =
                    super::catalog::label(&crate::inventory::key_path(r.get_ref(0)?.as_blob()?));
                self.other_queues.push(format!(
                    "Media analysis   {} / {}\n{folder}",
                    number(r.get::<_, i64>(1)?.max(0) as u64),
                    number(r.get::<_, i64>(2)?.max(0) as u64)
                ));
            }
        }
        Ok(())
    }

    pub(super) fn poll_jobs(&mut self, inv: &Inventory) -> bool {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let mut jobs = Vec::new();
        for s in crate::progress::live(inv) {
            let elapsed = now.saturating_sub(s.started);
            let mut line = format!("{}   {}", s.job.label(), number(s.done));
            if let Some(n) = s.total.filter(|&n| n > 0) {
                line.push_str(&format!(
                    " / {}   {:.1}%",
                    number(n),
                    s.done as f64 * 100.0 / n as f64
                ));
            } else {
                line.push_str(if s.done == 1 { " file" } else { " files" });
            }
            line.push_str(&format!("   {}", clock(elapsed)));
            if s.failed > 0 {
                line.push_str(&format!("   {} failed", number(s.failed)));
            }
            if elapsed > 0 && s.done > 0 {
                let rate = s.done as f64 / elapsed as f64;
                line.push_str(&format!("   {rate:.2} files/s"));
                if let Some(n) = s.total.filter(|&n| n > s.done) {
                    line.push_str(&format!(
                        "   ETA {}",
                        clock(((n - s.done) as f64 / rate).ceil() as u64)
                    ));
                }
            }
            if super::catalog::all(inv)
                && let Ok(key) =
                    inv.db
                        .query_row("SELECT root FROM events WHERE id=?1", [s.event], |r| {
                            r.get::<_, Vec<u8>>(0)
                        })
            {
                line.push_str(&format!(
                    "\n{}",
                    super::catalog::label(&crate::inventory::key_path(&key))
                ));
            }
            jobs.push(line);
        }
        let changed = self.jobs != jobs;
        self.jobs = jobs;
        changed
    }

    pub(super) fn advance(&mut self, inv: &Inventory) -> bool {
        let Some(q) = self.queue.as_ref() else {
            self.preview = Default::default();
            self.waiting = false;
            return false;
        };
        let timing = crate::groups::checkpoint::timing(self.groups.as_ref());
        self.waiting = self.preview.update(inv, q, timing).is_err();
        true
    }
    pub(super) fn pending(&self) -> bool {
        self.preview.pending() || self.waiting
    }
    pub(super) fn navigate(&mut self, a: Action, half: usize) -> bool {
        self.scroll = match a {
            Action::Down(n) => self.scroll.saturating_add(n),
            Action::Up(n) => self.scroll.saturating_sub(n),
            Action::HalfDown => self.scroll.saturating_add(half),
            Action::HalfUp => self.scroll.saturating_sub(half),
            Action::Bottom => self.max_scroll,
            Action::Top => 0,
            Action::GoTo(n) => n.saturating_sub(1),
            Action::Focus | Action::Find | Action::Next | Action::Previous => return true,
            _ => return false,
        }
        .min(self.max_scroll);
        true
    }
    pub(super) fn draw(&mut self, frame: &mut Frame, area: Rect, t: &Theme) {
        let width = usize::from(area.width.saturating_sub(2));
        let mut lines: Vec<Line> = vec![];
        let accent = |color| Style::new().fg(color).add_modifier(Modifier::BOLD);
        let muted = Style::new().fg(t.subtext);
        let title = |s: &str| Line::styled(format!(" {s}"), accent(t.mauve));
        let row = |label: &str, value: String| {
            Line::from(vec![
                Span::styled(format!(" {label}  "), muted),
                Span::styled(value, Style::new().fg(t.text)),
            ])
        };
        let pair = |lines: &mut Vec<Line<'static>>, a: Line<'static>, b: Line<'static>| {
            let split = 32.max(a.width() + 2);
            if split + b.width() <= width {
                let pad = split - a.width();
                let mut l = a;
                l.spans.push(Span::raw(" ".repeat(pad)));
                l.spans.extend(b.spans);
                lines.push(l);
            } else {
                lines.extend([a, b]);
            }
        };
        let running = self.queue.as_ref().is_some_and(|q| q["state"] == "running");
        let n = self.jobs.len() + self.other_queues.len() + usize::from(running);
        if n == 0 {
            lines.push(title("No running jobs"));
        } else if !self.jobs.is_empty() || !self.other_queues.is_empty() {
            lines.push(title(&format!("Running jobs · {n}")));
            for job in self.jobs.iter().chain(&self.other_queues) {
                let mut parts = job.lines();
                lines.push(row("RUNNING", parts.next().unwrap_or_default().to_owned()));
                if let Some(folder) = parts.next() {
                    let available = width.saturating_sub(4);
                    let skip = folder.chars().count().saturating_sub(available);
                    let prefix = if skip > 0 { "…" } else { "" };
                    lines.push(Line::styled(
                        format!(
                            "   {prefix}{}",
                            folder.chars().skip(skip).collect::<String>()
                        ),
                        muted,
                    ));
                }
            }
        }
        if let Some(q) = &self.queue {
            lines.push(title("Media analysis"));
            let (state, color) = match q["state"].as_str() {
                Some("running") => ("RUNNING", t.green),
                Some("paused") => ("PAUSED", t.peach),
                Some("cancelled") => ("CANCELLED", t.peach),
                Some("completed") => ("COMPLETE", t.green),
                Some("completed_with_errors") => ("COMPLETE WITH ERRORS", t.red),
                Some("needs_setup") => ("NEEDS SETUP", t.red),
                _ => ("UNKNOWN", t.subtext),
            };
            let (done, total) = (count(q, "processed"), count(q, "total"));
            let ratio = if total == 0 {
                0.0
            } else {
                (done as f64 / total as f64).min(1.0)
            };
            let percent = if total == 0 {
                "—".to_owned()
            } else {
                format!("{:.2}%", ratio * 100.0)
            };
            let label = format!(" {} / {}   {percent}", number(done), number(total));
            let mut heading = Line::from(vec![
                Span::raw(" "),
                Span::styled(format!(" {state} "), t.badge(color)),
            ]);
            if heading.width() + label.len() > width {
                lines.push(heading);
                heading = Line::default();
            }
            heading.spans.push(Span::styled(label, accent(t.text)));
            lines.push(heading);
            let filled = (ratio * width as f64).floor() as usize;
            lines.push(Line::from(vec![
                Span::raw(" "),
                Span::styled("━".repeat(filled), Style::new().fg(t.teal)),
                Span::styled("─".repeat(width - filled), Style::new().fg(t.overlay)),
            ]));
            let rate = q["files_per_second"]
                .as_f64()
                .filter(|v| *v > 0.0)
                .map(|v| format!("{v:.2} files/s"))
                .unwrap_or_else(|| "—".into());
            let eta = q["remaining_seconds"]
                .as_f64()
                .filter(|s| state == "RUNNING" && *s >= 0.0)
                .map(|s| clock(s.ceil() as u64))
                .unwrap_or_else(|| "—".into());
            pair(
                &mut lines,
                row("Average", rate),
                row("Remaining", number(total.saturating_sub(done))),
            );
            pair(
                &mut lines,
                row("Elapsed", clock(count(q, "elapsed_ms") / 1000)),
                row("ETA", eta),
            );
            lines.push(Line::default());
            lines.push(title("Extraction   /   committed pages"));
            let c = &q["counts"];
            let failures = count(c, "failed");
            let mut failed = row("Failed", number(failures));
            if failures > 0 {
                failed = failed.style(accent(t.red));
            }
            pair(
                &mut lines,
                row("Recorded", number(count(c, "recorded"))),
                failed,
            );
            pair(
                &mut lines,
                row("Cached", number(count(c, "cached"))),
                row("Unavailable", number(count(c, "unavailable"))),
            );
            pair(
                &mut lines,
                row("Skipped", number(count(c, "skipped"))),
                row("Needs setup", number(count(c, "setup_required"))),
            );
        }
        if self.queue.is_some() || self.groups.is_some() {
            lines.push(Line::default());
            let live = self.saved.as_ref().or(self.preview.summary.as_ref());
            lines.push(title(
                match (live.is_some(), self.waiting, self.preview.pending()) {
                    _ if self
                        .saved
                        .as_ref()
                        .is_some_and(|v| v["catching_up"] == true) =>
                    {
                        "Saved estimates · catching up"
                    }
                    _ if self.saved.is_some() => "Saved estimates · root store",
                    (true, true, _) => "Live estimates · retrying",
                    (false, true, _) => "Last snapshot · preview pending",
                    (true, _, true) => "Live estimates · catching up",
                    (true, _, _) => "Live estimates · root store",
                    _ => "Last grouping snapshot",
                },
            ));
            if let Some(g) = live.or(self.groups.as_ref()) {
                let groups = &g["groups"];
                pair(
                    &mut lines,
                    row(
                        if live.is_some() {
                            "Observations"
                        } else {
                            "Files checked"
                        },
                        number(count(g, "current")),
                    ),
                    row("Sessions", number(count(groups, "session"))),
                );
                pair(
                    &mut lines,
                    row("Exact copies", number(count(g, "duplicate_copies"))),
                    row("Hard links", number(count(g, "hard_link_paths"))),
                );
                pair(
                    &mut lines,
                    row("Candidate bytes", number(count(g, "candidate_bytes"))),
                    row("Exact groups", number(count(groups, "exact"))),
                );
                pair(
                    &mut lines,
                    row(
                        "Similar photo groups",
                        number(count(groups, "similar_photo")),
                    ),
                    row(
                        "Similar video groups",
                        number(count(groups, "similar_video")),
                    ),
                );
                pair(
                    &mut lines,
                    row("Explicit bursts", number(count(groups, "burst"))),
                    row("Inferred bursts", number(count(groups, "inferred_burst"))),
                );
            } else {
                lines.push(Line::styled(" No grouping results yet", muted));
            }
            lines.push(Line::default());
            lines.push(Line::styled(
                " Local analysis · GPU and inference cost unavailable",
                muted,
            ));
        } else if n == 0 {
            lines.push(Line::styled(
                " Waiting for indexing, annotation or other Filepnt work.",
                muted,
            ));
        }
        self.max_scroll = lines.len().saturating_sub(usize::from(area.height));
        self.scroll = self.scroll.min(self.max_scroll);
        frame.render_widget(Paragraph::new(lines).scroll((self.scroll as u16, 0)), area);
    }
}
