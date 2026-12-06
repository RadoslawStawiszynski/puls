//! Rendering. Everything here is a pure function of [`App`] (testable with `TestBackend`).

use crate::app::{App, Dialog, SortKey, View};
use puls_core::model::{fmt_bytes, fmt_rate, fmt_uptime, pct};
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Block, Borders, Cell, Clear, Gauge, Paragraph, Row, Sparkline, Table, TableState, Wrap,
};
use ratatui::Frame;

pub fn draw(f: &mut Frame, app: &App) {
    let area = f.area();
    let rows = Layout::vertical([
        Constraint::Length(4),
        Constraint::Min(8),
        Constraint::Length(1),
    ])
    .split(area);
    draw_header(f, app, rows[0]);
    match app.view {
        View::Overview => draw_overview(f, app, rows[1]),
        View::Processes => draw_processes(f, app, rows[1], true),
    }
    draw_footer(f, app, rows[2]);
    match &app.dialog {
        Some(Dialog::Help) => draw_help(f, app, area),
        Some(Dialog::ConfirmKill { pid, name }) => draw_kill(f, app, area, *pid, name),
        None => {}
    }
}

fn block<'a>(app: &App, title: impl Into<Line<'a>>) -> Block<'a> {
    Block::default()
        .borders(Borders::ALL)
        .border_style(app.theme().dim_style())
        .title(title.into())
        .title_style(app.theme().title())
}

fn draw_header(f: &mut Frame, app: &App, area: Rect) {
    let t = app.theme();
    let mut spans = vec![
        Span::styled(" PULS ", t.selected().add_modifier(Modifier::BOLD)),
        Span::raw(format!(
            " {}  {}  {} ({} threads)",
            app.host.name, app.host.os, app.host.cpu_brand, app.host.cpu_count
        )),
    ];
    if let Some(s) = &app.snap {
        spans.push(Span::raw(format!(
            "  up {}  load {:.2} {:.2} {:.2}",
            fmt_uptime(s.uptime_s),
            s.load[0],
            s.load[1],
            s.load[2]
        )));
    }
    if app.paused {
        spans.push(Span::styled("  [PAUSED]", t.alert(false)));
    }
    let mut lines = vec![Line::from(spans)];
    if app.alerts.is_empty() {
        lines.push(Line::from(Span::styled(" no active alerts", t.dim_style())));
    } else {
        let mut sp = vec![Span::raw(" ")];
        for a in &app.alerts {
            let crit = a.severity == puls_core::alerts::Severity::Critical;
            sp.push(Span::styled(format!(" ! {} ", a.message), t.alert(crit)));
            sp.push(Span::raw(" "));
        }
        lines.push(Line::from(sp));
    }
    f.render_widget(Paragraph::new(lines).block(block(app, "")), area);
}

fn gauge<'a>(app: &App, label: String, pct: f32, base: ratatui::style::Color) -> Gauge<'a> {
    let t = app.theme();
    Gauge::default()
        .gauge_style(t.level(pct, base))
        .ratio((pct as f64 / 100.0).clamp(0.0, 1.0))
        .label(label)
}

fn draw_overview(f: &mut Frame, app: &App, area: Rect) {
    let rows =
        Layout::vertical([Constraint::Percentage(52), Constraint::Percentage(48)]).split(area);
    let cols =
        Layout::horizontal([Constraint::Percentage(50), Constraint::Percentage(50)]).split(rows[0]);
    draw_cpu(f, app, cols[0]);
    draw_right(f, app, cols[1]);
    draw_processes(f, app, rows[1], false);
}

fn draw_cpu(f: &mut Frame, app: &App, area: Rect) {
    let t = app.theme();
    let total = app.snap.as_ref().map_or(0.0, |s| s.cpu_total);
    let b = block(app, format!(" CPU {total:.1}% "));
    let inner = b.inner(area);
    f.render_widget(b, area);
    let parts = Layout::vertical([Constraint::Length(4), Constraint::Min(1)]).split(inner);
    let data: Vec<u64> = app.history.iter().map(|p| p.cpu.round() as u64).collect();
    f.render_widget(
        Sparkline::default()
            .data(&data)
            .max(100)
            .style(Style::default().fg(t.cpu)),
        parts[0],
    );
    let Some(s) = &app.snap else { return };
    // Per-core gauges, as many columns as fit (>= 22 chars each).
    let n = s.cpu_cores.len();
    let ncols = ((parts[1].width / 22).max(1) as usize).min(n.max(1));
    let nrows = n.div_ceil(ncols);
    let col_rects =
        Layout::horizontal(vec![Constraint::Ratio(1, ncols as u32); ncols]).split(parts[1]);
    for (c, rect) in col_rects.iter().enumerate() {
        for r in 0..nrows.min(rect.height as usize) {
            let i = c * nrows + r;
            if i >= n {
                break;
            }
            let v = s.cpu_cores[i];
            let cell = Rect {
                x: rect.x,
                y: rect.y + r as u16,
                width: rect.width.saturating_sub(1),
                height: 1,
            };
            f.render_widget(gauge(app, format!("{i:>2} {v:>5.1}%"), v, t.cpu), cell);
        }
    }
}

fn draw_right(f: &mut Frame, app: &App, area: Rect) {
    let t = app.theme();
    let b = block(app, " Memory, network, disks ");
    let inner = b.inner(area);
    f.render_widget(b, area);
    let Some(s) = &app.snap else { return };
    let ndisks = s.disks.len().min(4) as u16;
    let parts = Layout::vertical([
        Constraint::Length(1), // mem
        Constraint::Length(1), // swap
        Constraint::Length(1), // spacer
        Constraint::Length(3), // net rx spark
        Constraint::Length(3), // net tx spark
        Constraint::Length(ndisks.max(1)),
        Constraint::Min(0), // temps
    ])
    .split(inner);
    let mp = s.mem_pct();
    f.render_widget(
        gauge(
            app,
            format!(
                "RAM  {} / {}  {:.0}%",
                fmt_bytes(s.mem_used),
                fmt_bytes(s.mem_total),
                mp
            ),
            mp,
            t.mem,
        ),
        parts[0],
    );
    let sp = s.swap_pct();
    let swap_label = if s.swap_total == 0 {
        "Swap none".to_string()
    } else {
        format!(
            "Swap {} / {}  {:.0}%",
            fmt_bytes(s.swap_used),
            fmt_bytes(s.swap_total),
            sp
        )
    };
    f.render_widget(gauge(app, swap_label, sp, t.mem), parts[1]);
    let rx: Vec<u64> = app.history.iter().map(|p| p.rx_bps as u64).collect();
    let tx: Vec<u64> = app.history.iter().map(|p| p.tx_bps as u64).collect();
    let net = |label: String, data: &[u64], color| {
        let b = Block::default()
            .borders(Borders::TOP)
            .border_style(t.dim_style())
            .title(label)
            .title_style(Style::default().fg(color));
        (
            b,
            Sparkline::default()
                .data(data)
                .style(Style::default().fg(color)),
        )
    };
    let (b1, s1) = net(format!("down {}", fmt_rate(s.net.rx_bps)), &rx, t.rx);
    let (b2, s2) = net(format!("up {}", fmt_rate(s.net.tx_bps)), &tx, t.tx);
    f.render_widget(s1.block(b1), parts[3]);
    f.render_widget(s2.block(b2), parts[4]);
    for (i, d) in s.disks.iter().take(4).enumerate() {
        let p = d.used_pct();
        let r = Rect {
            x: parts[5].x,
            y: parts[5].y + i as u16,
            width: parts[5].width,
            height: 1,
        };
        if r.y >= parts[5].y + parts[5].height {
            break;
        }
        let label = format!(
            "{:<12} {} / {}  {:.0}%",
            truncate(&d.mount, 12),
            fmt_bytes(d.used),
            fmt_bytes(d.total),
            p
        );
        f.render_widget(gauge(app, label, p, t.good), r);
    }
    if parts[6].height > 0 {
        let temps = if s.temps.is_empty() {
            "temperature: no sensors".to_string()
        } else {
            let mut v: Vec<_> = s.temps.iter().collect();
            v.sort_by(|a, b| {
                b.celsius
                    .partial_cmp(&a.celsius)
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
            "temp: ".to_string()
                + &v.iter()
                    .take(3)
                    .map(|x| format!("{} {:.0}°C", truncate(&x.label, 14), x.celsius))
                    .collect::<Vec<_>>()
                    .join("  ")
        };
        f.render_widget(Paragraph::new(temps).style(t.dim_style()), parts[6]);
    }
}

fn truncate(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        s.chars().take(n.saturating_sub(1)).collect::<String>() + "…"
    }
}

fn draw_processes(f: &mut Frame, app: &App, area: Rect, full: bool) {
    let t = app.theme();
    let procs = app.visible_procs();
    let arrow = if app.reverse { "▲" } else { "▼" };
    let mut title = format!(
        " Processes ({}) sort {} {} ",
        procs.len(),
        app.sort.label(),
        arrow
    );
    if app.filter_mode || !app.filter.is_empty() {
        title += &format!(
            "filter: {}{} ",
            app.filter,
            if app.filter_mode { "_" } else { "" }
        );
    }
    let hdr = |label: &str, k: SortKey| {
        let st = if app.sort == k {
            t.title().add_modifier(Modifier::UNDERLINED)
        } else {
            t.title()
        };
        Cell::from(label.to_string()).style(st)
    };
    let header = Row::new(vec![
        hdr("PID", SortKey::Pid),
        hdr("NAME", SortKey::Name),
        hdr("CPU%", SortKey::Cpu),
        hdr("MEM", SortKey::Mem),
        Cell::from("MEM%").style(t.title()),
        Cell::from("STATE").style(t.title()),
    ]);
    let total = app.snap.as_ref().map_or(0, |s| s.mem_total);
    let rows: Vec<Row> = procs
        .iter()
        .map(|p| {
            Row::new(vec![
                Cell::from(p.pid.to_string()),
                Cell::from(truncate(&p.name, 40)),
                Cell::from(format!("{:>5.1}", p.cpu)).style(t.level(p.cpu, t.fg)),
                Cell::from(fmt_bytes(p.mem)),
                Cell::from(format!("{:>4.1}", pct(p.mem, total))),
                Cell::from(p.status.clone()),
            ])
        })
        .collect();
    let widths = [
        Constraint::Length(8),
        Constraint::Min(16),
        Constraint::Length(7),
        Constraint::Length(10),
        Constraint::Length(6),
        Constraint::Length(10),
    ];
    let table = Table::new(rows, widths)
        .header(header)
        .block(block(app, title))
        .row_highlight_style(t.selected());
    let mut st = TableState::default();
    st.select(app.selected_index());
    let _ = full;
    f.render_stateful_widget(table, area, &mut st);
}

fn draw_footer(f: &mut Frame, app: &App, area: Rect) {
    let t = app.theme();
    let line = if let Some(m) = app.status_text() {
        Line::from(Span::styled(format!(" {m}"), t.title()))
    } else if app.filter_mode {
        Line::from(" type to filter, Enter apply, Esc clear")
    } else {
        Line::from(Span::styled(
            " q quit  ? help  Tab view  / filter  c/m/p/n sort  r reverse  k kill  space pause  t theme",
            t.dim_style(),
        ))
    };
    f.render_widget(Paragraph::new(line), area);
}

fn centered(area: Rect, w: u16, h: u16) -> Rect {
    let w = w.min(area.width);
    let h = h.min(area.height);
    let v = Layout::new(Direction::Vertical, [Constraint::Length(h)])
        .flex(ratatui::layout::Flex::Center)
        .split(area);
    Layout::new(Direction::Horizontal, [Constraint::Length(w)])
        .flex(ratatui::layout::Flex::Center)
        .split(v[0])[0]
}

fn draw_help(f: &mut Frame, app: &App, area: Rect) {
    let r = centered(area, 62, 20);
    f.render_widget(Clear, r);
    let rows = [
        ("q / Esc / Ctrl-C", "quit (Esc first clears the filter)"),
        ("Tab, 1, 2", "switch Overview / Processes"),
        ("Up Down PgUp PgDn", "move selection (Home/End: first/last)"),
        (
            "c  m  p  n",
            "sort by CPU / memory / PID / name (press again: reverse)",
        ),
        ("r", "reverse sort order"),
        ("/", "filter by name or PID (Enter apply, Esc clear)"),
        (
            "k, Del, F9",
            "kill selected process (asks for confirmation)",
        ),
        ("space", "pause / resume sampling"),
        ("t", "cycle theme: dark, light, nord, mono"),
        ("?", "this help"),
    ];
    let mut lines: Vec<Line> = rows
        .iter()
        .map(|(k, d)| {
            Line::from(vec![
                Span::styled(format!(" {k:<19}"), app.theme().title()),
                Span::raw(*d),
            ])
        })
        .collect();
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        " Alert rules come from puls.toml ([[alerts]]).",
        app.theme().dim_style(),
    )));
    f.render_widget(
        Paragraph::new(lines)
            .block(block(app, " Keyboard help "))
            .wrap(Wrap { trim: false }),
        r,
    );
}

fn draw_kill(f: &mut Frame, app: &App, area: Rect, pid: u32, name: &str) {
    let r = centered(area, 56, 7);
    f.render_widget(Clear, r);
    let lines = vec![
        Line::from(""),
        Line::from(Span::styled(
            format!(" Signal process {pid} ({})?", truncate(name, 30)),
            app.theme().alert(true),
        )),
        Line::from(""),
        Line::from(" y / Enter   SIGTERM (ask it to exit)"),
        Line::from(" f           SIGKILL (force)"),
        Line::from(" n / Esc     cancel"),
    ];
    f.render_widget(
        Paragraph::new(lines)
            .alignment(Alignment::Left)
            .block(block(app, " Confirm ")),
        r,
    );
}

/// Renders one frame to plain text (used by tests and `--render-text`).
pub fn render_to_string(app: &App, width: u16, height: u16) -> String {
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;
    let mut term = Terminal::new(TestBackend::new(width, height)).expect("test backend");
    term.draw(|f| draw(f, app)).expect("draw");
    let buf = term.backend().buffer().clone();
    let mut out = String::new();
    for y in 0..height {
        let mut line = String::new();
        for x in 0..width {
            line.push_str(buf[(x, y)].symbol());
        }
        out.push_str(line.trim_end());
        out.push('\n');
    }
    out
}

/// Renders one frame as a self-contained, coloured HTML page (for screenshots).
pub fn render_to_html(app: &App, width: u16, height: u16) -> String {
    use ratatui::backend::TestBackend;
    use ratatui::style::{Color, Modifier};
    use ratatui::Terminal;
    let mut term = Terminal::new(TestBackend::new(width, height)).expect("test backend");
    term.draw(|f| draw(f, app)).expect("draw");
    let buf = term.backend().buffer().clone();
    let (def_fg, def_bg) = ("#d4d4d4", "#1e1e1e");
    let css = |c: Color, fallback: &'static str| -> String {
        match c {
            Color::Reset => fallback.into(),
            Color::Rgb(r, g, b) => format!("#{r:02x}{g:02x}{b:02x}"),
            Color::Black => "#1e1e1e".into(),
            Color::Red => "#cd3131".into(),
            Color::Green => "#0dbc79".into(),
            Color::Yellow => "#e5e510".into(),
            Color::Blue => "#2472c8".into(),
            Color::Magenta => "#bc3fbc".into(),
            Color::Cyan => "#11a8cd".into(),
            Color::Gray => "#a0a0a0".into(),
            Color::DarkGray => "#666666".into(),
            Color::LightRed => "#f14c4c".into(),
            Color::LightGreen => "#23d18b".into(),
            Color::LightYellow => "#f5f543".into(),
            Color::LightBlue => "#3b8eea".into(),
            Color::LightMagenta => "#d670d6".into(),
            Color::LightCyan => "#29b8db".into(),
            Color::White => "#e5e5e5".into(),
            Color::Indexed(_) => fallback.into(),
        }
    };
    let esc = |s: &str| {
        s.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    };
    let mut out = format!(
        "<!doctype html><meta charset=utf-8><title>puls</title><style>body{{margin:0;background:{def_bg}}}\
pre{{margin:0;padding:14px;display:inline-block;font:15px/1.2 'DejaVu Sans Mono',monospace;color:{def_fg};background:{def_bg}}}</style><pre>"
    );
    for y in 0..height {
        for x in 0..width {
            let cell = &buf[(x, y)];
            let (mut fg, mut bg) = (css(cell.fg, def_fg), css(cell.bg, def_bg));
            if cell.modifier.contains(Modifier::REVERSED) {
                std::mem::swap(&mut fg, &mut bg);
            }
            let mut style = format!("color:{fg};background:{bg};");
            if cell.modifier.contains(Modifier::BOLD) {
                style.push_str("font-weight:bold;");
            }
            if cell.modifier.contains(Modifier::UNDERLINED) {
                style.push_str("text-decoration:underline;");
            }
            out.push_str(&format!(
                "<span style=\"{style}\">{}</span>",
                esc(cell.symbol())
            ));
        }
        out.push('\n');
    }
    out.push_str("</pre>");
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{app, key};
    use crossterm::event::KeyCode;

    #[test]
    fn overview_renders_key_sections() {
        let a = app();
        let out = render_to_string(&a, 120, 36);
        for needle in [
            "PULS",
            "testhost",
            "CPU 37.0%",
            "RAM",
            "Swap",
            "Processes (4)",
            "firefox",
            "down",
            "no active alerts",
        ] {
            assert!(out.contains(needle), "missing {needle:?} in:\n{out}");
        }
    }

    #[test]
    fn html_render_is_escaped_and_complete() {
        let a = app();
        let html = render_to_html(&a, 120, 36);
        assert!(html.starts_with("<!doctype html>"));
        assert_eq!(html.matches("<span").count(), 120 * 36);
        assert!(html.contains(">t</span>"));
        assert!(!html.contains("<<"));
    }

    #[test]
    fn small_terminal_does_not_panic() {
        let a = app();
        for (w, h) in [(20, 5), (40, 10), (80, 24), (200, 60), (1, 1)] {
            let _ = render_to_string(&a, w, h);
        }
    }

    #[test]
    fn empty_state_does_not_panic() {
        let mut a = app();
        a.snap = None;
        let out = render_to_string(&a, 100, 30);
        assert!(out.contains("Processes (0)"));
    }

    #[test]
    fn dialogs_render() {
        let mut a = app();
        a.on_key(key(KeyCode::Char('?')));
        assert!(render_to_string(&a, 100, 30).contains("Keyboard help"));
        a.on_key(key(KeyCode::Esc));
        a.on_key(key(KeyCode::Char('k')));
        let out = render_to_string(&a, 100, 30);
        assert!(out.contains("Confirm") && out.contains("SIGTERM") && out.contains("firefox"));
    }

    #[test]
    fn filter_shown_in_title() {
        let mut a = app();
        a.on_key(key(KeyCode::Tab));
        a.on_key(key(KeyCode::Char('/')));
        a.on_key(key(KeyCode::Char('c')));
        a.on_key(key(KeyCode::Char('o')));
        let out = render_to_string(&a, 100, 30);
        assert!(out.contains("filter: co_"), "{out}");
        assert!(out.contains("Processes (1)"));
    }
}
