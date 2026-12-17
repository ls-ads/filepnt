//! Colours. Catppuccin Mocha by default, and the same built-in themes and
//! the same slots as gridpnt and storypnt, so the tools look like one
//! family. Taken from storypnt's theme module.
//!
//! No background is ever painted except for a highlight or a badge, so the
//! terminal's own background, transparent or not, shows through.
//!
//! The one place to change them is `colors.ini` in filepnt's config
//! folder: a built-in theme by name, and any slot given as `#RRGGBB` on top
//! of it. Whatever is set is then fitted to what the terminal
//! can show, down to no colour at all under `NO_COLOR`.

#[cfg(not(target_arch = "wasm32"))]
use std::path::Path;

use ratatui::style::{Color, Modifier, Style};

#[cfg(not(target_arch = "wasm32"))]
use crate::folders;

#[derive(Clone, Debug, PartialEq)]
pub struct Theme {
    /// Ordinary text.
    pub text: Color,
    /// Quieter text: labels, the words beside a dial.
    pub subtext: Color,
    /// Quietest text: hints, things not set.
    pub overlay: Color,
    /// Borders of the pane without focus; the cursor row with focus.
    pub surface2: Color,
    /// The cursor row without focus.
    pub surface0: Color,
    /// Text on a coloured badge.
    pub crust: Color,
    /// The accent: the focused border, the filled part of a dial.
    pub mauve: Color,
    pub red: Color,
    pub peach: Color,
    pub green: Color,
    pub teal: Color,
    pub blue: Color,
    /// True when the terminal asked for no colour: highlights then use
    /// reverse video and underline instead.
    pub no_color: bool,
}

/// The built-in themes, by the names `colors.ini` takes.
pub const BUILT_IN: &[&str] = &[
    "catppuccin-mocha",
    "catppuccin-macchiato",
    "catppuccin-frappe",
    "catppuccin-latte",
    "tokyo-night",
    "gruvbox-dark",
    "nord",
    "rose-pine",
];

/// How many colours the terminal can show.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ColorDepth {
    TrueColor,
    Indexed256,
    None,
}

impl Theme {
    pub const fn catppuccin_mocha() -> Self {
        Theme {
            text: Color::Rgb(0xcd, 0xd6, 0xf4),
            subtext: Color::Rgb(0xa6, 0xad, 0xc8),
            overlay: Color::Rgb(0x6c, 0x70, 0x86),
            surface2: Color::Rgb(0x58, 0x5b, 0x70),
            surface0: Color::Rgb(0x31, 0x32, 0x44),
            crust: Color::Rgb(0x11, 0x11, 0x1b),
            mauve: Color::Rgb(0xcb, 0xa6, 0xf7),
            red: Color::Rgb(0xf3, 0x8b, 0xa8),
            peach: Color::Rgb(0xfa, 0xb3, 0x87),
            green: Color::Rgb(0xa6, 0xe3, 0xa1),
            teal: Color::Rgb(0x94, 0xe2, 0xd5),
            blue: Color::Rgb(0x89, 0xb4, 0xfa),
            no_color: false,
        }
    }

    pub const fn catppuccin_macchiato() -> Self {
        Theme {
            text: Color::Rgb(0xca, 0xd3, 0xf5),
            subtext: Color::Rgb(0xa5, 0xad, 0xcb),
            overlay: Color::Rgb(0x6e, 0x73, 0x8d),
            surface2: Color::Rgb(0x5b, 0x60, 0x78),
            surface0: Color::Rgb(0x36, 0x3a, 0x4f),
            crust: Color::Rgb(0x18, 0x19, 0x26),
            mauve: Color::Rgb(0xc6, 0xa0, 0xf6),
            red: Color::Rgb(0xed, 0x87, 0x96),
            peach: Color::Rgb(0xf5, 0xa9, 0x7f),
            green: Color::Rgb(0xa6, 0xda, 0x95),
            teal: Color::Rgb(0x8b, 0xd5, 0xca),
            blue: Color::Rgb(0x8a, 0xad, 0xf4),
            no_color: false,
        }
    }

    pub const fn catppuccin_frappe() -> Self {
        Theme {
            text: Color::Rgb(0xc6, 0xd0, 0xf5),
            subtext: Color::Rgb(0xa5, 0xad, 0xce),
            overlay: Color::Rgb(0x73, 0x79, 0x94),
            surface2: Color::Rgb(0x62, 0x68, 0x80),
            surface0: Color::Rgb(0x41, 0x45, 0x59),
            crust: Color::Rgb(0x23, 0x26, 0x34),
            mauve: Color::Rgb(0xca, 0x9e, 0xe6),
            red: Color::Rgb(0xe7, 0x82, 0x84),
            peach: Color::Rgb(0xef, 0x9f, 0x76),
            green: Color::Rgb(0xa6, 0xd1, 0x89),
            teal: Color::Rgb(0x81, 0xc8, 0xbe),
            blue: Color::Rgb(0x8c, 0xaa, 0xee),
            no_color: false,
        }
    }

    pub const fn catppuccin_latte() -> Self {
        Theme {
            text: Color::Rgb(0x4c, 0x4f, 0x69),
            subtext: Color::Rgb(0x6c, 0x6f, 0x85),
            overlay: Color::Rgb(0x9c, 0xa0, 0xb0),
            surface2: Color::Rgb(0xac, 0xb0, 0xbe),
            surface0: Color::Rgb(0xcc, 0xd0, 0xda),
            crust: Color::Rgb(0xdc, 0xe0, 0xe8),
            mauve: Color::Rgb(0x88, 0x39, 0xef),
            red: Color::Rgb(0xd2, 0x0f, 0x39),
            peach: Color::Rgb(0xfe, 0x64, 0x0b),
            green: Color::Rgb(0x40, 0xa0, 0x2b),
            teal: Color::Rgb(0x17, 0x92, 0x99),
            blue: Color::Rgb(0x1e, 0x66, 0xf5),
            no_color: false,
        }
    }

    pub const fn tokyo_night() -> Self {
        Theme {
            text: Color::Rgb(0xc0, 0xca, 0xf5),
            subtext: Color::Rgb(0xa9, 0xb1, 0xd6),
            overlay: Color::Rgb(0x56, 0x5f, 0x89),
            surface2: Color::Rgb(0x41, 0x48, 0x68),
            surface0: Color::Rgb(0x29, 0x2e, 0x42),
            crust: Color::Rgb(0x15, 0x16, 0x1e),
            mauve: Color::Rgb(0xbb, 0x9a, 0xf7),
            red: Color::Rgb(0xf7, 0x76, 0x8e),
            peach: Color::Rgb(0xff, 0x9e, 0x64),
            green: Color::Rgb(0x9e, 0xce, 0x6a),
            teal: Color::Rgb(0x73, 0xda, 0xca),
            blue: Color::Rgb(0x7a, 0xa2, 0xf7),
            no_color: false,
        }
    }

    pub const fn gruvbox_dark() -> Self {
        Theme {
            text: Color::Rgb(0xeb, 0xdb, 0xb2),
            subtext: Color::Rgb(0xbd, 0xae, 0x93),
            overlay: Color::Rgb(0x92, 0x83, 0x74),
            surface2: Color::Rgb(0x66, 0x5c, 0x54),
            surface0: Color::Rgb(0x3c, 0x38, 0x36),
            crust: Color::Rgb(0x1d, 0x20, 0x21),
            mauve: Color::Rgb(0xd3, 0x86, 0x9b),
            red: Color::Rgb(0xfb, 0x49, 0x34),
            peach: Color::Rgb(0xfe, 0x80, 0x19),
            green: Color::Rgb(0xb8, 0xbb, 0x26),
            teal: Color::Rgb(0x8e, 0xc0, 0x7c),
            blue: Color::Rgb(0x83, 0xa5, 0x98),
            no_color: false,
        }
    }

    pub const fn nord() -> Self {
        Theme {
            text: Color::Rgb(0xec, 0xef, 0xf4),
            subtext: Color::Rgb(0xd8, 0xde, 0xe9),
            overlay: Color::Rgb(0x61, 0x6e, 0x88),
            surface2: Color::Rgb(0x4c, 0x56, 0x6a),
            surface0: Color::Rgb(0x3b, 0x42, 0x52),
            crust: Color::Rgb(0x2e, 0x34, 0x40),
            mauve: Color::Rgb(0xb4, 0x8e, 0xad),
            red: Color::Rgb(0xbf, 0x61, 0x6a),
            peach: Color::Rgb(0xd0, 0x87, 0x70),
            green: Color::Rgb(0xa3, 0xbe, 0x8c),
            teal: Color::Rgb(0x8f, 0xbc, 0xbb),
            blue: Color::Rgb(0x81, 0xa1, 0xc1),
            no_color: false,
        }
    }

    pub const fn rose_pine() -> Self {
        Theme {
            text: Color::Rgb(0xe0, 0xde, 0xf4),
            subtext: Color::Rgb(0x90, 0x8c, 0xaa),
            overlay: Color::Rgb(0x6e, 0x6a, 0x86),
            surface2: Color::Rgb(0x52, 0x4f, 0x67),
            surface0: Color::Rgb(0x26, 0x23, 0x3a),
            crust: Color::Rgb(0x19, 0x17, 0x24),
            mauve: Color::Rgb(0xc4, 0xa7, 0xe7),
            red: Color::Rgb(0xeb, 0x6f, 0x92),
            peach: Color::Rgb(0xf6, 0xc1, 0x77),
            green: Color::Rgb(0x9c, 0xcf, 0xd8),
            teal: Color::Rgb(0x31, 0x74, 0x8f),
            blue: Color::Rgb(0xeb, 0xbc, 0xba),
            no_color: false,
        }
    }

    /// A built-in theme by its name, or the short name a person might give
    /// it: `latte` for `catppuccin-latte`.
    pub fn by_name(name: &str) -> Option<Theme> {
        let theme = match name.trim().to_ascii_lowercase().as_str() {
            "catppuccin-mocha" | "mocha" => Theme::catppuccin_mocha(),
            "catppuccin-macchiato" | "macchiato" => Theme::catppuccin_macchiato(),
            "catppuccin-frappe" | "frappe" => Theme::catppuccin_frappe(),
            "catppuccin-latte" | "latte" => Theme::catppuccin_latte(),
            "tokyo-night" | "tokyonight" => Theme::tokyo_night(),
            "gruvbox-dark" | "gruvbox" => Theme::gruvbox_dark(),
            "nord" => Theme::nord(),
            "rose-pine" | "rosepine" => Theme::rose_pine(),
            _ => return None,
        };
        Some(theme)
    }

    /// The same theme, reduced to what the terminal can show.
    pub fn for_depth(&self, depth: ColorDepth) -> Theme {
        let convert: fn(Color) -> Color = match depth {
            ColorDepth::TrueColor => return self.clone(),
            ColorDepth::Indexed256 => to_256,
            ColorDepth::None => |_| Color::Reset,
        };
        Theme {
            text: convert(self.text),
            subtext: convert(self.subtext),
            overlay: convert(self.overlay),
            surface2: convert(self.surface2),
            surface0: convert(self.surface0),
            crust: convert(self.crust),
            mauve: convert(self.mauve),
            red: convert(self.red),
            peach: convert(self.peach),
            green: convert(self.green),
            teal: convert(self.teal),
            blue: convert(self.blue),
            no_color: depth == ColorDepth::None,
        }
    }

    /// Style for a solid label such as the name of the current view.
    pub fn badge(&self, bg: Color) -> Style {
        if self.no_color {
            Style::new().add_modifier(Modifier::REVERSED | Modifier::BOLD)
        } else {
            Style::new()
                .fg(self.crust)
                .bg(bg)
                .add_modifier(Modifier::BOLD)
        }
    }

    /// Style for the row under the cursor, in the pane with focus or without.
    pub fn cursor_style(&self, focused: bool) -> Style {
        if self.no_color {
            if focused {
                Style::new().add_modifier(Modifier::REVERSED)
            } else {
                Style::new().add_modifier(Modifier::UNDERLINED)
            }
        } else {
            Style::new().bg(if focused {
                self.surface2
            } else {
                self.surface0
            })
        }
    }
}

/// The theme `colors.ini` sets, or the default where there is no such
/// file, fitted to the terminal filepnt was started in. With it, what is
/// wrong with the file, if anything: the default is used then, and the
/// person is told why rather than kept from their work.
#[cfg(not(target_arch = "wasm32"))]
pub fn load() -> (Theme, Option<String>) {
    let var = |name: &str| std::env::var(name).ok();
    let depth = detect_depth(&var);
    let Some(path) = colors_path() else {
        return (Theme::catppuccin_mocha().for_depth(depth), None);
    };
    let (theme, problem) = match read_colors(&path) {
        Ok(theme) => (theme, None),
        Err(problem) => (Theme::catppuccin_mocha(), Some(problem)),
    };
    (theme.for_depth(depth), problem)
}

/// Where the viewer reads its colours: `colors.ini` in the per-user config
/// folder (convention 11).
#[cfg(not(target_arch = "wasm32"))]
fn colors_path() -> Option<std::path::PathBuf> {
    folders::config_dir().ok().map(|dir| dir.join("colors.ini"))
}

/// The theme the file at `path` sets; the default when there is no file.
#[cfg(not(target_arch = "wasm32"))]
fn read_colors(path: &Path) -> Result<Theme, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => parse_colors(&text).map_err(|problem| format!("{}: {problem}", path.display())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Theme::catppuccin_mocha()),
        Err(error) => Err(format!("cannot read {}: {error}", path.display())),
    }
}

/// The theme `colors.ini` sets: `theme = NAME` first, wherever it is in the
/// file, then each slot given as `slot = #RRGGBB` on top. Lines may sit
/// under a `[colors]` heading or none; `#` or `;` at the start of a line,
/// or ` ;` after a value, begins a comment. A `#` after `=` is a colour.
pub fn parse_colors(text: &str) -> Result<Theme, String> {
    let mut entries = Vec::new();
    for line in text.lines() {
        let line = line.trim().trim_start_matches('\u{feff}');
        if line.is_empty() || line.starts_with(['#', ';', '[']) {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            return Err(format!(
                "`{line}` is not `slot = #RRGGBB` or `theme = NAME`"
            ));
        };
        let value = value.split(" ;").next().unwrap_or(value).trim();
        entries.push((key.trim().to_ascii_lowercase(), value.to_string()));
    }
    let mut theme = Theme::catppuccin_mocha();
    for (_, name) in entries
        .iter()
        .filter(|(key, value)| key == "theme" && !value.is_empty())
    {
        theme = Theme::by_name(name).ok_or_else(|| {
            format!(
                "there is no theme `{name}`: the built-in ones are {}",
                BUILT_IN.join(", ")
            )
        })?;
    }
    for (key, value) in entries
        .iter()
        .filter(|(key, value)| key != "theme" && !value.is_empty())
    {
        let colour = parse_hex(value)
            .ok_or_else(|| format!("`{value}` for `{key}` is not a colour: write it as #RRGGBB"))?;
        let slot = match key.as_str() {
            "text" => &mut theme.text,
            "subtext" => &mut theme.subtext,
            "overlay" => &mut theme.overlay,
            "surface2" => &mut theme.surface2,
            "surface0" => &mut theme.surface0,
            "crust" => &mut theme.crust,
            "mauve" | "accent" => &mut theme.mauve,
            "red" => &mut theme.red,
            "peach" => &mut theme.peach,
            "green" => &mut theme.green,
            "teal" => &mut theme.teal,
            "blue" => &mut theme.blue,
            _ => {
                return Err(format!(
                    "there is no colour `{key}`: the slots are text, subtext, overlay, surface2, surface0, crust, \
                     mauve (or accent), red, peach, green, teal and blue"
                ));
            }
        };
        *slot = colour;
    }
    Ok(theme)
}

/// A colour written `#RRGGBB`.
pub fn parse_hex(text: &str) -> Option<Color> {
    let hex = text.trim().strip_prefix('#')?;
    if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let channel = |at: usize| u8::from_str_radix(&hex[at..at + 2], 16).ok();
    Some(Color::Rgb(channel(0)?, channel(2)?, channel(4)?))
}

/// Work out the terminal's colour capability from environment variables.
pub fn detect_depth(var: &dyn Fn(&str) -> Option<String>) -> ColorDepth {
    // Per https://no-color.org: any non-empty NO_COLOR disables colour.
    if var("NO_COLOR").is_some_and(|v| !v.is_empty()) {
        return ColorDepth::None;
    }
    let term = var("TERM").unwrap_or_default().to_ascii_lowercase();
    if term == "dumb" {
        return ColorDepth::None;
    }
    let colorterm = var("COLORTERM").unwrap_or_default().to_ascii_lowercase();
    if colorterm.contains("truecolor") || colorterm.contains("24bit") {
        return ColorDepth::TrueColor;
    }
    if var("WT_SESSION").is_some_and(|v| !v.is_empty()) || term.ends_with("-direct") {
        return ColorDepth::TrueColor;
    }
    if term.contains("256color") {
        return ColorDepth::Indexed256;
    }
    if cfg!(windows) {
        ColorDepth::TrueColor
    } else {
        ColorDepth::Indexed256
    }
}

/// Map an RGB colour to the nearest entry in the standard xterm 256-colour
/// palette (the 6x6x6 colour cube 16..=231 and the grey ramp 232..=255).
pub fn to_256(color: Color) -> Color {
    let Color::Rgb(r, g, b) = color else {
        return color;
    };
    const LEVELS: [u8; 6] = [0, 95, 135, 175, 215, 255];

    let mut best_index = 16u8;
    let mut best_dist = u32::MAX;
    for ri in 0..6u8 {
        for gi in 0..6u8 {
            for bi in 0..6u8 {
                let d = dist_sq(
                    r,
                    g,
                    b,
                    LEVELS[ri as usize],
                    LEVELS[gi as usize],
                    LEVELS[bi as usize],
                );
                if d < best_dist {
                    best_dist = d;
                    best_index = 16 + 36 * ri + 6 * gi + bi;
                }
            }
        }
    }
    for step in 0..24u8 {
        let grey = 8 + 10 * step;
        let d = dist_sq(r, g, b, grey, grey, grey);
        if d < best_dist {
            best_dist = d;
            best_index = 232 + step;
        }
    }
    Color::Indexed(best_index)
}

fn dist_sq(r1: u8, g1: u8, b1: u8, r2: u8, g2: u8, b2: u8) -> u32 {
    let dr = i32::from(r1) - i32::from(r2);
    let dg = i32::from(g1) - i32::from(g2);
    let db = i32::from(b1) - i32::from(b2);
    (dr * dr + dg * dg + db * db) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let pairs: Vec<(String, String)> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        move |name: &str| {
            pairs
                .iter()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.clone())
        }
    }

    #[test]
    fn colour_depth_respects_no_color_truecolor_and_256() {
        assert_eq!(
            detect_depth(&env(&[("NO_COLOR", "1"), ("COLORTERM", "truecolor")])),
            ColorDepth::None
        );
        assert_eq!(detect_depth(&env(&[("TERM", "dumb")])), ColorDepth::None);
        assert_eq!(
            detect_depth(&env(&[
                ("COLORTERM", "truecolor"),
                ("TERM", "xterm-256color")
            ])),
            ColorDepth::TrueColor
        );
        assert_eq!(
            detect_depth(&env(&[("TERM", "tmux-256color")])),
            ColorDepth::Indexed256
        );
        assert_eq!(
            detect_depth(&env(&[("WT_SESSION", "abc")])),
            ColorDepth::TrueColor
        );
    }

    #[test]
    fn a_built_in_theme_is_named_and_slots_are_set_on_top_of_it() {
        for name in BUILT_IN {
            assert!(Theme::by_name(name).is_some(), "{name}");
        }
        let custom =
            parse_colors("[colors]\ntheme = nord\naccent = #112233 ; mine\nred = #ff0000\n")
                .unwrap();
        assert_eq!(custom.mauve, Color::Rgb(0x11, 0x22, 0x33));
        assert_eq!(custom.red, Color::Rgb(0xff, 0x00, 0x00));
        assert_eq!(custom.text, Theme::nord().text);
        // The theme is set first wherever it is written.
        let late = parse_colors("red = #ff0000\ntheme = latte").unwrap();
        assert_eq!(
            (late.red, late.text),
            (Color::Rgb(0xff, 0, 0), Theme::catppuccin_latte().text)
        );
        assert_eq!(parse_colors("").unwrap(), Theme::catppuccin_mocha());
    }

    #[test]
    fn a_colors_file_that_cannot_be_used_says_why() {
        assert!(
            parse_colors("theme = nope")
                .unwrap_err()
                .contains("catppuccin-mocha")
        );
        assert!(
            parse_colors("red = not-hex")
                .unwrap_err()
                .contains("#RRGGBB")
        );
        assert!(
            parse_colors("bogus = #112233")
                .unwrap_err()
                .contains("there is no colour `bogus`")
        );
        assert!(parse_colors("just words").is_err());
    }

    #[test]
    fn the_theme_degrades_to_indexed_colours_or_none() {
        let indexed = Theme::catppuccin_mocha().for_depth(ColorDepth::Indexed256);
        assert!(matches!(indexed.mauve, Color::Indexed(_)));
        assert!(!indexed.no_color);

        let plain = Theme::catppuccin_mocha().for_depth(ColorDepth::None);
        assert_eq!(plain.mauve, Color::Reset);
        assert!(plain.no_color);
        assert!(
            plain
                .badge(plain.green)
                .add_modifier
                .contains(Modifier::REVERSED)
        );
        assert!(
            plain
                .cursor_style(true)
                .add_modifier
                .contains(Modifier::REVERSED)
        );
    }

    #[test]
    fn colors_ini_is_read_from_the_config_folder() {
        let path = colors_path().expect("a config folder");
        assert_eq!(path.file_name().unwrap(), "colors.ini");
        assert_eq!(path.parent(), folders::config_dir().ok().as_deref());
        // In a unit test that folder is the test process's own, never the
        // person's (CORE-003).
        assert!(
            path.starts_with(folders::unit_test_home().unwrap()),
            "{path:?}"
        );
    }
}
