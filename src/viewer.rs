use std::{
    io::{self, Write},
    time::Duration,
};

use anyhow::Result;
use crossterm::{
    cursor,
    event::{self, Event, KeyCode, KeyEventKind, KeyModifiers},
    execute, queue,
    style::Print,
    terminal::{self, Clear, ClearType, EnterAlternateScreen, LeaveAlternateScreen},
};
use unicode_width::UnicodeWidthChar;

use crate::inventory::Inventory;

struct Screen;

impl Drop for Screen {
    fn drop(&mut self) {
        let _ = execute!(io::stdout(), cursor::Show, LeaveAlternateScreen);
        let _ = terminal::disable_raw_mode();
    }
}

fn printable(value: &str, width: u16) -> String {
    let mut remaining = usize::from(width.saturating_sub(1));
    value
        .chars()
        .map(|ch| if ch.is_control() { '�' } else { ch })
        .take_while(|ch| {
            let Some(next) = remaining.checked_sub(ch.width().unwrap_or(0)) else {
                return false;
            };
            remaining = next;
            true
        })
        .collect()
}

pub fn run(inventory: &Inventory) -> Result<()> {
    terminal::enable_raw_mode()?;
    let _screen = Screen;
    let mut output = io::stdout();
    execute!(output, EnterAlternateScreen, cursor::Hide)?;
    let mut view = 0;
    let mut selected = 0usize;
    loop {
        let (width, height) = terminal::size()?;
        let root = printable(&format!("filepnt   {}", inventory.root().display()), width);
        let title = printable(
            &format!(
                "{}   1 Activity  2 Index  3 Plans  ↑↓ Select  q Quit",
                ["Activity", "Index", "Plans"][view]
            ),
            width,
        );
        queue!(
            output,
            cursor::MoveTo(0, 0),
            Clear(ClearType::All),
            Print(root),
            Print("\r\n"),
            Print(title)
        )?;
        let rows = match view {
            1 => inventory.files(0, 100)?["files"].take(),
            2 => inventory.plans(100)?,
            _ => inventory.history(100)?,
        };
        let rows = rows.as_array().map(Vec::as_slice).unwrap_or_default();
        selected = selected.min(rows.len().saturating_sub(1));
        let visible = usize::from(height.saturating_sub(4));
        let top = (selected + 1).saturating_sub(visible);
        for (index, entry) in rows.iter().enumerate().skip(top).take(visible) {
            let marker = if selected == index { "› " } else { "  " };
            let label = row_label(view, entry);
            let line = printable(&format!("{marker}{label}"), width);
            queue!(output, Print("\r\n"), Print(line))?;
        }
        if let Some(entry) = rows.get(selected).filter(|_| height > 3) {
            let detail = match view {
                1 => format!(
                    "{} bytes   {}   annotation {}",
                    entry["metadata"]["bytes"],
                    field(entry, "path"),
                    entry["annotation"]["status"].as_str().unwrap_or("none")
                ),
                2 => format!("Plan {}   scheme {}", entry["plan_id"], entry["scheme"]),
                _ => format!("Run {}   {}", entry["run_id"], entry["after"]),
            };
            queue!(
                output,
                cursor::MoveTo(0, height.saturating_sub(1)),
                Print(printable(&detail, width))
            )?;
        }
        output.flush()?;
        if event::poll(Duration::from_millis(750))?
            && let Event::Key(key) = event::read()?
            && key.kind == KeyEventKind::Press
        {
            match key.code {
                KeyCode::Char('q') | KeyCode::Esc => return Ok(()),
                KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    return Ok(());
                }
                KeyCode::Char(ch @ '1'..='3') => {
                    view = usize::from(ch as u8 - b'1');
                    selected = 0;
                }
                KeyCode::Up => selected = selected.saturating_sub(1),
                KeyCode::Down => selected = (selected + 1).min(rows.len().saturating_sub(1)),
                _ => {}
            }
        }
    }
}

fn field<'a>(entry: &'a serde_json::Value, key: &str) -> &'a str {
    entry[key].as_str().unwrap_or_default()
}

fn row_label(view: usize, entry: &serde_json::Value) -> String {
    let sensitive = if entry["metadata"]["sensitive"] == true
        || entry["after"]["sensitive"] == true
        || entry["before"]["sensitive"] == true
    {
        "[sensitive] "
    } else {
        ""
    };
    match view {
        1 => format!("{}  {sensitive}{}", entry["id"], field(entry, "path")),
        2 => format!(
            "#{}  {}  {} ready",
            entry["plan_id"],
            field(entry, "status"),
            entry["ready"]
        ),
        _ => format!(
            "{}  {}  {}  {sensitive}{}",
            field(entry, "time"),
            field(entry, "actor"),
            field(entry, "kind"),
            field(entry, "path")
        ),
    }
}
