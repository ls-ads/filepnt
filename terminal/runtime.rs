// Browser host for a shared Ratatui application. Keep in sync with the
// other terminal crates using datapnt.com's terminal verification script.
extern crate self as ratatui;
pub use ui::*;

pub mod crossterm {
    pub mod event {
        bitflags::bitflags! {
            #[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
            pub struct KeyModifiers: u8 {
                const NONE=0; const SHIFT=1; const CONTROL=2; const ALT=4;
                const SUPER=8; const HYPER=16; const META=32;
            }
        }
        #[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
        pub enum KeyCode {
            Backspace,
            Enter,
            Left,
            Right,
            Up,
            Down,
            Home,
            End,
            PageUp,
            PageDown,
            Tab,
            BackTab,
            Delete,
            Insert,
            F(u8),
            Char(char),
            Null,
            Esc,
        }
        #[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
        pub enum KeyEventKind {
            Press,
            Repeat,
            Release,
        }
        #[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
        pub struct KeyEvent {
            pub code: KeyCode,
            pub modifiers: KeyModifiers,
            pub kind: KeyEventKind,
        }
        impl KeyEvent {
            pub const fn new(code: KeyCode, modifiers: KeyModifiers) -> Self {
                Self {
                    code,
                    modifiers,
                    kind: KeyEventKind::Press,
                }
            }
        }
        impl From<KeyCode> for KeyEvent {
            fn from(code: KeyCode) -> Self {
                Self::new(code, KeyModifiers::NONE)
            }
        }
        #[derive(Clone, Debug, PartialEq, Eq)]
        pub enum Event {
            Key(KeyEvent),
            Resize(u16, u16),
            Paste(String),
            FocusGained,
            FocusLost,
        }
        impl Event {
            pub fn as_key_event(&self) -> Option<KeyEvent> {
                if let Self::Key(k) = self {
                    Some(*k)
                } else {
                    None
                }
            }
        }
    }
}

// The host passes UTF-8 JSON through a bounded buffer. Only this module
// exports these names. No host pointer is ever dereferenced by Rust.
mod web_terminal {
    use super::Browser;
    use super::crossterm::event::{KeyCode as K, KeyEvent, KeyModifiers};
    use serde_json::{Value, json};
    use std::cell::RefCell;
    use ui::{Terminal, backend::TestBackend, style::Color};

    thread_local! {
        static BUFFER:RefCell<Vec<u8>>=const{RefCell::new(Vec::new())};
        static APP:RefCell<Option<Browser>>=const{RefCell::new(None)};
    }
    fn key(v: &Value) -> Option<KeyEvent> {
        let s = v["key"].as_str()?;
        let m = KeyModifiers::from_bits_truncate(v["mods"].as_u64().unwrap_or(0) as u8);
        let code = match s {
            "Tab" if m.contains(KeyModifiers::SHIFT) => K::BackTab,
            "Tab" => K::Tab,
            "Backspace" => K::Backspace,
            "Delete" => K::Delete,
            "Escape" => K::Esc,
            "Enter" => K::Enter,
            "ArrowUp" => K::Up,
            "ArrowDown" => K::Down,
            "ArrowLeft" => K::Left,
            "ArrowRight" => K::Right,
            "Home" => K::Home,
            "End" => K::End,
            "PageUp" => K::PageUp,
            "PageDown" => K::PageDown,
            "Insert" => K::Insert,
            _ if s.chars().count() == 1 => K::Char(s.chars().next()?),
            _ if s.starts_with('F') => K::F(s[1..].parse().ok()?),
            _ => return None,
        };
        Some(KeyEvent::new(code, m))
    }
    fn color(c: Color) -> i32 {
        match c {
            Color::Reset => -1,
            Color::Rgb(r, g, b) => i32::from_be_bytes([0, r, g, b]),
            Color::Indexed(n) => -2 - i32::from(n),
            _ => {
                -2 - i32::from(match c {
                    Color::Black => 0u8,
                    Color::Red => 1,
                    Color::Green => 2,
                    Color::Yellow => 3,
                    Color::Blue => 4,
                    Color::Magenta => 5,
                    Color::Cyan => 6,
                    Color::Gray => 7,
                    Color::DarkGray => 8,
                    Color::LightRed => 9,
                    Color::LightGreen => 10,
                    Color::LightYellow => 11,
                    Color::LightBlue => 12,
                    Color::LightMagenta => 13,
                    Color::LightCyan => 14,
                    _ => 15,
                })
            }
        }
    }
    pub(super) fn dispatch(v: &Value) -> Value {
        APP.with_borrow_mut(|slot| {
            if let Some(data) = v.get("init") {
                *slot = Some(Browser::new(data.clone()))
            }
            let Some(app) = slot else {
                return json!({"error":"Open a resource to start."});
            };
            let w = v["cols"].as_u64().unwrap_or(100).clamp(40, 280) as u16;
            let h = v["rows"].as_u64().unwrap_or(30).clamp(12, 110) as u16;
            if let Some(data) = v.get("update") {
                app.update(data.clone())
            }
            if let Some(k) = key(v) {
                if app.key(k, h) {
                    return json!({"quit":true});
                }
            }
            let mut term = Terminal::new(TestBackend::new(w, h)).expect("memory terminal");
            term.draw(|f| app.draw(f)).expect("draw");
            let buffer = term.backend().buffer();
            let mut runs = Vec::new();
            for y in 0..h {
                let mut x = 0;
                while x < w {
                    let first = &buffer[(x, y)];
                    let start = x;
                    let mut text = String::new();
                    while x < w {
                        let c = &buffer[(x, y)];
                        if (c.fg, c.bg, c.modifier) != (first.fg, first.bg, first.modifier) {
                            break;
                        }
                        text.push_str(c.symbol());
                        x += unicode_width::UnicodeWidthStr::width(c.symbol()).max(1) as u16;
                    }
                    if first.bg != Color::Reset
                        || !first.modifier.is_empty()
                        || !text.trim().is_empty()
                    {
                        runs.push((
                            start,
                            y,
                            text,
                            color(first.fg),
                            color(first.bg),
                            first.modifier.bits(),
                            x - start,
                        ));
                    }
                }
            }
            json!({"runs":runs,"cols":w,"rows":h,"effect":app.effect()})
        })
    }
    #[unsafe(no_mangle)]
    pub extern "C" fn reserve_input(size: u32) -> *mut u8 {
        BUFFER.with_borrow_mut(|b| {
            if size > 32 * 1024 * 1024 {
                return std::ptr::null_mut();
            }
            b.resize(size as usize, 0);
            b.as_mut_ptr()
        })
    }
    #[unsafe(no_mangle)]
    pub extern "C" fn render_frame() -> u32 {
        BUFFER.with_borrow_mut(|b| {
            let out = match serde_json::from_slice(b) {
                Ok(v) => dispatch(&v),
                Err(_) => json!({"error":"Invalid input"}),
            };
            *b = serde_json::to_vec(&out).unwrap();
            b.len() as u32
        })
    }
    #[unsafe(no_mangle)]
    pub extern "C" fn output_ptr() -> *const u8 {
        BUFFER.with_borrow(|b| b.as_ptr())
    }
}
