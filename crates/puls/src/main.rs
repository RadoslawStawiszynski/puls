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
    /// Render one frame as coloured HTML, e.g. 120x36, and exit (docs screenshots)
    #[arg(long, value_name = "WxH", hide = true)]
    render_html: Option<String>,
    /// Show synthetic data for a fictional host instead of this machine
    /// (screenshots, demos); process killing is disabled
    #[arg(long)]
    demo: bool,
}

/// Where samples come from: this machine, or the synthetic demo fleet.
enum Source {
    Real(Box<Collector>),
    Demo(puls_core::demo::DemoHost),
}

impl Source {
    fn host_info(&self) -> puls_core::HostInfo {
        match self {
            Source::Real(c) => c.host_info(None),
            Source::Demo(d) => d.info(),
        }
    }

    fn sample(&mut self) -> puls_core::Snapshot {
        match self {
            Source::Real(c) => c.sample(),
            Source::Demo(d) => d.snapshot(now_ms()),
        }
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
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

    let mut source = if cli.demo {
        // db-01 is the demo host with an active alert.
        let start = now_ms().saturating_sub(600_000);
        Source::Demo(puls_core::demo::host("db-01", start).context("demo host")?)
    } else {
        let mut collector = Collector::new(usize::MAX)?;
        collector.set_exclude_mounts(cfg.tui.exclude_mounts.clone());
        Source::Real(Box::new(collector))
    };
    if cli.json {
        println!("{}", serde_json::to_string_pretty(&source.sample())?);
        return Ok(());
    }
    let mut app = App::new(
        source.host_info(),
        cfg.alerts.clone(),
        cfg.tui.history,
        theme,
    );
    if let Source::Demo(d) = &source {
        // Backfill so sparklines and rates have data from the first frame.
        let now = now_ms();
        for i in (1..=60u64).rev() {
            app.push(d.snapshot(now.saturating_sub(i * 5_000)));
        }
    }
    app.push(source.sample());

    if cli.render_text.is_some() || cli.render_html.is_some() {
        if let Source::Real(_) = source {
            // A few extra samples so sparklines and rates have data.
            for _ in 0..8 {
                std::thread::sleep(Duration::from_millis(250));
                app.push(source.sample());
            }
        }
        if let Some(size) = &cli.render_text {
            let (w, h) = parse_size(size)?;
            print!("{}", ui::render_to_string(&app, w, h));
        } else if let Some(size) = &cli.render_html {
            let (w, h) = parse_size(size)?;
            print!("{}", ui::render_to_html(&app, w, h));
        }
        return Ok(());
    }
    if !std::io::stdout().is_terminal() {
        bail!("stdout is not a terminal; use --json for machine-readable output");
    }

    let mut terminal = ratatui::init();
    let result = run(&mut terminal, &mut app, &mut source, refresh);
    ratatui::restore();
    result
}

fn run(
    terminal: &mut ratatui::DefaultTerminal,
    app: &mut App,
    source: &mut Source,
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
                        let Source::Real(collector) = &*source else {
                            // Demo PIDs are fictional: never signal a real process.
                            app.set_status("demo mode: killing processes is disabled");
                            continue;
                        };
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
                app.push(source.sample());
            }
            next = Instant::now() + refresh;
        }
    }
}
