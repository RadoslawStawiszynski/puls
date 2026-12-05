//! Metrics collection on top of `sysinfo`.

use crate::model::*;
use std::time::{Instant, SystemTime, UNIX_EPOCH};
use sysinfo::{
    Components, Disks, MemoryRefreshKind, Networks, Pid, ProcessRefreshKind, ProcessesToUpdate,
    Signal, System, MINIMUM_CPU_UPDATE_INTERVAL,
};

/// Pseudo filesystems that are noise on a disk gauge.
const SKIP_FS: &[&str] = &[
    "tmpfs",
    "devtmpfs",
    "squashfs",
    "overlay",
    "proc",
    "sysfs",
    "cgroup",
    "cgroup2",
    "efivarfs",
    "ramfs",
    "devpts",
    "fuse.portal",
    "fuse.gvfsd-fuse",
];

/// Only what we display; skipping per-thread tasks cuts refresh cost by an order
/// of magnitude on busy Linux machines (and avoids listing threads as processes).
fn proc_kind() -> ProcessRefreshKind {
    ProcessRefreshKind::nothing()
        .with_cpu()
        .with_memory()
        .without_tasks()
}

/// True if `mount` equals or lies below any of the `prefixes` (component-wise).
pub fn is_excluded(mount: &str, prefixes: &[String]) -> bool {
    let m = std::path::Path::new(mount);
    prefixes.iter().any(|p| !p.is_empty() && m.starts_with(p))
}

/// Stateful collector. Call [`Collector::sample`] periodically; CPU and network
/// rates are computed from the delta between consecutive calls.
pub struct Collector {
    sys: System,
    // Optional: some platforms/containers cannot enumerate these; we degrade gracefully.
    disks: Option<Disks>,
    nets: Option<Networks>,
    comps: Option<Components>,
    last: Instant,
    top_n: usize,
    exclude_mounts: Vec<String>,
}

impl Collector {
    /// Creates a collector keeping at most `top_n` processes per sample
    /// (sorted by CPU, then memory). Blocks ~200 ms so the first reading has a CPU baseline.
    pub fn new(top_n: usize) -> Result<Self, sysinfo::Error> {
        let mut sys = System::new()?;
        sys.refresh_cpu_usage();
        sys.refresh_memory_specifics(MemoryRefreshKind::everything());
        sys.refresh_processes_specifics(ProcessesToUpdate::All, true, proc_kind());
        let mut c = Self {
            sys,
            disks: Disks::new_with_refreshed_list().ok(),
            nets: Networks::new_with_refreshed_list().ok(),
            comps: Components::new_with_refreshed_list().ok(),
            last: Instant::now(),
            top_n,
            exclude_mounts: Vec::new(),
        };
        std::thread::sleep(MINIMUM_CPU_UPDATE_INTERVAL);
        c.last = Instant::now() - MINIMUM_CPU_UPDATE_INTERVAL;
        Ok(c)
    }

    /// Hides disks whose mount point starts with one of these prefixes
    /// (e.g. `/home`, `/mnt/backup`). Matches whole path components.
    pub fn set_exclude_mounts(&mut self, prefixes: Vec<String>) {
        self.exclude_mounts = prefixes;
    }

    /// Static host info.
    pub fn host_info(&self, name_override: Option<&str>) -> HostInfo {
        let cpus = self.sys.cpus();
        HostInfo {
            name: name_override
                .map(str::to_owned)
                .or_else(|| System::host_name().ok())
                .unwrap_or_else(|| "unknown".into()),
            os: System::long_os_version()
                .or_else(|_| System::name())
                .unwrap_or_else(|_| "unknown".into()),
            kernel: System::kernel_version().unwrap_or_default(),
            cpu_brand: cpus
                .first()
                .map(|c| c.brand().trim().to_owned())
                .unwrap_or_default(),
            cpu_count: cpus.len(),
        }
    }

    /// Takes a fresh sample.
    pub fn sample(&mut self) -> Snapshot {
        let now = Instant::now();
        let dt = now.duration_since(self.last).as_secs_f64().max(0.001);
        self.last = now;

        self.sys.refresh_cpu_usage();
        self.sys
            .refresh_memory_specifics(MemoryRefreshKind::everything());
        self.sys
            .refresh_processes_specifics(ProcessesToUpdate::All, true, proc_kind());
        if let Some(d) = self.disks.as_mut() {
            d.refresh(true);
        }
        if let Some(n) = self.nets.as_mut() {
            n.refresh(true);
        }
        if let Some(c) = self.comps.as_mut() {
            c.refresh(true);
        }

        let (mut rx, mut tx, mut rx_t, mut tx_t) = (0u64, 0u64, 0u64, 0u64);
        for (name, data) in self.nets.iter().flat_map(|n| n.iter()) {
            let name = name.to_string_lossy();
            if name == "lo" || name.starts_with("lo0") {
                continue;
            }
            rx += data.received();
            tx += data.transmitted();
            rx_t += data.total_received();
            tx_t += data.total_transmitted();
        }

        let mut disks: Vec<DiskInfo> = Vec::new();
        for d in self.disks.iter().flat_map(|d| d.iter()) {
            let fs = d.file_system().to_string_lossy().to_string();
            let total = d.total_space();
            if total == 0 || SKIP_FS.contains(&fs.as_str()) {
                continue;
            }
            let mount = d.mount_point().to_string_lossy().to_string();
            if is_excluded(&mount, &self.exclude_mounts) {
                continue;
            }
            let name = d.name().to_string_lossy().to_string();
            // Bind mounts show the same device many times; keep the first.
            if disks.iter().any(|x| x.name == name && x.total == total) {
                continue;
            }
            disks.push(DiskInfo {
                name,
                mount,
                fs,
                total,
                used: total.saturating_sub(d.available_space()),
            });
        }

        let temps = self
            .comps
            .iter()
            .flat_map(|c| c.iter())
            .filter_map(|c| {
                c.temperature()
                    .filter(|t| t.is_finite() && *t > 0.0)
                    .map(|t| TempInfo {
                        label: c.label().to_owned(),
                        celsius: t,
                    })
            })
            .collect();

        let mut procs: Vec<ProcInfo> = self
            .sys
            .processes()
            .iter()
            .map(|(pid, p)| ProcInfo {
                pid: pid.as_u32(),
                name: p.name().to_string_lossy().to_string(),
                cpu: p.cpu_usage(),
                mem: p.memory(),
                status: p.status().to_string(),
            })
            .collect();
        procs.sort_by(|a, b| {
            b.cpu
                .partial_cmp(&a.cpu)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(b.mem.cmp(&a.mem))
        });
        procs.truncate(self.top_n);

        let la = System::load_average().unwrap_or(sysinfo::LoadAvg {
            one: 0.0,
            five: 0.0,
            fifteen: 0.0,
        });
        Snapshot {
            ts_ms: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_millis() as u64)
                .unwrap_or(0),
            cpu_total: self.sys.global_cpu_usage().clamp(0.0, 100.0),
            cpu_cores: self.sys.cpus().iter().map(|c| c.usage()).collect(),
            mem_total: self.sys.total_memory(),
            mem_used: self.sys.used_memory(),
            swap_total: self.sys.total_swap(),
            swap_used: self.sys.used_swap(),
            load: [la.one, la.five, la.fifteen],
            uptime_s: System::uptime().unwrap_or(0),
            disks,
            net: NetInfo {
                rx_bps: rx as f64 / dt,
                tx_bps: tx as f64 / dt,
                rx_total: rx_t,
                tx_total: tx_t,
            },
            temps,
            procs,
        }
    }

    /// Sends SIGTERM (or SIGKILL when `force`) to a process.
    /// Returns `false` if the process is gone or the signal could not be sent.
    pub fn kill(&self, pid: u32, force: bool) -> bool {
        let Some(p) = self.sys.process(Pid::from_u32(pid)) else {
            return false;
        };
        let sig = if force { Signal::Kill } else { Signal::Term };
        p.kill_with(sig).unwrap_or_else(|| p.kill())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sample_is_sane() {
        let mut c = Collector::new(5).unwrap();
        let s = c.sample();
        assert!(s.mem_total > 0);
        assert!(s.mem_used <= s.mem_total);
        assert!(!s.cpu_cores.is_empty());
        assert!((0.0..=100.0).contains(&s.cpu_total));
        assert!(s.procs.len() <= 5);
        assert!(s.ts_ms > 1_600_000_000_000);
        let info = c.host_info(None);
        assert!(info.cpu_count > 0);
        assert_eq!(c.host_info(Some("x")).name, "x");
    }

    #[test]
    fn mount_exclusion_matches_components() {
        let ex = vec!["/home".to_string(), "/mnt/backup".to_string()];
        assert!(is_excluded("/home", &ex));
        assert!(is_excluded("/home/user/Drive", &ex));
        assert!(is_excluded("/mnt/backup/x", &ex));
        assert!(!is_excluded("/homework", &ex));
        assert!(!is_excluded("/", &ex));
        assert!(!is_excluded("/anything", &[]));
    }

    #[test]
    fn kill_unknown_pid_is_false() {
        let c = Collector::new(1).unwrap();
        assert!(!c.kill(u32::MAX - 1, false));
    }

    #[test]
    fn can_terminate_own_child_process() {
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        let pid = child.id();
        let mut c = Collector::new(1).unwrap();
        c.sample();
        assert!(c.kill(pid, false));
        let status = child.wait().unwrap();
        assert!(!status.success());
    }
}
