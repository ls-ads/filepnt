//! The viewer (convention 11): the inventory's activity, files and plans
//! for a person to follow and inspect. It offers no operation the CLI and
//! MCP lack; moving, finding and inspecting rows are presentation.
//!
//! It re-reads the database when another process changes it, which SQLite
//! reports through `PRAGMA data_version`, and on `Ctrl-l`. While idle it
//! checks that counter at most once a second, with no network and no file
//! read, and redraws only when the counter changed or an event arrived
//! (convention 11.5).

pub mod theme;

use std::time::Duration;

use anyhow::Result;
use ratatui::{
    Frame,
    crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers},
    layout::{Constraint, Layout, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Cell, Clear, Paragraph, Row, Table, TableState, Wrap},
};
use serde_json::Value;

use crate::inventory::Inventory;
use theme::Theme;

const VIEWS: [&str; 3] = ["Activity", "Index", "Plans"];
/// Rows read per view.
const ROWS: u32 = 100;

/// What a key, with any count and `g` before it, asks for.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Action {
    Down(usize),
    Up(usize),
    /// `gg`, or `Ngg` for row N.
    Top(Option<usize>),
    Bottom,
    HalfDown,
    HalfUp,
    /// `gt` next view, `Ngt` view N.
    View(Option<usize>),
    PreviousView,
    Find,
    Next,
    Previous,
    Help,
    Refresh,
    /// `Tab` / `Shift-Tab`: focus between the list and the detail pane.
    Focus,
    Quit,
}

/// Counts and the `g` prefix between keys (convention 11.3 and 11.4).
#[derive(Default)]
struct Keys {
    count: Option<usize>,
    g: bool,
}

impl Keys {
    fn press(&mut self, key: KeyEvent) -> Option<Action> {
        let control = key.modifiers.contains(KeyModifiers::CONTROL);
        if let KeyCode::Char(digit @ '0'..='9') = key.code
            && !control
            && !(digit == '0' && self.count.is_none())
        {
            let value = digit.to_digit(10).unwrap_or(0) as usize;
            self.count = Some(
                self.count
                    .unwrap_or(0)
                    .saturating_mul(10)
                    .saturating_add(value),
            );
            return None;
        }
        let count = self.count.take();
        let times = count.unwrap_or(1);
        if std::mem::take(&mut self.g) {
            return match key.code {
                KeyCode::Char('g') => Some(Action::Top(count)),
                KeyCode::Char('t') => Some(Action::View(count)),
                KeyCode::Char('T') => Some(Action::PreviousView),
                _ => None,
            };
        }
        Some(match (key.code, control) {
            (KeyCode::Char('c'), true) => Action::Quit,
            (KeyCode::Char('d'), true) => Action::HalfDown,
            (KeyCode::Char('u'), true) => Action::HalfUp,
            (KeyCode::Char('l'), true) => Action::Refresh,
            (KeyCode::Char('j') | KeyCode::Down, false) => Action::Down(times),
            (KeyCode::Char('k') | KeyCode::Up, false) => Action::Up(times),
            (KeyCode::Char('G'), false) => Action::Bottom,
            (KeyCode::Char('g'), false) => {
                self.g = true;
                self.count = count;
                return None;
            }
            (KeyCode::Char('/'), false) => Action::Find,
            (KeyCode::Char('n'), false) => Action::Next,
            (KeyCode::Char('N'), false) => Action::Previous,
            (KeyCode::Char('?'), false) => Action::Help,
            (KeyCode::Tab | KeyCode::BackTab, _) => Action::Focus,
            (KeyCode::Char('q'), false) => Action::Quit,
            _ => return None,
        })
    }
}

#[derive(PartialEq)]
enum Mode {
    Normal,
    Find(String),
    Help,
}

struct App {
    view: usize,
    rows: Vec<Value>,
    table: TableState,
    keys: Keys,
    mode: Mode,
    query: String,
    note: Option<String>,
    root: String,
    height: usize,
    /// The detail pane has focus: j and k scroll it.
    detail_focus: bool,
    detail_scroll: u16,
}

impl App {
    fn new(root: String, note: Option<String>) -> Self {
        Self {
            view: 0,
            rows: Vec::new(),
            table: TableState::default().with_selected(Some(0)),
            keys: Keys::default(),
            mode: Mode::Normal,
            query: String::new(),
            note,
            root,
            height: 10,
            detail_focus: false,
            detail_scroll: 0,
        }
    }

    fn read(&mut self, inventory: &Inventory) -> Result<()> {
        let rows = match self.view {
            1 => inventory.files(0, ROWS, None)?["items"].take(),
            2 => inventory.plans(0, ROWS)?["items"].take(),
            _ => inventory.history(0, ROWS)?["items"].take(),
        };
        self.rows = match rows {
            Value::Array(rows) => rows,
            _ => Vec::new(),
        };
        let last = self.rows.len().saturating_sub(1);
        self.table
            .select(Some(self.table.selected().unwrap_or(0).min(last)));
        Ok(())
    }

    fn select(&mut self, row: usize) {
        self.detail_scroll = 0;
        self.table
            .select(Some(row.min(self.rows.len().saturating_sub(1))));
    }

    fn selected(&self) -> usize {
        self.table.selected().unwrap_or(0)
    }

    fn find(&mut self, forward: bool) {
        if self.query.is_empty() || self.rows.is_empty() {
            return;
        }
        let query = self.query.to_lowercase();
        let count = self.rows.len();
        let start = self.selected();
        for step in 1..=count {
            let index = if forward {
                (start + step) % count
            } else {
                (start + count - step % count) % count
            };
            if cells(self.view, &self.rows[index])
                .iter()
                .any(|cell| cell.to_lowercase().contains(&query))
            {
                self.select(index);
                self.note = None;
                return;
            }
        }
        self.note = Some(format!("no row matches {}", self.query));
    }

    /// Apply an action; true when the viewer should close.
    fn act(&mut self, action: Action, inventory: &Inventory) -> Result<bool> {
        let half = (self.height / 2).max(1);
        if self.detail_focus {
            let lines = |n: usize| u16::try_from(n).unwrap_or(u16::MAX);
            match action {
                Action::Down(n) => {
                    self.detail_scroll = self.detail_scroll.saturating_add(lines(n));
                    return Ok(false);
                }
                Action::Up(n) => {
                    self.detail_scroll = self.detail_scroll.saturating_sub(lines(n));
                    return Ok(false);
                }
                Action::Top(_) => {
                    self.detail_scroll = 0;
                    return Ok(false);
                }
                _ => {}
            }
        }
        match action {
            Action::Down(n) => self.select(self.selected().saturating_add(n)),
            Action::Up(n) => self.select(self.selected().saturating_sub(n)),
            Action::Top(row) => self.select(row.map_or(0, |row| row.saturating_sub(1))),
            Action::Bottom => self.select(usize::MAX),
            Action::HalfDown => self.select(self.selected().saturating_add(half)),
            Action::HalfUp => self.select(self.selected().saturating_sub(half)),
            Action::View(target) => {
                self.view = match target {
                    Some(n) if (1..=VIEWS.len()).contains(&n) => n - 1,
                    Some(_) => self.view,
                    None => (self.view + 1) % VIEWS.len(),
                };
                self.table.select(Some(0));
                self.read(inventory)?;
            }
            Action::PreviousView => {
                self.view = (self.view + VIEWS.len() - 1) % VIEWS.len();
                self.table.select(Some(0));
                self.read(inventory)?;
            }
            Action::Find => self.mode = Mode::Find(String::new()),
            Action::Next => self.find(true),
            Action::Previous => self.find(false),
            Action::Help => self.mode = Mode::Help,
            Action::Refresh => self.read(inventory)?,
            Action::Focus => self.detail_focus = !self.detail_focus,
            Action::Quit => return Ok(true),
        }
        Ok(false)
    }
}

/// The longest actor: `mcp:` and a client name of at most 64 characters.
const LONGEST_ACTOR: usize = 4 + 64;

/// The Activity view's actor column: the longest actor shown, whole.
fn actor_width(rows: &[Value]) -> u16 {
    let longest = rows
        .iter()
        .filter_map(|row| row["actor"].as_str())
        .map(|actor| actor.chars().count())
        .max()
        .unwrap_or(0);
    u16::try_from(longest.clamp(5, LONGEST_ACTOR)).unwrap_or(5)
}

/// Columns of a view and the text of a row in them.
fn columns(view: usize) -> &'static [&'static str] {
    match view {
        1 => &["file", "path", "kind", "annotation", "bytes"],
        2 => &["plan", "status", "scheme", "ready"],
        _ => &["time", "actor", "kind", "path"],
    }
}

fn text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

fn cells(view: usize, row: &Value) -> Vec<String> {
    let sensitive = [&row["metadata"], &row["after"], &row["before"]]
        .iter()
        .any(|metadata| metadata["sensitive"] == true);
    let marked = |path: String| {
        if sensitive {
            format!("[sensitive] {path}")
        } else {
            path
        }
    };
    let clean = |text: String| text.replace(|c: char| c.is_control(), "\u{fffd}");
    let cells = match view {
        1 => vec![
            text(&row["file_id"]),
            marked(text(&row["path"])),
            text(&row["metadata"]["kind"]),
            text(&row["annotation"]["status"]),
            text(&row["metadata"]["bytes"]),
        ],
        2 => vec![
            text(&row["plan_id"]),
            text(&row["status"]),
            text(&row["scheme"]["preset"]),
            text(&row["ready"]),
        ],
        _ => vec![
            crate::text::time(row["time"].as_str().unwrap_or_default()).unwrap_or_default(),
            text(&row["actor"]),
            text(&row["kind"]),
            marked(text(&row["path"])),
        ],
    };
    cells.into_iter().map(clean).collect()
}

fn detail(view: usize, row: &Value) -> String {
    match view {
        1 => annotation_detail(row),
        2 => format!("plan {} · scheme {}", text(&row["plan_id"]), row["scheme"]),
        _ => format!("run {} · {}", text(&row["run_id"]), row["after"]),
    }
}

/// A file's detail: its annotation, whether it is stale, and the person's
/// earlier text kept as history. Tab focuses the pane to scroll it.
fn annotation_detail(row: &Value) -> String {
    let annotation = &row["annotation"];
    let status = annotation["status"].as_str().unwrap_or("none");
    let mut lines = vec![format!(
        "{} bytes · {} · annotation {status}",
        text(&row["metadata"]["bytes"]),
        text(&row["path"]),
    )];
    if status == "stale" {
        lines.push("stale: the file changed since this annotation was written".into());
    }
    let data = &annotation["data"];
    let fields = |lines: &mut Vec<String>, data: &Value, indent: &str| {
        if let Some(summary) = data["summary"].as_str() {
            lines.push(format!("{indent}summary: {summary}"));
        }
        if let Some(tags) = data["tags"].as_array() {
            let tags: Vec<String> = tags.iter().map(text).collect();
            lines.push(format!("{indent}tags: {}", tags.join(", ")));
        }
        for flag in ["sexual_content", "private_info"] {
            if let Some(value) = data[flag].as_bool() {
                lines.push(format!("{indent}{}: {value}", flag.replace('_', " ")));
            }
        }
    };
    fields(&mut lines, data, "");
    if let Some(history) = data["history"].as_array().filter(|h| !h.is_empty()) {
        lines.push(format!("history ({}), newest first:", history.len()));
        for (index, entry) in history.iter().enumerate() {
            lines.push(format!("  {}.", index + 1));
            fields(&mut lines, entry, "    ");
        }
    }
    lines.join("\n")
}

const HELP: &[(&str, &str)] = &[
    ("j k ↓ ↑", "move down or up; a count first moves that many"),
    ("gg G", "first or last row; Ngg goes to row N"),
    ("Ctrl-d Ctrl-u", "half a page down or up"),
    ("gt gT", "next or previous view; Ngt opens view N"),
    ("/ n N", "find, then the next or previous match"),
    (
        "Tab Shift-Tab",
        "focus the list or the detail pane; j k then scroll it",
    ),
    (
        "P / U",
        "pause / resume MCP model tasks across this profile",
    ),
    ("Ctrl-l", "redraw and re-read the inventory"),
    ("?", "this help; any key closes it"),
    ("q Ctrl-c", "quit"),
];

fn draw(frame: &mut Frame, app: &mut App, theme: &Theme) {
    let [header, body, info, footer] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(3),
        Constraint::Length(5),
        Constraint::Length(1),
    ])
    .areas(frame.area());
    app.height = usize::from(body.height.saturating_sub(3));

    let mut spans = vec![
        Span::styled(" filepnt ", theme.badge(theme.mauve)),
        Span::raw(" "),
    ];
    for (index, name) in VIEWS.iter().enumerate() {
        let label = format!(" {} {name} ", index + 1);
        spans.push(if index == app.view {
            Span::styled(label, theme.badge(theme.blue))
        } else {
            Span::styled(label, Style::new().fg(theme.subtext))
        });
    }
    spans.push(Span::styled(
        format!("  {}", app.root),
        Style::new().fg(theme.overlay),
    ));
    frame.render_widget(Line::from(spans), header);

    let rows: Vec<Row> = app
        .rows
        .iter()
        .map(|row| Row::new(cells(app.view, row).into_iter().map(Cell::from)))
        .collect();
    let widths: Vec<Constraint> = match app.view {
        1 => vec![
            Constraint::Length(6),
            Constraint::Fill(1),
            Constraint::Length(10),
            Constraint::Length(11),
            Constraint::Length(10),
        ],
        2 => vec![
            Constraint::Length(6),
            Constraint::Length(12),
            Constraint::Fill(1),
            Constraint::Length(6),
        ],
        _ => vec![
            Constraint::Length(19),
            // As wide as the longest actor shown, so `cli:terminal` and an
            // agent's `mcp:` name read whole, within reason.
            Constraint::Length(actor_width(&app.rows)),
            Constraint::Length(18),
            Constraint::Fill(1),
        ],
    };
    let empty = app.rows.is_empty();
    let table = Table::new(rows, widths)
        .header(
            Row::new(columns(app.view).iter().copied())
                .style(Style::new().fg(theme.subtext).add_modifier(Modifier::BOLD)),
        )
        .style(Style::new().fg(theme.text))
        .row_highlight_style(theme.cursor_style(true))
        .block(
            Block::new()
                .borders(Borders::ALL)
                .border_style(Style::new().fg(if app.detail_focus {
                    theme.overlay
                } else {
                    theme.mauve
                }))
                .title(format!(" {} ", VIEWS[app.view])),
        );
    frame.render_stateful_widget(table, body, &mut app.table);
    if empty {
        let inner = body.inner(ratatui::layout::Margin::new(2, 2));
        frame.render_widget(
            Paragraph::new("nothing yet; run filepnt index on this folder")
                .style(Style::new().fg(theme.overlay)),
            inner,
        );
    }

    if let Some(row) = app.rows.get(app.selected()) {
        frame.render_widget(
            Paragraph::new(detail(app.view, row))
                .style(Style::new().fg(theme.subtext))
                .wrap(Wrap { trim: false })
                .scroll((app.detail_scroll, 0))
                .block(
                    Block::new()
                        .borders(Borders::ALL)
                        .border_style(Style::new().fg(if app.detail_focus {
                            theme.mauve
                        } else {
                            theme.overlay
                        }))
                        .title(" detail "),
                ),
            info,
        );
    }

    let footer_line = match &app.mode {
        Mode::Find(text) => Line::from(vec![
            Span::styled("/", Style::new().fg(theme.mauve)),
            Span::raw(text.clone()),
        ]),
        _ => match &app.note {
            Some(note) => Line::from(Span::styled(note.clone(), Style::new().fg(theme.peach))),
            None => Line::from(Span::styled(
                "j/k move · gt view · / find · ? help · q quit",
                Style::new().fg(theme.overlay),
            )),
        },
    };
    frame.render_widget(footer_line, footer);

    if app.mode == Mode::Help {
        let area = centered(frame.area(), 60, HELP.len() as u16 + 2);
        let lines: Vec<Line> = HELP
            .iter()
            .map(|(keys, what)| {
                Line::from(vec![
                    Span::styled(format!("{keys:<15}"), Style::new().fg(theme.mauve)),
                    Span::styled(*what, Style::new().fg(theme.text)),
                ])
            })
            .collect();
        frame.render_widget(Clear, area);
        frame.render_widget(
            Paragraph::new(lines).wrap(Wrap { trim: false }).block(
                Block::new()
                    .borders(Borders::ALL)
                    .border_style(Style::new().fg(theme.mauve))
                    .title(" keys "),
            ),
            area,
        );
    }
}

fn centered(area: Rect, width: u16, height: u16) -> Rect {
    let width = width.min(area.width);
    let height = height.min(area.height);
    Rect::new(
        area.x + (area.width - width) / 2,
        area.y + (area.height - height) / 2,
        width,
        height,
    )
}

/// How long the viewer waits for input before it checks the store's change
/// counter: at most once a second (convention 11.5).
const IDLE_CHECK: Duration = Duration::from_millis(1000);

/// With no input for IDLE_CHECK, look at the store's change counter: read
/// again and redraw only when another writer changed it (convention 11.5).
fn idle(app: &mut App, inventory: &Inventory, version: &mut i64) -> Result<bool> {
    let current = inventory.data_version()?;
    if current == *version {
        return Ok(false);
    }
    *version = current;
    app.read(inventory)?;
    Ok(true)
}

pub fn run(inventory: &Inventory) -> Result<()> {
    let (theme, problem) = theme::load();
    let mut app = App::new(inventory.root().display().to_string(), problem);
    app.read(inventory)?;
    let mut version = inventory.data_version()?;
    if crate::supervision::paused()? {
        app.note = Some("MCP model work paused across this profile · U resumes new runs".into());
    }
    let mut terminal = ratatui::init();
    let outcome = (|| -> Result<()> {
        let mut redraw = true;
        loop {
            if redraw {
                terminal.draw(|frame| draw(frame, &mut app, &theme))?;
            }
            if !event::poll(IDLE_CHECK)? {
                redraw = idle(&mut app, inventory, &mut version)?;
                continue;
            }
            // Any event, a resize included, redraws.
            redraw = true;
            let Event::Key(key) = event::read()? else {
                continue;
            };
            if key.kind != KeyEventKind::Press {
                continue;
            }
            match &mut app.mode {
                Mode::Help => app.mode = Mode::Normal,
                Mode::Find(text) => match key.code {
                    KeyCode::Enter => {
                        app.query = std::mem::take(text);
                        app.mode = Mode::Normal;
                        app.find(true);
                    }
                    KeyCode::Esc => app.mode = Mode::Normal,
                    KeyCode::Backspace => {
                        text.pop();
                    }
                    KeyCode::Char(ch) => text.push(ch),
                    _ => {}
                },
                Mode::Normal => {
                    if matches!(key.code, KeyCode::Char('P' | 'U'))
                        && (key.modifiers - KeyModifiers::SHIFT).is_empty()
                    {
                        app.note =
                            Some(crate::supervision::control(key.code == KeyCode::Char('P')));
                        continue;
                    }
                    if let Some(action) = app.keys.press(key) {
                        if action == Action::Refresh {
                            terminal.clear()?;
                        }
                        if app.act(action, inventory)? {
                            return Ok(());
                        }
                    }
                }
            }
        }
    })();
    ratatui::restore();
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{Terminal, backend::TestBackend};
    use serde_json::json;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn keys(text: &str) -> Vec<Action> {
        let mut keys = Keys::default();
        text.chars()
            .filter_map(|ch| keys.press(key(KeyCode::Char(ch))))
            .collect()
    }

    #[test]
    fn shared_keys_take_counts_and_the_g_prefix() {
        assert_eq!(keys("5j"), [Action::Down(5)]);
        assert_eq!(keys("k"), [Action::Up(1)]);
        assert_eq!(keys("gg"), [Action::Top(None)]);
        assert_eq!(keys("12gg"), [Action::Top(Some(12))]);
        assert_eq!(keys("G"), [Action::Bottom]);
        assert_eq!(keys("gt"), [Action::View(None)]);
        assert_eq!(keys("3gt"), [Action::View(Some(3))]);
        assert_eq!(keys("gT"), [Action::PreviousView]);
        let mut tab = Keys::default();
        assert_eq!(tab.press(key(KeyCode::Tab)), Some(Action::Focus));
        assert_eq!(tab.press(key(KeyCode::BackTab)), Some(Action::Focus));
        assert_eq!(
            keys("/nN?q"),
            [
                Action::Find,
                Action::Next,
                Action::Previous,
                Action::Help,
                Action::Quit
            ]
        );
        // Bare digits are counts, not view switches; 0 alone is not a count.
        assert_eq!(keys("2"), []);
        assert_eq!(keys("0j"), [Action::Down(1)]);
        let mut state = Keys::default();
        let control = |ch| KeyEvent::new(KeyCode::Char(ch), KeyModifiers::CONTROL);
        assert_eq!(state.press(control('d')), Some(Action::HalfDown));
        assert_eq!(state.press(control('u')), Some(Action::HalfUp));
        assert_eq!(state.press(control('l')), Some(Action::Refresh));
        assert_eq!(state.press(control('c')), Some(Action::Quit));
    }

    #[test]
    fn file_detail_shows_staleness_and_history() {
        let row = json!({"file_id":1,"path":"note.txt","metadata":{"bytes":12},
            "annotation":{"status":"stale","data":{"summary":"Now.",
                "history":[{"summary":"By hand.","tags":["mine"]}]}}});
        let shown = detail(1, &row);
        for expected in [
            "annotation stale",
            "stale: the file changed",
            "summary: Now.",
            "history (1)",
            "summary: By hand.",
            "tags: mine",
        ] {
            assert!(shown.contains(expected), "{expected} missing from {shown}");
        }
    }

    #[test]
    fn frame_shows_badge_views_rows_and_help() {
        let mut app = App::new("C:/sample".into(), Some("colors.ini: bad slot".into()));
        app.rows = vec![
            json!({"time":"2026-12-11T21:16:32Z","actor":"cli","kind":"added","path":"a.txt","run_id":1}),
            json!({"time":"2026-12-11T21:16:33Z","actor":"mcp","kind":"added","path":"b.txt",
                "after":{"sensitive":true},"run_id":1}),
        ];
        let theme = Theme::catppuccin_mocha();
        let mut terminal = Terminal::new(TestBackend::new(80, 12)).unwrap();
        terminal
            .draw(|frame| draw(frame, &mut app, &theme))
            .unwrap();
        let screen: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        for expected in [
            " filepnt ",
            " 1 Activity ",
            " 2 Index ",
            " 3 Plans ",
            "2026-12-11 21:16:32",
            "a.txt",
            "[sensitive] b.txt",
            "colors.ini: bad slot",
        ] {
            assert!(
                screen.contains(expected),
                "{expected} missing from {screen}"
            );
        }
        app.mode = Mode::Help;
        terminal
            .draw(|frame| draw(frame, &mut app, &theme))
            .unwrap();
        let screen: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(screen.contains(" keys "), "{screen}");
    }

    /// A fresh inventory in a temporary folder with one file, scanned once
    /// from the command line and once by an agent.
    fn sample_inventory() -> (std::path::PathBuf, Inventory) {
        let dir = std::env::temp_dir().join(format!(
            "filepnt-tui-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(dir.join("root")).unwrap();
        std::fs::write(dir.join("root").join("a.txt"), "a").unwrap();
        let mut inventory =
            Inventory::open(&dir.join("inventory.sqlite3"), &dir.join("root")).unwrap();
        inventory.scan_with_scope("cli:terminal", false).unwrap();
        std::fs::write(dir.join("root").join("b.txt"), "b").unwrap();
        inventory.scan_with_scope("mcp:agent", false).unwrap();
        (dir, inventory)
    }

    fn screen(app: &mut App) -> String {
        screen_sized(app, 100, 20)
    }

    fn screen_sized(app: &mut App, width: u16, height: u16) -> String {
        let theme = Theme::catppuccin_mocha();
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|frame| draw(frame, app, &theme)).unwrap();
        terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect()
    }

    /// The README's picture of the viewer: the Index view of a small,
    /// made-up folder, drawn by `draw` into a test terminal and written as
    /// SVG in the theme's colours. Regenerate with
    /// `cargo test --features test-trust --bin filepnt readme_image -- --ignored`.
    #[test]
    #[ignore = "writes docs/images/filepnt.svg; run by hand to regenerate it"]
    fn readme_image() {
        let dir = std::env::temp_dir().join(format!("filepnt-readme-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let root = dir.join("sample");
        let files: [(&str, &str); 10] = [
            (
                "contracts/lease-2026.pdf",
                "lease agreement, flat 3, from March 2026",
            ),
            (
                "contracts/phone-plan.pdf",
                "phone plan terms and monthly charges",
            ),
            (
                "invoices/2026-01-plumber.pdf",
                "invoice for a kitchen sink repair",
            ),
            (
                "invoices/2026-02-electric.pdf",
                "electricity bill for January and February",
            ),
            (
                "invoices/2026-03-internet.pdf",
                "internet service, March 2026",
            ),
            (
                "notes/garden-plan.md",
                "# Garden\nRaised beds, tomatoes, beans and a herb border.",
            ),
            (
                "notes/reading-list.md",
                "# Reading\nNovels and essays to borrow from the library.",
            ),
            ("photos/IMG_0412.jpg", "jpeg"),
            ("photos/IMG_0413.jpg", "jpeg"),
            (
                "recipes/lentil-soup.txt",
                "Red lentils, carrots, cumin, stock. Simmer 25 minutes.",
            ),
        ];
        for (path, text) in files {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let mut inventory = Inventory::open(&dir.join("inventory.sqlite3"), &root).unwrap();
        inventory.scan_with_scope("cli:terminal", true).unwrap();
        let notes: [(&str, &str, &[&str]); 5] = [
            (
                "invoices/2026-02-electric.pdf",
                "Electricity bill for January and February, paid by direct debit.",
                &["invoice", "utilities", "2026"],
            ),
            (
                "invoices/2026-01-plumber.pdf",
                "Plumber's invoice for the kitchen sink repair.",
                &["invoice", "house"],
            ),
            (
                "contracts/lease-2026.pdf",
                "Lease for flat 3, twelve months from March 2026.",
                &["contract", "house"],
            ),
            (
                "notes/garden-plan.md",
                "Plan for raised beds: tomatoes, beans and herbs.",
                &["garden", "plans"],
            ),
            (
                "recipes/lentil-soup.txt",
                "Red lentil soup with carrots and cumin.",
                &["recipe"],
            ),
        ];
        let listed = inventory.files(0, 100, None).unwrap();
        let id_of = |path: &str| {
            listed["items"]
                .as_array()
                .unwrap()
                .iter()
                .find(|row| row["path"].as_str().unwrap().replace('\\', "/") == path)
                .and_then(|row| row["file_id"].as_i64())
                .unwrap()
        };
        for (path, summary, tags) in notes {
            let revision = crate::fs_scope::revision(&root, std::path::Path::new(path)).unwrap();
            inventory
                .merge_annotation(
                    id_of(path),
                    revision,
                    ("by hand".into(), crate::models::CALLER),
                    crate::content::Update {
                        summary: Some(summary.into()),
                        tags: Some(tags.iter().map(|tag| (*tag).to_owned()).collect()),
                        ..Default::default()
                    },
                    "cli:terminal",
                    false,
                )
                .unwrap();
        }
        let mut app = App::new("sample".into(), None);
        app.view = 1;
        app.read(&inventory).unwrap();
        let selected = app
            .rows
            .iter()
            .position(|row| {
                row["path"].as_str().unwrap().replace('\\', "/") == "invoices/2026-02-electric.pdf"
            })
            .unwrap();
        app.select(selected);
        // Paths as most readers' systems write them, whichever made it.
        for row in &mut app.rows {
            if let Some(path) = row["path"].as_str() {
                row["path"] = json!(path.replace('\\', "/"));
            }
        }
        let theme = Theme::catppuccin_mocha();
        let (width, height) = (100u16, 21u16);
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal
            .draw(|frame| draw(frame, &mut app, &theme))
            .unwrap();
        let svg = svg_of(
            terminal.backend().buffer(),
            &theme,
            "filepnt's viewer: the Index view of a small folder, its files with kind, annotation status and size, and below them the summary and tags of the selected invoice",
        );
        let out = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/images/filepnt.svg");
        std::fs::create_dir_all(out.parent().unwrap()).unwrap();
        std::fs::write(&out, svg).unwrap();
        drop(inventory);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A terminal buffer as SVG: one cell is 8.4 by 18 at 14px, on the
    /// theme's base, as the family's other pictures are drawn.
    fn svg_of(buffer: &ratatui::buffer::Buffer, theme: &Theme, title: &str) -> String {
        use ratatui::style::{Color, Modifier};
        let (cell_w, cell_h, pad_x, pad_y) = (8.4_f64, 18.0_f64, 22.4_f64, 14.0_f64);
        let area = buffer.area;
        let hex = |color: Color, fallback: Color| -> String {
            match if color == Color::Reset {
                fallback
            } else {
                color
            } {
                Color::Rgb(r, g, b) => format!("#{r:02x}{g:02x}{b:02x}"),
                _ => match fallback {
                    Color::Rgb(r, g, b) => format!("#{r:02x}{g:02x}{b:02x}"),
                    _ => "#cdd6f4".into(),
                },
            }
        };
        let escape = |text: &str| {
            text.replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;")
                .replace('"', "&quot;")
        };
        let (w, h) = (
            pad_x * 2.0 + f64::from(area.width) * cell_w,
            pad_y * 2.0 + f64::from(area.height) * cell_h,
        );
        let mut out = format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {w:.1} {h:.1}\" width=\"{:.0}\" height=\"{:.0}\" font-family=\"'Cascadia Mono', 'SF Mono', Menlo, Consolas, 'DejaVu Sans Mono', 'Liberation Mono', monospace\" font-size=\"14\" xml:space=\"preserve\" style=\"white-space:pre\">\n<title>{}</title>\n<rect width=\"{w:.1}\" height=\"{h:.1}\" rx=\"8\" fill=\"#1e1e2e\"/>\n",
            w.ceil(),
            h.ceil(),
            escape(title)
        );
        let mut texts = String::new();
        for y in 0..area.height {
            let top = pad_y + f64::from(y) * cell_h;
            // Backgrounds, a run of one colour as one rectangle.
            let mut x = 0;
            while x < area.width {
                let bg = buffer[(x, y)].bg;
                let start = x;
                while x < area.width && buffer[(x, y)].bg == bg {
                    x += 1;
                }
                if bg != Color::Reset {
                    out.push_str(&format!(
                        "<rect x=\"{:.1}\" y=\"{top:.1}\" width=\"{:.1}\" height=\"{cell_h:.1}\" fill=\"{}\"/>\n",
                        pad_x + f64::from(start) * cell_w,
                        f64::from(x - start) * cell_w,
                        hex(bg, theme.surface0)
                    ));
                }
            }
            // Text, a run of one style as one element; box lines one by one.
            let style = |x: u16| {
                let cell = &buffer[(x, y)];
                (cell.fg, cell.modifier.contains(Modifier::BOLD))
            };
            let mut x = 0;
            while x < area.width {
                let symbol = buffer[(x, y)].symbol();
                if symbol == " " {
                    x += 1;
                    continue;
                }
                let start = x;
                let key = style(x);
                let single = !symbol
                    .chars()
                    .all(|ch| ch.is_alphanumeric() || ch.is_ascii());
                let mut run = String::new();
                if single {
                    run.push_str(symbol);
                    x += 1;
                } else {
                    while x < area.width && style(x) == key {
                        let symbol = buffer[(x, y)].symbol();
                        if !symbol
                            .chars()
                            .all(|ch| ch.is_alphanumeric() || ch.is_ascii())
                        {
                            break;
                        }
                        // A gap of two spaces starts a new element, so a
                        // renderer that folds spaces keeps the columns.
                        if symbol == " " && x + 1 < area.width && buffer[(x + 1, y)].symbol() == " "
                        {
                            break;
                        }
                        run.push_str(symbol);
                        x += 1;
                    }
                }
                let trimmed = run.trim_end();
                let cols = trimmed.chars().count();
                let left = pad_x + f64::from(start) * cell_w;
                let fill = hex(key.0, theme.text);
                let bold = if key.1 { " font-weight=\"bold\"" } else { "" };
                let baseline = top + 13.0;
                if cols == 1 {
                    texts.push_str(&format!(
                        "<text x=\"{:.1}\" y=\"{baseline:.1}\" text-anchor=\"middle\" fill=\"{fill}\"{bold}>{}</text>\n",
                        left + cell_w / 2.0,
                        escape(trimmed)
                    ));
                } else {
                    texts.push_str(&format!(
                        "<text x=\"{left:.1}\" y=\"{baseline:.1}\" textLength=\"{:.1}\" lengthAdjust=\"spacingAndGlyphs\" fill=\"{fill}\"{bold}>{}</text>\n",
                        cols as f64 * cell_w,
                        escape(trimmed)
                    ));
                }
            }
        }
        out.push_str(&texts);
        out.push_str("</svg>\n");
        out
    }

    #[test]
    fn the_viewer_shows_cli_and_mcp_runs_from_the_inventory() {
        let (dir, inventory) = sample_inventory();
        let mut app = App::new("sample".into(), None);
        app.read(&inventory).unwrap();
        let actors: Vec<&str> = app
            .rows
            .iter()
            .filter_map(|row| row["actor"].as_str())
            .collect();
        assert!(actors.contains(&"cli:terminal"), "{actors:?}");
        assert!(actors.contains(&"mcp:agent"), "{actors:?}");
        let shown = screen(&mut app);
        for expected in ["cli:terminal", "mcp:agent", "added", "a.txt", "b.txt"] {
            assert!(shown.contains(expected), "{expected} missing from {shown}");
        }
        // The detail pane names the selected event's run.
        assert!(detail(0, &app.rows[0]).starts_with("run "));
        drop(inventory);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// An MCP actor is `mcp:` and a client name of up to 64 characters; the
    /// Activity view shows the longest whole.
    #[test]
    fn the_longest_mcp_actor_is_shown_whole() {
        let (dir, mut inventory) = sample_inventory();
        let longest = format!("mcp:{}", "c".repeat(64));
        std::fs::write(dir.join("root").join("c.txt"), "c").unwrap();
        inventory.scan_with_scope(&longest, false).unwrap();
        let mut app = App::new("sample".into(), None);
        app.read(&inventory).unwrap();
        let shown = screen_sized(&mut app, 200, 20);
        assert!(shown.contains(&longest), "{shown}");
        drop(inventory);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn tab_moves_focus_and_j_k_scroll_the_focused_pane() {
        let (dir, inventory) = sample_inventory();
        let mut app = App::new("sample".into(), None);
        app.read(&inventory).unwrap();
        assert!(app.rows.len() > 2);
        app.act(Action::Down(1), &inventory).unwrap();
        assert_eq!((app.selected(), app.detail_scroll), (1, 0));
        app.act(Action::Focus, &inventory).unwrap();
        assert!(app.detail_focus);
        app.act(Action::Down(3), &inventory).unwrap();
        app.act(Action::Up(1), &inventory).unwrap();
        // The list keeps its row; the detail pane scrolled.
        assert_eq!((app.selected(), app.detail_scroll), (1, 2));
        app.act(Action::Focus, &inventory).unwrap();
        assert!(!app.detail_focus);
        app.act(Action::Down(1), &inventory).unwrap();
        assert_eq!(app.selected(), 2);
        drop(inventory);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_viewer_writes_nothing() {
        let (dir, inventory) = sample_inventory();
        let before = inventory.db.total_changes();
        let mut app = App::new("sample".into(), None);
        app.read(&inventory).unwrap();
        for action in [
            Action::View(Some(2)),
            Action::Bottom,
            Action::Focus,
            Action::Down(2),
            Action::Focus,
            Action::View(Some(3)),
            Action::PreviousView,
            Action::Refresh,
            Action::HalfDown,
            Action::HalfUp,
            Action::Top(None),
            Action::Find,
            Action::Help,
        ] {
            app.mode = Mode::Normal;
            assert!(!app.act(action, &inventory).unwrap());
            let _ = screen(&mut app);
        }
        assert_eq!(inventory.db.total_changes(), before);
        drop(inventory);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn an_idle_viewer_redraws_only_when_another_writer_changed_the_store() {
        assert!(IDLE_CHECK <= Duration::from_secs(1));
        let (dir, inventory) = sample_inventory();
        let mut app = App::new("sample".into(), None);
        app.read(&inventory).unwrap();
        let rows = app.rows.len();
        let mut version = inventory.data_version().unwrap();
        // Nothing changed: no read, no redraw, however often it looks.
        for _ in 0..3 {
            assert!(!idle(&mut app, &inventory, &mut version).unwrap());
        }
        assert_eq!(app.rows.len(), rows);
        // Another writer scans: the next look reads and redraws, once.
        let mut other = Inventory::open(&dir.join("inventory.sqlite3"), &dir.join("root")).unwrap();
        std::fs::write(dir.join("root").join("c.txt"), "c").unwrap();
        other.scan_with_scope("cli:terminal", false).unwrap();
        assert!(idle(&mut app, &inventory, &mut version).unwrap());
        assert!(app.rows.len() > rows);
        assert!(!idle(&mut app, &inventory, &mut version).unwrap());
        drop((inventory, other));
        let _ = std::fs::remove_dir_all(dir);
    }
}
