//! Colour themes. `mono` uses no colours at all (works on any terminal).

use ratatui::style::{Color, Modifier, Style};

#[derive(Debug, Clone, Copy)]
pub struct Theme {
    pub name: &'static str,
    pub fg: Color,
    pub dim: Color,
    pub accent: Color,
    pub good: Color,
    pub warn: Color,
    pub bad: Color,
    pub cpu: Color,
    pub mem: Color,
    pub rx: Color,
    pub tx: Color,
    pub sel_fg: Color,
    pub sel_bg: Color,
    pub colored: bool,
}

pub const THEMES: [Theme; 4] = [
    Theme {
        name: "dark",
        fg: Color::Reset,
        dim: Color::DarkGray,
        accent: Color::Cyan,
        good: Color::Green,
        warn: Color::Yellow,
        bad: Color::Red,
        cpu: Color::Cyan,
        mem: Color::Magenta,
        rx: Color::Green,
        tx: Color::LightRed,
        sel_fg: Color::Black,
        sel_bg: Color::Cyan,
        colored: true,
    },
    Theme {
        name: "light",
        fg: Color::Reset,
        dim: Color::Gray,
        accent: Color::Blue,
        good: Color::Rgb(0, 120, 60),
        warn: Color::Rgb(170, 100, 0),
        bad: Color::Rgb(180, 30, 30),
        cpu: Color::Blue,
        mem: Color::Rgb(110, 40, 170),
        rx: Color::Rgb(0, 120, 60),
        tx: Color::Rgb(190, 80, 0),
        sel_fg: Color::White,
        sel_bg: Color::Blue,
        colored: true,
    },
    Theme {
        name: "nord",
        fg: Color::Rgb(216, 222, 233),
        dim: Color::Rgb(97, 110, 136),
        accent: Color::Rgb(136, 192, 208),
        good: Color::Rgb(163, 190, 140),
        warn: Color::Rgb(235, 203, 139),
        bad: Color::Rgb(191, 97, 106),
        cpu: Color::Rgb(129, 161, 193),
        mem: Color::Rgb(180, 142, 173),
        rx: Color::Rgb(163, 190, 140),
        tx: Color::Rgb(208, 135, 112),
        sel_fg: Color::Rgb(46, 52, 64),
        sel_bg: Color::Rgb(136, 192, 208),
        colored: true,
    },
    Theme {
        name: "mono",
        fg: Color::Reset,
        dim: Color::Reset,
        accent: Color::Reset,
        good: Color::Reset,
        warn: Color::Reset,
        bad: Color::Reset,
        cpu: Color::Reset,
        mem: Color::Reset,
        rx: Color::Reset,
        tx: Color::Reset,
        sel_fg: Color::Reset,
        sel_bg: Color::Reset,
        colored: false,
    },
];

impl Theme {
    /// Case-insensitive lookup by name.
    pub fn by_name(name: &str) -> Option<usize> {
        THEMES
            .iter()
            .position(|t| t.name.eq_ignore_ascii_case(name))
    }

    pub fn dim_style(&self) -> Style {
        if self.colored {
            Style::default().fg(self.dim)
        } else {
            Style::default().add_modifier(Modifier::DIM)
        }
    }

    pub fn title(&self) -> Style {
        Style::default()
            .fg(self.accent)
            .add_modifier(Modifier::BOLD)
    }

    pub fn selected(&self) -> Style {
        if self.colored {
            Style::default().fg(self.sel_fg).bg(self.sel_bg)
        } else {
            Style::default().add_modifier(Modifier::REVERSED)
        }
    }

    /// Colour for a percentage gauge: base colour, warn >= 70, bad >= 90.
    /// In `mono` the level is conveyed by bold/underline instead.
    pub fn level(&self, pct: f32, base: Color) -> Style {
        if !self.colored {
            return if pct >= 90.0 {
                Style::default().add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
            } else if pct >= 70.0 {
                Style::default().add_modifier(Modifier::BOLD)
            } else {
                Style::default()
            };
        }
        let c = if pct >= 90.0 {
            self.bad
        } else if pct >= 70.0 {
            self.warn
        } else {
            base
        };
        Style::default().fg(c)
    }

    pub fn alert(&self, critical: bool) -> Style {
        let st = Style::default().add_modifier(Modifier::BOLD);
        if !self.colored {
            return st.add_modifier(Modifier::REVERSED);
        }
        st.fg(if critical { self.bad } else { self.warn })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lookup_is_case_insensitive() {
        assert_eq!(Theme::by_name("NORD"), Some(2));
        assert_eq!(Theme::by_name("nope"), None);
    }

    #[test]
    fn level_thresholds() {
        let t = THEMES[0];
        assert_eq!(t.level(10.0, t.cpu).fg, Some(t.cpu));
        assert_eq!(t.level(75.0, t.cpu).fg, Some(t.warn));
        assert_eq!(t.level(95.0, t.cpu).fg, Some(t.bad));
    }
}
