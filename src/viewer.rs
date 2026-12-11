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
    loop {
        let (width, height) = terminal::size()?;
        let root = printable(
            &inventory.root().to_string_lossy(),
            width.saturating_sub(10),
        );
        queue!(
            output,
            cursor::MoveTo(0, 0),
            Clear(ClearType::All),
            Print(format!("filepnt   {root}\r\n")),
            Print(printable("Recent activity   q quit", width))
        )?;
        let events = inventory.history(u32::from(height.saturating_sub(2)))?;
        if let Some(events) = events.as_array() {
            for entry in events.iter().take(usize::from(height.saturating_sub(2))) {
                let time = entry["time"].as_str().unwrap_or_default();
                let actor = entry["actor"].as_str().unwrap_or_default();
                let kind = entry["kind"].as_str().unwrap_or_default();
                let path = entry["path"].as_str().unwrap_or_default();
                let sensitive = if entry["after"]["sensitive"] == true
                    || entry["before"]["sensitive"] == true
                {
                    "[sensitive] "
                } else {
                    ""
                };
                let line = printable(
                    &format!("{time}  {actor:<3}  {kind:<14}  {sensitive}{path}"),
                    width,
                );
                queue!(output, Print("\r\n"), Print(line))?;
            }
        }
        output.flush()?;
        if event::poll(Duration::from_millis(750))?
            && let Event::Key(key) = event::read()?
            && key.kind == KeyEventKind::Press
            && (key.code == KeyCode::Char('q')
                || key.code == KeyCode::Esc
                || (key.code == KeyCode::Char('c')
                    && key.modifiers.contains(KeyModifiers::CONTROL)))
        {
            return Ok(());
        }
    }
}
