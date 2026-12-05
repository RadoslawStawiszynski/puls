//! TUI state and key handling. Pure logic, no terminal access (unit-testable).

use crate::theme::{Theme, THEMES};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use puls_core::alerts::{self, Alert, AlertRule};
use puls_core::model::{HostInfo, Point, ProcInfo, Snapshot};
use puls_core::RingBuffer;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    Overview,
    Processes,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortKey {
    Cpu,
    Mem,
    Pid,
    Name,
}

impl SortKey {
    pub fn label(self) -> &'static str {
        match self {
            SortKey::Cpu => "CPU",
            SortKey::Mem => "MEM",
            SortKey::Pid => "PID",
            SortKey::Name => "NAME",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Dialog {
    Help,
    ConfirmKill { pid: u32, name: String },
}

/// Side effects requested by a key press; executed by the main loop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    None,
    Quit,
    Kill { pid: u32, name: String, force: bool },
}

pub struct App {
    pub host: HostInfo,
    pub snap: Option<Snapshot>,
    pub history: RingBuffer<Point>,
    pub rules: Vec<AlertRule>,
    pub alerts: Vec<Alert>,
    pub view: View,
    pub sort: SortKey,
    pub reverse: bool,
    pub filter: String,
    pub filter_mode: bool,
    pub selected_pid: Option<u32>,
    pub dialog: Option<Dialog>,
    pub paused: bool,
    pub theme: usize,
    pub status: Option<(String, Instant)>,
    pub own_pid: u32,
}

impl App {
    pub fn new(host: HostInfo, rules: Vec<AlertRule>, history_len: usize, theme: usize) -> Self {
        Self {
            host,
            snap: None,
            history: RingBuffer::new(history_len),
            rules,
            alerts: Vec::new(),
            view: View::Overview,
            sort: SortKey::Cpu,
            reverse: false,
            filter: String::new(),
            filter_mode: false,
            selected_pid: None,
            dialog: None,
            paused: false,
            theme,
            status: None,
            own_pid: std::process::id(),
        }
    }

    pub fn theme(&self) -> &'static Theme {
        &THEMES[self.theme % THEMES.len()]
    }

    /// Feeds a fresh sample (ignored while paused).
    pub fn push(&mut self, snap: Snapshot) {
        if self.paused {
            return;
        }
        self.history.push(snap.to_point());
        let need = self
            .rules
            .iter()
            .map(|r| r.for_samples.max(1))
            .max()
            .unwrap_or(1);
        self.alerts = alerts::evaluate(&self.rules, &self.history.tail(need));
        self.snap = Some(snap);
    }

    pub fn set_status(&mut self, msg: impl Into<String>) {
        self.status = Some((msg.into(), Instant::now()));
    }

    pub fn status_text(&self) -> Option<&str> {
        self.status
            .as_ref()
            .filter(|(_, t)| t.elapsed() < Duration::from_secs(5))
            .map(|(m, _)| m.as_str())
    }

    /// Processes after filtering and sorting.
    pub fn visible_procs(&self) -> Vec<&ProcInfo> {
        let Some(s) = &self.snap else {
            return Vec::new();
        };
        let q = self.filter.to_lowercase();
        let mut v: Vec<&ProcInfo> = s
            .procs
            .iter()
            .filter(|p| {
                q.is_empty() || p.name.to_lowercase().contains(&q) || p.pid.to_string().contains(&q)
            })
            .collect();
        v.sort_by(|a, b| {
            let o = match self.sort {
                SortKey::Cpu => b
                    .cpu
                    .partial_cmp(&a.cpu)
                    .unwrap_or(std::cmp::Ordering::Equal),
                SortKey::Mem => b.mem.cmp(&a.mem),
                SortKey::Pid => a.pid.cmp(&b.pid),
                SortKey::Name => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
            };
            o.then(a.pid.cmp(&b.pid))
        });
        if self.reverse {
            v.reverse();
        }
        v
    }

    /// Index of the selected process in the visible list (selection follows the PID).
    pub fn selected_index(&self) -> Option<usize> {
        let v = self.visible_procs();
        if v.is_empty() {
            return None;
        }
        Some(
            self.selected_pid
                .and_then(|pid| v.iter().position(|p| p.pid == pid))
                .unwrap_or(0),
        )
    }

    fn move_selection(&mut self, delta: isize) {
        let (len, idx) = (self.visible_procs().len(), self.selected_index());
        if len == 0 {
            self.selected_pid = None;
            return;
        }
        let cur = idx.unwrap_or(0) as isize;
        let next = (cur + delta).clamp(0, len as isize - 1) as usize;
        self.selected_pid = self.visible_procs().get(next).map(|p| p.pid);
    }

    fn set_sort(&mut self, key: SortKey) {
        if self.sort == key {
            self.reverse = !self.reverse;
        } else {
            self.sort = key;
            self.reverse = false;
        }
    }

    pub fn on_key(&mut self, key: KeyEvent) -> Action {
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            return Action::Quit;
        }
        // Modal dialogs swallow input.
        if let Some(d) = self.dialog.clone() {
            return self.on_dialog_key(d, key);
        }
        if self.filter_mode {
            match key.code {
                KeyCode::Esc => {
                    self.filter.clear();
                    self.filter_mode = false;
                }
                KeyCode::Enter => self.filter_mode = false,
                KeyCode::Backspace => {
                    self.filter.pop();
                }
                KeyCode::Char(c)
                    if !key.modifiers.contains(KeyModifiers::CONTROL)
                        && self.filter.chars().count() < 64 =>
                {
                    self.filter.push(c);
                }
                _ => {}
            }
            return Action::None;
        }
        match key.code {
            KeyCode::Char('q') => return Action::Quit,
            KeyCode::Esc => {
                if self.filter.is_empty() {
                    return Action::Quit;
                }
                self.filter.clear();
            }
            KeyCode::Char('?') | KeyCode::F(1) => self.dialog = Some(Dialog::Help),
            KeyCode::Tab | KeyCode::BackTab => {
                self.view = match self.view {
                    View::Overview => View::Processes,
                    View::Processes => View::Overview,
                };
            }
            KeyCode::Char('1') => self.view = View::Overview,
            KeyCode::Char('2') => self.view = View::Processes,
            KeyCode::Char('/') => self.filter_mode = true,
            KeyCode::Char('c') => self.set_sort(SortKey::Cpu),
            KeyCode::Char('m') => self.set_sort(SortKey::Mem),
            KeyCode::Char('p') => self.set_sort(SortKey::Pid),
            KeyCode::Char('n') => self.set_sort(SortKey::Name),
            KeyCode::Char('r') => self.reverse = !self.reverse,
            KeyCode::Char(' ') => {
                self.paused = !self.paused;
                self.set_status(if self.paused { "paused" } else { "resumed" });
            }
            KeyCode::Char('t') => self.theme = (self.theme + 1) % THEMES.len(),
            KeyCode::Up | KeyCode::Char('K') => self.move_selection(-1),
            KeyCode::Down | KeyCode::Char('J') => self.move_selection(1),
            KeyCode::PageUp => self.move_selection(-10),
            KeyCode::PageDown => self.move_selection(10),
            KeyCode::Home | KeyCode::Char('g') => self.move_selection(isize::MIN / 2),
            KeyCode::End | KeyCode::Char('G') => self.move_selection(isize::MAX / 2),
            KeyCode::Char('k') | KeyCode::Delete | KeyCode::F(9) => self.ask_kill(),
            _ => {}
        }
        Action::None
    }

    fn ask_kill(&mut self) {
        let Some(idx) = self.selected_index() else {
            self.set_status("no process selected");
            return;
        };
        let p = self.visible_procs()[idx];
        let (pid, name) = (p.pid, p.name.clone());
        if pid == 1 || pid == self.own_pid {
            self.set_status(format!("refusing to signal PID {pid} ({name})"));
            return;
        }
        self.dialog = Some(Dialog::ConfirmKill { pid, name });
    }

    fn on_dialog_key(&mut self, d: Dialog, key: KeyEvent) -> Action {
        match d {
            Dialog::Help => {
                if matches!(
                    key.code,
                    KeyCode::Esc | KeyCode::Char('q' | '?') | KeyCode::Enter | KeyCode::F(1)
                ) {
                    self.dialog = None;
                }
                Action::None
            }
            Dialog::ConfirmKill { pid, name } => match key.code {
                KeyCode::Char('y' | 'Y') | KeyCode::Enter => {
                    self.dialog = None;
                    Action::Kill {
                        pid,
                        name,
                        force: false,
                    }
                }
                KeyCode::Char('f' | 'F') => {
                    self.dialog = None;
                    Action::Kill {
                        pid,
                        name,
                        force: true,
                    }
                }
                KeyCode::Char('n' | 'N' | 'q') | KeyCode::Esc => {
                    self.dialog = None;
                    self.set_status("kill cancelled");
                    Action::None
                }
                _ => Action::None,
            },
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crossterm::event::KeyEventKind;
    use puls_core::model::NetInfo;

    pub fn key(c: KeyCode) -> KeyEvent {
        let mut k = KeyEvent::new(c, KeyModifiers::NONE);
        k.kind = KeyEventKind::Press;
        k
    }

    pub fn proc(pid: u32, name: &str, cpu: f32, mem: u64) -> ProcInfo {
        ProcInfo {
            pid,
            name: name.into(),
            cpu,
            mem,
            status: "Run".into(),
        }
    }

    pub fn demo_snapshot() -> Snapshot {
        Snapshot {
            ts_ms: 1,
            cpu_total: 37.0,
            cpu_cores: vec![10.0, 55.0, 80.0, 3.0],
            mem_total: 16 << 30,
            mem_used: 6 << 30,
            swap_total: 2 << 30,
            swap_used: 1 << 28,
            load: [0.5, 0.4, 0.3],
            uptime_s: 5000,
            disks: vec![puls_core::model::DiskInfo {
                name: "nvme0n1p2".into(),
                mount: "/".into(),
                fs: "ext4".into(),
                total: 500 << 30,
                used: 200 << 30,
            }],
            net: NetInfo {
                rx_bps: 2.0e6,
                tx_bps: 5.0e5,
                rx_total: 1,
                tx_total: 1,
            },
            temps: vec![puls_core::model::TempInfo {
                label: "Package".into(),
                celsius: 54.0,
            }],
            procs: vec![
                proc(10, "firefox", 40.0, 900),
                proc(20, "Code", 25.0, 1500),
                proc(30, "bash", 0.1, 10),
                proc(1, "systemd", 0.0, 50),
            ],
        }
    }

    pub fn app() -> App {
        let host = HostInfo {
            name: "testhost".into(),
            os: "Linux".into(),
            kernel: "6.x".into(),
            cpu_brand: "Test CPU".into(),
            cpu_count: 4,
        };
        let mut a = App::new(host, alerts::default_rules(), 30, 0);
        a.push(demo_snapshot());
        a
    }

    #[test]
    fn sorts_by_cpu_then_toggles() {
        let mut a = app();
        let names = |a: &App| {
            a.visible_procs()
                .iter()
                .map(|p| p.name.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(names(&a)[0], "firefox");
        a.on_key(key(KeyCode::Char('m')));
        assert_eq!(names(&a)[0], "Code");
        a.on_key(key(KeyCode::Char('m')));
        assert!(a.reverse);
        assert_eq!(names(&a)[0], "bash");
        a.on_key(key(KeyCode::Char('p')));
        assert_eq!(a.sort, SortKey::Pid);
        assert!(!a.reverse);
        assert_eq!(names(&a)[0], "systemd");
        a.on_key(key(KeyCode::Char('n')));
        assert_eq!(names(&a)[0], "bash");
    }

    #[test]
    fn filter_by_name_and_pid() {
        let mut a = app();
        a.on_key(key(KeyCode::Char('/')));
        assert!(a.filter_mode);
        for c in "FIRE".chars() {
            a.on_key(key(KeyCode::Char(c)));
        }
        assert_eq!(a.visible_procs().len(), 1);
        a.on_key(key(KeyCode::Enter));
        assert!(!a.filter_mode);
        assert_eq!(a.filter, "FIRE");
        // Esc clears the filter first, then quits.
        assert_eq!(a.on_key(key(KeyCode::Esc)), Action::None);
        assert!(a.filter.is_empty());
        assert_eq!(a.on_key(key(KeyCode::Esc)), Action::Quit);
        a.filter = "20".into();
        assert_eq!(a.visible_procs()[0].name, "Code");
    }

    #[test]
    fn selection_moves_and_clamps_and_follows_pid() {
        let mut a = app();
        assert_eq!(a.selected_index(), Some(0));
        a.on_key(key(KeyCode::Down));
        assert_eq!(a.selected_pid, Some(20));
        a.on_key(key(KeyCode::End));
        assert_eq!(a.selected_pid, Some(1));
        a.on_key(key(KeyCode::Down));
        assert_eq!(a.selected_pid, Some(1));
        a.on_key(key(KeyCode::Home));
        assert_eq!(a.selected_pid, Some(10));
        // New sample with different order keeps the selected PID.
        a.on_key(key(KeyCode::Down));
        let mut s = demo_snapshot();
        s.procs[1].cpu = 99.0;
        a.push(s);
        assert_eq!(a.visible_procs()[a.selected_index().unwrap()].pid, 20);
    }

    #[test]
    fn kill_requires_confirmation() {
        let mut a = app();
        assert_eq!(a.on_key(key(KeyCode::Char('k'))), Action::None);
        assert_eq!(
            a.dialog,
            Some(Dialog::ConfirmKill {
                pid: 10,
                name: "firefox".into()
            })
        );
        // Unrelated keys do nothing while the dialog is open.
        assert_eq!(a.on_key(key(KeyCode::Char('q'))), Action::None);
        assert!(a.dialog.is_none(), "q cancels the dialog");
        a.on_key(key(KeyCode::Char('k')));
        assert_eq!(
            a.on_key(key(KeyCode::Char('y'))),
            Action::Kill {
                pid: 10,
                name: "firefox".into(),
                force: false
            }
        );
        a.on_key(key(KeyCode::Char('k')));
        assert_eq!(
            a.on_key(key(KeyCode::Char('f'))),
            Action::Kill {
                pid: 10,
                name: "firefox".into(),
                force: true
            }
        );
        a.on_key(key(KeyCode::Char('k')));
        assert_eq!(a.on_key(key(KeyCode::Esc)), Action::None);
        assert!(a.dialog.is_none());
    }

    #[test]
    fn refuses_to_kill_pid_1_and_self() {
        let mut a = app();
        a.on_key(key(KeyCode::End)); // pid 1 (systemd) in demo sort
        assert_eq!(a.selected_pid, Some(1));
        a.on_key(key(KeyCode::Char('k')));
        assert!(a.dialog.is_none());
        assert!(a.status_text().unwrap().contains("refusing"));
    }

    #[test]
    fn view_theme_pause_and_help() {
        let mut a = app();
        a.on_key(key(KeyCode::Tab));
        assert_eq!(a.view, View::Processes);
        a.on_key(key(KeyCode::Char('1')));
        assert_eq!(a.view, View::Overview);
        a.on_key(key(KeyCode::Char('t')));
        assert_eq!(a.theme().name, "light");
        a.on_key(key(KeyCode::Char(' ')));
        let before = a.history.len();
        a.push(demo_snapshot());
        assert_eq!(a.history.len(), before, "paused ignores samples");
        a.on_key(key(KeyCode::Char('?')));
        assert_eq!(a.dialog, Some(Dialog::Help));
        a.on_key(key(KeyCode::Esc));
        assert!(a.dialog.is_none());
        let mut ctrl_c = key(KeyCode::Char('c'));
        ctrl_c.modifiers = KeyModifiers::CONTROL;
        assert_eq!(a.on_key(ctrl_c), Action::Quit);
    }

    #[test]
    fn alerts_follow_history() {
        let mut a = app();
        assert!(a.alerts.is_empty());
        for _ in 0..6 {
            let mut s = demo_snapshot();
            s.cpu_total = 99.0;
            a.push(s);
        }
        assert!(a.alerts.iter().any(|x| x.rule == "High CPU"));
    }
}
