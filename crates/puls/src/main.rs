mod app;
mod theme;
mod ui;

use anyhow::{bail, Context, Result};
use app::{Action, App};
use clap::Parser;
use crossterm::event::{self, Event, KeyEventKind};
use puls_core::{Collector, Config};
use std::io::IsTerminal;
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// Puls: a terminal system monitor. Works over SSH (no mouse, no graphics).
///
/// Keys: ? help, Tab switch view, / filter, c/m/p/n sort, k kill (with confirmation),
/// space pause, t theme, q quit.
#[derive(Parser)]
#[command(name = "puls", version, about)]
struct Cli {
    /// Path to puls.toml (default: ./puls.toml, then ~/.config/puls/puls.toml)
    #[arg(short, long)]
    config: Option<PathBuf>,
    /// Refresh period in milliseconds (min 250), overrides [tui].refresh_ms
    #[arg(short, long)]
    refresh: Option<u64>,
    /// Theme: dark, light, nord or mono, overrides [tui].theme
    #[arg(short, long)]
    theme: Option<String>,
    /// Print one sample as JSON and exit (no terminal needed)
    #[arg(long)]
    json: bool,
    /// Render one frame as plain text, e.g. 120x36, and exit (docs, testing)
    #[arg(long, value_name = "WxH", hide = true)]
    render_text: Option<String>,
}

fn parse_size(s: &str) -> Result<(u16, u16)> {
    let (w, h) = s.split_once('x').context("expected WxH, e.g. 120x36")?;
    Ok((w.parse()?, h.parse()?))
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let cfg = Config::discover(cli.config.as_deref())?;
    let theme_name = cli.theme.unwrap_or(cfg.tui.theme.clone());
    let Some(theme) = theme::Theme::by_name(&theme_name) else {
        bail!("unknown theme '{theme_name}' (dark, light, nord, mono)");
    };
    let refresh = Duration::from_millis(cli.refresh.unwrap_or(cfg.tui.refresh_ms).max(250));

    let mut collector = Collector::new(usize::MAX)?;
    collector.set_exclude_mounts(cfg.tui.exclude_mounts.clone());
    if cli.json {
        println!("{}", serde_json::to_string_pretty(&collector.sample())?);
        return Ok(());
    }
    let mut app = App::new(
        collector.host_info(None),
        cfg.alerts.clone(),
        cfg.tui.history,
        theme,
    );
    app.push(collector.sample());

    if let Some(size) = cli.render_text {
        let (w, h) = parse_size(&size)?;
        // A few extra samples so sparklines and rates have data.
        for _ in 0..8 {
            std::thread::sleep(Duration::from_millis(250));
            app.push(collector.sample());
        }
        print!("{}", ui::render_to_string(&app, w, h));
        return Ok(());
    }
    if !std::io::stdout().is_terminal() {
        bail!("stdout is not a terminal; use --json for machine-readable output");
    }

    let mut terminal = ratatui::init();
    let result = run(&mut terminal, &mut app, &mut collector, refresh);
    ratatui::restore();
    result
}

fn run(
    terminal: &mut ratatui::DefaultTerminal,
    app: &mut App,
    collector: &mut Collector,
    refresh: Duration,
) -> Result<()> {
    let mut next = Instant::now() + refresh;
    loop {
        terminal.draw(|f| ui::draw(f, app))?;
        let wait = next.saturating_duration_since(Instant::now());
        if event::poll(wait)? {
            if let Event::Key(k) = event::read()? {
                if k.kind != KeyEventKind::Press {
                    continue;
                }
                match app.on_key(k) {
                    Action::Quit => return Ok(()),
                    Action::Kill { pid, name, force } => {
                        let sig = if force { "SIGKILL" } else { "SIGTERM" };
                        if collector.kill(pid, force) {
                            app.set_status(format!("sent {sig} to {pid} ({name})"));
                        } else {
                            app.set_status(format!(
                                "could not signal {pid} ({name}): gone or permission denied"
                            ));
                        }
                    }
                    Action::None => {}
                }
            }
        }
        if Instant::now() >= next {
            if !app.paused {
                app.push(collector.sample());
            }
            next = Instant::now() + refresh;
        }
    }
}
