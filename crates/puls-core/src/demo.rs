//! Synthetic metrics for demos and screenshots (`--demo` in every binary).
//!
//! Nothing here touches the real machine: three fictional hosts produce smooth,
//! plausible curves that are a pure function of the timestamp, so history can be
//! backfilled and tests are deterministic. One host (`db-01`) has a nearly full
//! data disk, so exactly one alert (the built-in "Disk almost full") fires.

use crate::model::{DiskInfo, HostInfo, NetInfo, ProcInfo, Snapshot, TempInfo};

const GIB: u64 = 1 << 30;
const MIB: u64 = 1 << 20;

/// Static description of one fictional host.
struct Profile {
    name: &'static str,
    os: &'static str,
    cores: usize,
    mem_gib: u64,
    swap_gib: u64,
    /// CPU baseline, sine amplitude (percent) and period (seconds).
    cpu: (f32, f32, f32),
    mem_base: f32,
    mem_amp: f32,
    /// Network baseline (bytes/s) received and transmitted.
    net: (f64, f64),
    disks: &'static [(&'static str, &'static str, &'static str, u64, f32)],
    temps: bool,
    base_uptime_s: u64,
    seed: u64,
    /// (name, share of total CPU, resident MiB)
    procs: &'static [(&'static str, f32, u64)],
}

const PROFILES: [Profile; 3] = [
    Profile {
        name: "web-01",
        os: "Linux (Debian GNU/Linux 12)",
        cores: 8,
        mem_gib: 16,
        swap_gib: 4,
        cpu: (34.0, 16.0, 210.0),
        mem_base: 52.0,
        mem_amp: 6.0,
        net: (6.5e6, 2.4e6),
        disks: &[
            ("vda1", "/", "ext4", 80, 41.0),
            ("vdb1", "/var/www", "ext4", 200, 58.0),
        ],
        temps: true,
        base_uptime_s: 18 * 86_400 + 5 * 3600,
        seed: 11,
        procs: &[
            ("nginx", 0.30, 180),
            ("api-worker", 0.26, 620),
            ("node", 0.14, 410),
            ("redis-server", 0.06, 150),
            ("php-fpm", 0.08, 260),
            ("systemd", 0.01, 14),
            ("sshd", 0.01, 9),
            ("cron", 0.005, 4),
        ],
    },
    Profile {
        name: "db-01",
        os: "Linux (Debian GNU/Linux 12)",
        cores: 8,
        mem_gib: 64,
        swap_gib: 8,
        cpu: (42.0, 22.0, 150.0),
        mem_base: 71.0,
        mem_amp: 4.0,
        net: (3.1e6, 5.8e6),
        disks: &[
            ("nvme0n1p2", "/", "ext4", 120, 33.0),
            ("nvme1n1", "/var/lib/postgresql", "xfs", 1000, 96.4),
            ("nvme0n1p1", "/boot", "ext4", 1, 22.0),
        ],
        temps: true,
        base_uptime_s: 64 * 86_400 + 11 * 3600,
        seed: 29,
        procs: &[
            ("postgres", 0.52, 8200),
            ("postgres: checkpointer", 0.10, 900),
            ("pg_dump", 0.12, 340),
            ("postgres: autovacuum", 0.08, 520),
            ("prometheus-node-exporter", 0.03, 38),
            ("systemd", 0.01, 14),
            ("sshd", 0.01, 9),
        ],
    },
    Profile {
        name: "worker-01",
        os: "Linux (Ubuntu 24.04)",
        cores: 4,
        mem_gib: 8,
        swap_gib: 2,
        cpu: (55.0, 24.0, 95.0),
        mem_base: 58.0,
        mem_amp: 9.0,
        net: (1.2e6, 0.7e6),
        disks: &[("sda1", "/", "ext4", 60, 47.0)],
        temps: false,
        base_uptime_s: 6 * 86_400 + 2 * 3600,
        seed: 53,
        procs: &[
            ("api-worker", 0.44, 540),
            ("celery", 0.22, 310),
            ("ffmpeg", 0.18, 220),
            ("containerd", 0.03, 95),
            ("systemd", 0.01, 14),
            ("sshd", 0.01, 9),
        ],
    },
];

/// Names of the fictional hosts, in display order.
pub fn host_names() -> Vec<&'static str> {
    PROFILES.iter().map(|p| p.name).collect()
}

/// One fictional host. `start_ms` is when the demo "booted" (fixes uptime).
#[derive(Clone, Copy)]
pub struct DemoHost {
    p: &'static Profile,
    start_ms: u64,
}

/// The whole fictional fleet.
pub fn fleet(start_ms: u64) -> Vec<DemoHost> {
    PROFILES.iter().map(|p| DemoHost { p, start_ms }).collect()
}

/// A single fleet member by name, or `None`.
pub fn host(name: &str, start_ms: u64) -> Option<DemoHost> {
    PROFILES
        .iter()
        .find(|p| p.name == name)
        .map(|p| DemoHost { p, start_ms })
}

/// Deterministic noise in `[-1, 1]` for an integer time bucket.
fn noise(seed: u64, bucket: u64) -> f32 {
    let mut z = seed
        .wrapping_mul(0x9E37_79B9_7F4A_7C15)
        .wrapping_add(bucket.wrapping_mul(0xBF58_476D_1CE4_E5B9));
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^= z >> 31;
    (z >> 40) as f32 / (1u64 << 23) as f32 - 1.0
}

/// Smooth value noise: interpolates between hashed lattice points `period_s` apart.
fn smooth(seed: u64, t_s: f32, period_s: f32) -> f32 {
    let x = t_s / period_s;
    let i = x.floor();
    let f = x - i;
    let f = f * f * (3.0 - 2.0 * f);
    let a = noise(seed, i as i64 as u64);
    let b = noise(seed, (i as i64 + 1) as u64);
    a + (b - a) * f
}

impl DemoHost {
    pub fn name(&self) -> &'static str {
        self.p.name
    }

    pub fn info(&self) -> HostInfo {
        HostInfo {
            name: self.p.name.into(),
            os: self.p.os.into(),
            kernel: "6.1.0-demo".into(),
            cpu_brand: "Generic x86_64 CPU".into(),
            cpu_count: self.p.cores,
        }
    }

    /// Synthetic sample at `ts_ms` (any time, past or future).
    pub fn snapshot(&self, ts_ms: u64) -> Snapshot {
        let p = self.p;
        // Wrapped weekly: f32 has no sub-minute precision at epoch-sized values.
        let t = (ts_ms % 604_800_000) as f32 / 1000.0;
        let sec = ts_ms / 1000;
        let (base, amp, period) = p.cpu;

        let wave = (t / period * std::f32::consts::TAU).sin();
        let slow = smooth(p.seed, t, 40.0);
        let cpu_target = (base + amp * (0.7 * wave + 0.3 * slow)).clamp(3.0, 86.0);
        let cpu_cores: Vec<f32> = (0..p.cores)
            .map(|c| {
                let j = noise(p.seed + 100 + c as u64, sec) * 9.0
                    + smooth(p.seed + 200 + c as u64, t, 12.0) * 7.0;
                (cpu_target + j).clamp(1.0, 98.0)
            })
            .collect();
        let cpu_total = cpu_cores.iter().sum::<f32>() / p.cores as f32;

        let mem_total = p.mem_gib * GIB;
        let mem_pct =
            (p.mem_base + p.mem_amp * (t / 900.0).sin() + 1.5 * smooth(p.seed + 7, t, 30.0))
                .clamp(5.0, 88.0);
        let mem_used = (mem_total as f64 * mem_pct as f64 / 100.0) as u64;
        let swap_total = p.swap_gib * GIB;
        let swap_used = (swap_total as f64 * (0.04 + 0.02 * (t / 600.0).sin().abs() as f64)) as u64;

        let load = [
            (cpu_total as f64 / 100.0 * p.cores as f64).max(0.05),
            (p.cpu.0 as f64 / 100.0 * p.cores as f64).max(0.05),
            (p.cpu.0 as f64 / 100.0 * p.cores as f64 * 0.9).max(0.05),
        ];

        let elapsed = (ts_ms as i64 - self.start_ms as i64) / 1000;
        let uptime_s = (p.base_uptime_s as i64 + elapsed).max(0) as u64;

        let burst = 1.0 + 0.8 * smooth(p.seed + 3, t, 20.0) as f64;
        let rx_bps = (p.net.0 * burst * (0.8 + 0.2 * wave.abs() as f64)).max(1000.0);
        let tx_bps = (p.net.1 * burst * (0.8 + 0.2 * (wave * 0.5).abs() as f64)).max(500.0);

        let disks = p
            .disks
            .iter()
            .map(|(name, mount, fs, gib, pct)| {
                let total = gib * GIB;
                // Very slow growth keeps the numbers alive without crossing thresholds.
                let drift = (sec % 3600) as f64 / 3600.0 * 0.1;
                DiskInfo {
                    name: (*name).into(),
                    mount: (*mount).into(),
                    fs: (*fs).into(),
                    total,
                    used: (total as f64 * (*pct as f64 + drift) / 100.0) as u64,
                }
            })
            .collect();

        let temps = if p.temps {
            let base = 46.0 + cpu_total * 0.28;
            vec![
                TempInfo {
                    label: "cpu-package".into(),
                    celsius: base + 1.5 * smooth(p.seed + 9, t, 15.0),
                },
                TempInfo {
                    label: "nvme-composite".into(),
                    celsius: 38.0 + cpu_total * 0.1,
                },
            ]
        } else {
            Vec::new()
        };

        let mut procs: Vec<ProcInfo> = p
            .procs
            .iter()
            .enumerate()
            .map(|(i, (name, share, mib))| {
                let j = 1.0 + 0.25 * smooth(p.seed + 40 + i as u64, t, 8.0);
                ProcInfo {
                    pid: 700 + (i as u32 * 311) % 9000 + p.seed as u32,
                    name: (*name).into(),
                    cpu: (cpu_total * p.cores as f32 * share * j).max(0.0),
                    mem: mib * MIB
                        + ((noise(p.seed + 60 + i as u64, sec / 5) + 1.0) * 4.0 * MIB as f32)
                            as u64,
                    status: if i == 0 { "Running" } else { "Sleeping" }.into(),
                }
            })
            .collect();
        procs.sort_by(|a, b| b.cpu.total_cmp(&a.cpu));

        Snapshot {
            ts_ms,
            cpu_total,
            cpu_cores,
            mem_total,
            mem_used,
            swap_total,
            swap_used,
            load,
            uptime_s,
            disks,
            net: NetInfo {
                rx_bps,
                tx_bps,
                rx_total: 40 * GIB + (rx_bps * elapsed.max(0) as f64) as u64,
                tx_total: 12 * GIB + (tx_bps * elapsed.max(0) as f64) as u64,
            },
            temps,
            procs,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::alerts::{self, default_rules};

    const T0: u64 = 1_800_000_000_000;

    #[test]
    fn deterministic_and_sane() {
        for h in fleet(T0) {
            let a = h.snapshot(T0 + 5_000);
            assert_eq!(a, h.snapshot(T0 + 5_000));
            assert_eq!(a.cpu_cores.len(), h.info().cpu_count);
            assert!((0.0..=100.0).contains(&a.cpu_total));
            assert!(a.mem_used <= a.mem_total);
            assert!(a.swap_used <= a.swap_total);
            assert!(!a.procs.is_empty());
            assert!(a.procs.windows(2).all(|w| w[0].cpu >= w[1].cpu));
        }
    }

    #[test]
    fn curves_change_over_time() {
        let h = host("web-01", T0).unwrap();
        let cpus: Vec<f32> = (0..30)
            .map(|i| h.snapshot(T0 + i * 20_000).cpu_total)
            .collect();
        let (lo, hi) = cpus
            .iter()
            .fold((f32::MAX, f32::MIN), |(l, h), &c| (l.min(c), h.max(c)));
        assert!(hi - lo > 10.0, "flat curve: {lo}..{hi}");
    }

    #[test]
    fn exactly_one_host_alerts_with_default_rules() {
        let rules = default_rules();
        let mut firing = Vec::new();
        for h in fleet(T0) {
            let points: Vec<_> = (0..900)
                .map(|i| h.snapshot(T0 + i * 2_000).to_point())
                .collect();
            for end in (10..points.len()).step_by(7) {
                let a = alerts::evaluate(&rules, &points[end.saturating_sub(10)..end]);
                if !a.is_empty() {
                    firing.push(h.name());
                    break;
                }
            }
        }
        assert_eq!(firing, vec!["db-01"]);
    }

    #[test]
    fn no_real_machine_details() {
        for h in fleet(T0) {
            let i = h.info();
            assert_eq!(i.cpu_brand, "Generic x86_64 CPU");
            assert!(i.kernel.ends_with("-demo"));
        }
    }
}
