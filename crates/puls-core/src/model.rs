//! Serialisable data model shared by the TUI, agent and server.

use serde::{Deserialize, Serialize};

/// Static information about a host.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HostInfo {
    pub name: String,
    pub os: String,
    pub kernel: String,
    pub cpu_brand: String,
    pub cpu_count: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DiskInfo {
    pub name: String,
    pub mount: String,
    pub fs: String,
    pub total: u64,
    pub used: u64,
}

impl DiskInfo {
    pub fn used_pct(&self) -> f32 {
        pct(self.used, self.total)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct NetInfo {
    /// Receive throughput in bytes per second (all non-loopback interfaces).
    pub rx_bps: f64,
    /// Transmit throughput in bytes per second.
    pub tx_bps: f64,
    pub rx_total: u64,
    pub tx_total: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TempInfo {
    pub label: String,
    pub celsius: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProcInfo {
    pub pid: u32,
    pub name: String,
    /// CPU usage in percent of one core (can exceed 100 on multi-core).
    pub cpu: f32,
    /// Resident memory in bytes.
    pub mem: u64,
    pub status: String,
}

/// One full sample of a host.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Snapshot {
    /// Unix time in milliseconds.
    pub ts_ms: u64,
    /// Total CPU usage, 0..=100.
    pub cpu_total: f32,
    pub cpu_cores: Vec<f32>,
    pub mem_total: u64,
    pub mem_used: u64,
    pub swap_total: u64,
    pub swap_used: u64,
    pub load: [f64; 3],
    pub uptime_s: u64,
    pub disks: Vec<DiskInfo>,
    pub net: NetInfo,
    pub temps: Vec<TempInfo>,
    pub procs: Vec<ProcInfo>,
}

/// What an agent POSTs to `/api/ingest`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IngestPayload {
    pub host: HostInfo,
    pub snapshot: Snapshot,
}

/// Compact sample kept in history (and stored in SQLite).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Point {
    pub ts_ms: u64,
    pub cpu: f32,
    pub mem_pct: f32,
    pub swap_pct: f32,
    /// Highest usage among mounted disks.
    pub disk_pct: f32,
    /// Hottest sensor, if any.
    pub temp: Option<f32>,
    pub rx_bps: f64,
    pub tx_bps: f64,
}

/// Safe percentage: `0.0` when `total == 0`.
pub fn pct(used: u64, total: u64) -> f32 {
    if total == 0 {
        0.0
    } else {
        (used as f64 / total as f64 * 100.0) as f32
    }
}

impl Snapshot {
    pub fn mem_pct(&self) -> f32 {
        pct(self.mem_used, self.mem_total)
    }

    pub fn swap_pct(&self) -> f32 {
        pct(self.swap_used, self.swap_total)
    }

    pub fn max_temp(&self) -> Option<f32> {
        self.temps
            .iter()
            .map(|t| t.celsius)
            .fold(None, |acc, t| match acc {
                Some(a) if a >= t => Some(a),
                _ => Some(t),
            })
    }

    pub fn max_disk_pct(&self) -> f32 {
        self.disks
            .iter()
            .map(DiskInfo::used_pct)
            .fold(0.0, f32::max)
    }

    /// Reduces the snapshot to a compact history [`Point`].
    pub fn to_point(&self) -> Point {
        Point {
            ts_ms: self.ts_ms,
            cpu: self.cpu_total,
            mem_pct: self.mem_pct(),
            swap_pct: self.swap_pct(),
            disk_pct: self.max_disk_pct(),
            temp: self.max_temp(),
            rx_bps: self.net.rx_bps,
            tx_bps: self.net.tx_bps,
        }
    }
}

/// min / average / max of a series.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Stat {
    pub min: f64,
    pub avg: f64,
    pub max: f64,
}

/// Aggregated statistics over a window of points.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Stats {
    pub samples: usize,
    pub cpu: Stat,
    pub mem_pct: Stat,
    pub rx_bps: Stat,
    pub tx_bps: Stat,
}

fn stat(values: impl Iterator<Item = f64>) -> Stat {
    let (mut min, mut max, mut sum, mut n) = (f64::MAX, f64::MIN, 0.0, 0usize);
    for v in values {
        min = min.min(v);
        max = max.max(v);
        sum += v;
        n += 1;
    }
    if n == 0 {
        Stat {
            min: 0.0,
            avg: 0.0,
            max: 0.0,
        }
    } else {
        Stat {
            min,
            avg: sum / n as f64,
            max,
        }
    }
}

/// Computes min/avg/max over `points`. Empty input yields zeros.
pub fn summarize(points: &[Point]) -> Stats {
    Stats {
        samples: points.len(),
        cpu: stat(points.iter().map(|p| p.cpu as f64)),
        mem_pct: stat(points.iter().map(|p| p.mem_pct as f64)),
        rx_bps: stat(points.iter().map(|p| p.rx_bps)),
        tx_bps: stat(points.iter().map(|p| p.tx_bps)),
    }
}

/// Downsamples `points` to at most `max` buckets by averaging (timestamps: last in bucket).
pub fn downsample(points: &[Point], max: usize) -> Vec<Point> {
    if max == 0 || points.len() <= max {
        return points.to_vec();
    }
    let size = points.len().div_ceil(max);
    points
        .chunks(size)
        .map(|c| {
            let n = c.len() as f32;
            let nd = c.len() as f64;
            let temps: Vec<f32> = c.iter().filter_map(|p| p.temp).collect();
            Point {
                ts_ms: c.last().map(|p| p.ts_ms).unwrap_or(0),
                cpu: c.iter().map(|p| p.cpu).sum::<f32>() / n,
                mem_pct: c.iter().map(|p| p.mem_pct).sum::<f32>() / n,
                swap_pct: c.iter().map(|p| p.swap_pct).sum::<f32>() / n,
                disk_pct: c.iter().map(|p| p.disk_pct).fold(0.0, f32::max),
                temp: if temps.is_empty() {
                    None
                } else {
                    Some(temps.iter().sum::<f32>() / temps.len() as f32)
                },
                rx_bps: c.iter().map(|p| p.rx_bps).sum::<f64>() / nd,
                tx_bps: c.iter().map(|p| p.tx_bps).sum::<f64>() / nd,
            }
        })
        .collect()
}

/// Formats bytes with binary prefixes, e.g. `1.5 GiB`.
pub fn fmt_bytes(b: u64) -> String {
    const U: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut v = b as f64;
    let mut i = 0;
    while v >= 1024.0 && i < U.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{b} B")
    } else {
        format!("{v:.1} {}", U[i])
    }
}

/// Formats a rate in bytes/s, e.g. `2.3 MiB/s`.
pub fn fmt_rate(bps: f64) -> String {
    format!("{}/s", fmt_bytes(bps.max(0.0) as u64))
}

/// Formats seconds as `3d 04h 12m` / `4h 12m` / `12m 05s`.
pub fn fmt_uptime(s: u64) -> String {
    let (d, h, m, sec) = (s / 86400, s % 86400 / 3600, s % 3600 / 60, s % 60);
    if d > 0 {
        format!("{d}d {h:02}h {m:02}m")
    } else if h > 0 {
        format!("{h}h {m:02}m")
    } else {
        format!("{m}m {sec:02}s")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(cpu: f32, mem: f32) -> Point {
        Point {
            ts_ms: 0,
            cpu,
            mem_pct: mem,
            swap_pct: 0.0,
            disk_pct: 0.0,
            temp: None,
            rx_bps: 0.0,
            tx_bps: 0.0,
        }
    }

    fn snap() -> Snapshot {
        Snapshot {
            ts_ms: 1_700_000_000_000,
            cpu_total: 42.5,
            cpu_cores: vec![40.0, 45.0],
            mem_total: 1000,
            mem_used: 250,
            swap_total: 0,
            swap_used: 0,
            load: [0.1, 0.2, 0.3],
            uptime_s: 99,
            disks: vec![
                DiskInfo {
                    name: "a".into(),
                    mount: "/".into(),
                    fs: "ext4".into(),
                    total: 100,
                    used: 30,
                },
                DiskInfo {
                    name: "b".into(),
                    mount: "/d".into(),
                    fs: "ext4".into(),
                    total: 100,
                    used: 80,
                },
            ],
            net: NetInfo {
                rx_bps: 10.0,
                tx_bps: 5.0,
                rx_total: 1,
                tx_total: 2,
            },
            temps: vec![
                TempInfo {
                    label: "cpu".into(),
                    celsius: 55.0,
                },
                TempInfo {
                    label: "gpu".into(),
                    celsius: 61.5,
                },
            ],
            procs: vec![],
        }
    }

    #[test]
    fn pct_handles_zero_total() {
        assert_eq!(pct(5, 0), 0.0);
        assert_eq!(pct(1, 4), 25.0);
    }

    #[test]
    fn snapshot_reduces_to_point() {
        let pt = snap().to_point();
        assert_eq!(pt.cpu, 42.5);
        assert_eq!(pt.mem_pct, 25.0);
        assert_eq!(pt.swap_pct, 0.0);
        assert_eq!(pt.disk_pct, 80.0);
        assert_eq!(pt.temp, Some(61.5));
        assert_eq!(pt.rx_bps, 10.0);
    }

    #[test]
    fn summarize_min_avg_max() {
        let s = summarize(&[p(10.0, 50.0), p(30.0, 70.0), p(20.0, 60.0)]);
        assert_eq!(s.samples, 3);
        assert_eq!(s.cpu.min, 10.0);
        assert_eq!(s.cpu.max, 30.0);
        assert!((s.cpu.avg - 20.0).abs() < 1e-9);
        assert!((s.mem_pct.avg - 60.0).abs() < 1e-9);
    }

    #[test]
    fn summarize_empty_is_zero() {
        let s = summarize(&[]);
        assert_eq!(s.samples, 0);
        assert_eq!(s.cpu.max, 0.0);
    }

    #[test]
    fn downsample_averages_buckets() {
        let pts: Vec<Point> = (0..10).map(|i| p(i as f32, 0.0)).collect();
        let d = downsample(&pts, 5);
        assert_eq!(d.len(), 5);
        assert!((d[0].cpu - 0.5).abs() < 1e-6);
        assert!((d[4].cpu - 8.5).abs() < 1e-6);
        assert_eq!(downsample(&pts, 100).len(), 10);
    }

    #[test]
    fn snapshot_json_roundtrip() {
        let payload = IngestPayload {
            host: HostInfo {
                name: "h".into(),
                os: "Linux".into(),
                kernel: "6".into(),
                cpu_brand: "x".into(),
                cpu_count: 2,
            },
            snapshot: snap(),
        };
        let json = serde_json::to_string(&payload).unwrap();
        let back: IngestPayload = serde_json::from_str(&json).unwrap();
        assert_eq!(back, payload);
        assert!(json.contains("\"cpu_total\":42.5"));
    }

    #[test]
    fn formatting() {
        assert_eq!(fmt_bytes(512), "512 B");
        assert_eq!(fmt_bytes(1536), "1.5 KiB");
        assert_eq!(fmt_rate(2.0 * 1024.0 * 1024.0), "2.0 MiB/s");
        assert_eq!(fmt_uptime(90_000), "1d 01h 00m");
        assert_eq!(fmt_uptime(65), "1m 05s");
    }

    /// Deterministic xorshift32 PRNG for property tests (no external deps).
    struct XorShift(u32);
    impl XorShift {
        fn next(&mut self) -> u32 {
            let mut x = self.0;
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            self.0 = x;
            x
        }
        fn below(&mut self, hi: u32) -> u32 {
            self.next() % hi
        }
    }

    fn random_points(rng: &mut XorShift, len: usize) -> Vec<Point> {
        (0..len)
            .map(|i| Point {
                ts_ms: (i as u64) * 1000 + 1,
                cpu: (rng.below(101) as f32) - 50.0,
                mem_pct: rng.below(101) as f32,
                swap_pct: rng.below(101) as f32,
                disk_pct: rng.below(101) as f32,
                temp: None,
                rx_bps: rng.below(1000) as f64,
                tx_bps: rng.below(1000) as f64,
            })
            .collect()
    }

    #[test]
    fn downsample_properties() {
        let mut rng = XorShift(0xDEADBEEF);

        for _ in 0..200 {
            let len = rng.below(2001) as usize; // 0..=2000
            let max = rng.below(401) as usize; // 0..=400
            let points = random_points(&mut rng, len);
            let result = downsample(&points, max);

            // Length property
            if max > 0 && len > max {
                assert!(
                    result.len() <= max,
                    "len={len} max={max} result.len={}",
                    result.len()
                );
            } else {
                assert_eq!(result.len(), len, "len={len} max={max}");
            }

            if points.is_empty() {
                continue;
            }

            // ts_ms strictly increasing (input was strictly increasing)
            for w in result.windows(2) {
                assert!(
                    w[0].ts_ms < w[1].ts_ms,
                    "ts not strictly increasing: {} >= {}",
                    w[0].ts_ms,
                    w[1].ts_ms
                );
            }

            // Last ts_ms preserved
            assert_eq!(
                result.last().unwrap().ts_ms,
                points.last().unwrap().ts_ms,
                "last ts_ms mismatch"
            );

            // cpu within [min, max] of input
            let cpu_min = points.iter().map(|p| p.cpu).fold(f32::INFINITY, f32::min);
            let cpu_max = points
                .iter()
                .map(|p| p.cpu)
                .fold(f32::NEG_INFINITY, f32::max);
            for p in &result {
                assert!(
                    (p.cpu - cpu_min).abs() <= (cpu_max - cpu_min) + 1e-4
                        && p.cpu >= cpu_min - 1e-4
                        && p.cpu <= cpu_max + 1e-4,
                    "cpu {} outside [{}, {}]",
                    p.cpu,
                    cpu_min,
                    cpu_max
                );
            }

            // disk_pct not greater than input max
            let disk_max = points.iter().map(|p| p.disk_pct).fold(0.0f32, f32::max);
            for p in &result {
                assert!(
                    p.disk_pct <= disk_max + 1e-6,
                    "disk_pct {} > input max {}",
                    p.disk_pct,
                    disk_max
                );
            }
        }
    }

    #[test]
    fn summarize_properties() {
        let mut rng = XorShift(0xCAFEBABE);

        for _ in 0..200 {
            let len = rng.below(2001) as usize;
            let points = random_points(&mut rng, len);
            let s = summarize(&points);

            for (name, st) in [
                ("cpu", &s.cpu),
                ("mem_pct", &s.mem_pct),
                ("rx_bps", &s.rx_bps),
                ("tx_bps", &s.tx_bps),
            ] {
                assert!(
                    st.min <= st.avg + 1e-9,
                    "{name}: min {} > avg {}",
                    st.min,
                    st.avg
                );
                assert!(
                    st.avg <= st.max + 1e-9,
                    "{name}: avg {} > max {}",
                    st.avg,
                    st.max
                );
            }
        }
    }
}
