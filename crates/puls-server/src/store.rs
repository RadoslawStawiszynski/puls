//! In-memory host store with optional SQLite persistence.

use puls_core::alerts::{self, Alert, AlertRule, Severity};
use puls_core::config::ServerConfig;
use puls_core::model::{HostInfo, Point, Snapshot};
use puls_core::RingBuffer;
use rusqlite::{params, Connection};
use serde::Serialize;
use std::collections::HashMap;
use std::sync::{Mutex, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

struct HostState {
    info: HostInfo,
    history: RingBuffer<Point>,
    latest: Option<Snapshot>,
    /// Server clock (ms) of the last accepted sample, or the last stored point after a restart.
    last_seen_ms: u64,
}

/// One row of `GET /api/hosts`.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct HostSummary {
    pub name: String,
    pub os: String,
    pub kernel: String,
    pub cpu_brand: String,
    pub cpu_count: usize,
    pub online: bool,
    pub last_seen_ms: u64,
    pub cpu: f32,
    pub mem_pct: f32,
    pub swap_pct: f32,
    pub disk_pct: f32,
    pub temp: Option<f32>,
    pub rx_bps: f64,
    pub tx_bps: f64,
    pub alert_count: usize,
    pub worst: Option<Severity>,
}

/// `GET /api/hosts/{name}`.
#[derive(Debug, Clone, Serialize)]
pub struct HostDetail {
    pub info: HostInfo,
    pub online: bool,
    pub last_seen_ms: u64,
    pub latest: Option<Snapshot>,
    pub alerts: Vec<Alert>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct HostAlert {
    pub host: String,
    #[serde(flatten)]
    pub alert: Alert,
}

#[derive(Debug, PartialEq, Eq)]
pub enum IngestError {
    TooManyHosts,
}

pub struct Store {
    hosts: RwLock<HashMap<String, HostState>>,
    rules: Vec<AlertRule>,
    cfg: ServerConfig,
    db: Option<Mutex<Db>>,
}

impl Store {
    pub fn new(cfg: ServerConfig, rules: Vec<AlertRule>) -> anyhow::Result<Self> {
        let mut hosts = HashMap::new();
        let db = match &cfg.sqlite_path {
            Some(path) => {
                let db = Db::open(path)?;
                for (info, points) in db.restore(cfg.history_len)? {
                    let mut history = RingBuffer::new(cfg.history_len);
                    let last_seen_ms = points.last().map(|p| p.ts_ms).unwrap_or(0);
                    for p in points {
                        history.push(p);
                    }
                    hosts.insert(
                        info.name.clone(),
                        HostState {
                            info,
                            history,
                            latest: None,
                            last_seen_ms,
                        },
                    );
                }
                Some(Mutex::new(db))
            }
            None => None,
        };
        Ok(Self {
            hosts: RwLock::new(hosts),
            rules,
            cfg,
            db,
        })
    }

    fn online(&self, last_seen_ms: u64, now: u64) -> bool {
        now.saturating_sub(last_seen_ms) <= self.cfg.offline_after_secs * 1000
    }

    /// Stores a sample for `host`. Returns the number of firing alerts afterwards.
    pub fn ingest(&self, host: HostInfo, snap: Snapshot) -> Result<(), IngestError> {
        let point = snap.to_point();
        let now = now_ms();
        let mut info_changed = false;
        {
            let mut hosts = self.hosts.write().unwrap_or_else(|e| e.into_inner());
            if !hosts.contains_key(&host.name) && hosts.len() >= self.cfg.max_hosts {
                return Err(IngestError::TooManyHosts);
            }
            let st = hosts.entry(host.name.clone()).or_insert_with(|| {
                info_changed = true;
                HostState {
                    info: host.clone(),
                    history: RingBuffer::new(self.cfg.history_len),
                    latest: None,
                    last_seen_ms: now,
                }
            });
            if st.info != host {
                st.info = host.clone();
                info_changed = true;
            }
            st.history.push(point);
            st.latest = Some(snap);
            st.last_seen_ms = now;
        }
        if let Some(db) = &self.db {
            let mut db = db.lock().unwrap_or_else(|e| e.into_inner());
            if let Err(e) = db.insert(&host, info_changed, &point, self.cfg.retention_hours) {
                tracing::warn!("sqlite write failed: {e}");
            }
        }
        Ok(())
    }

    fn alerts_for(&self, st: &HostState, now: u64) -> Vec<Alert> {
        if !self.online(st.last_seen_ms, now) {
            return Vec::new();
        }
        let need = self
            .rules
            .iter()
            .map(|r| r.for_samples.max(1))
            .max()
            .unwrap_or(1);
        alerts::evaluate(&self.rules, &st.history.tail(need))
    }

    pub fn summaries(&self) -> Vec<HostSummary> {
        let now = now_ms();
        let hosts = self.hosts.read().unwrap_or_else(|e| e.into_inner());
        let mut out: Vec<HostSummary> = hosts
            .values()
            .map(|st| {
                let p = st.history.last().copied();
                let al = self.alerts_for(st, now);
                HostSummary {
                    name: st.info.name.clone(),
                    os: st.info.os.clone(),
                    kernel: st.info.kernel.clone(),
                    cpu_brand: st.info.cpu_brand.clone(),
                    cpu_count: st.info.cpu_count,
                    online: self.online(st.last_seen_ms, now),
                    last_seen_ms: st.last_seen_ms,
                    cpu: p.map_or(0.0, |p| p.cpu),
                    mem_pct: p.map_or(0.0, |p| p.mem_pct),
                    swap_pct: p.map_or(0.0, |p| p.swap_pct),
                    disk_pct: p.map_or(0.0, |p| p.disk_pct),
                    temp: p.and_then(|p| p.temp),
                    rx_bps: p.map_or(0.0, |p| p.rx_bps),
                    tx_bps: p.map_or(0.0, |p| p.tx_bps),
                    alert_count: al.len(),
                    worst: al.iter().map(|a| a.severity).max_by_key(|s| match s {
                        Severity::Warning => 0,
                        Severity::Critical => 1,
                    }),
                }
            })
            .collect();
        out.sort_by(|a, b| a.name.cmp(&b.name));
        out
    }

    pub fn detail(&self, name: &str) -> Option<HostDetail> {
        let now = now_ms();
        let hosts = self.hosts.read().unwrap_or_else(|e| e.into_inner());
        let st = hosts.get(name)?;
        Some(HostDetail {
            info: st.info.clone(),
            online: self.online(st.last_seen_ms, now),
            last_seen_ms: st.last_seen_ms,
            latest: st.latest.clone(),
            alerts: self.alerts_for(st, now),
        })
    }

    /// Newest `limit` points (oldest first), or `None` for an unknown host.
    pub fn history(&self, name: &str, limit: usize) -> Option<Vec<Point>> {
        let hosts = self.hosts.read().unwrap_or_else(|e| e.into_inner());
        hosts.get(name).map(|st| st.history.tail(limit))
    }

    pub fn all_alerts(&self) -> Vec<HostAlert> {
        let now = now_ms();
        let hosts = self.hosts.read().unwrap_or_else(|e| e.into_inner());
        let mut out: Vec<HostAlert> = hosts
            .iter()
            .flat_map(|(name, st)| {
                self.alerts_for(st, now).into_iter().map(|alert| HostAlert {
                    host: name.clone(),
                    alert,
                })
            })
            .collect();
        out.sort_by(|a, b| a.host.cmp(&b.host).then(a.alert.rule.cmp(&b.alert.rule)));
        out
    }

    pub fn rules(&self) -> &[AlertRule] {
        &self.rules
    }

    pub fn history_capacity(&self) -> usize {
        self.cfg.history_len
    }
}

struct Db {
    conn: Connection,
    inserts: u64,
}

impl Db {
    fn open(path: &std::path::Path) -> anyhow::Result<Self> {
        let conn = Connection::open(path)?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             CREATE TABLE IF NOT EXISTS hosts (name TEXT PRIMARY KEY, info TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS samples (
                 host TEXT NOT NULL, ts INTEGER NOT NULL,
                 cpu REAL, mem REAL, swap REAL, disk REAL, temp REAL, rx REAL, tx REAL
             );
             CREATE INDEX IF NOT EXISTS samples_host_ts ON samples (host, ts);",
        )?;
        Ok(Self { conn, inserts: 0 })
    }

    fn insert(
        &mut self,
        host: &HostInfo,
        write_info: bool,
        p: &Point,
        retention_hours: u64,
    ) -> rusqlite::Result<()> {
        if write_info {
            self.conn.execute(
                "INSERT INTO hosts (name, info) VALUES (?1, ?2)
                 ON CONFLICT(name) DO UPDATE SET info = excluded.info",
                params![host.name, serde_json::to_string(host).unwrap_or_default()],
            )?;
        }
        self.conn.execute(
            "INSERT INTO samples (host, ts, cpu, mem, swap, disk, temp, rx, tx)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                host.name,
                p.ts_ms as i64,
                p.cpu,
                p.mem_pct,
                p.swap_pct,
                p.disk_pct,
                p.temp,
                p.rx_bps,
                p.tx_bps
            ],
        )?;
        self.inserts += 1;
        if self.inserts % 500 == 1 {
            let cutoff = now_ms().saturating_sub(retention_hours * 3_600_000) as i64;
            self.conn
                .execute("DELETE FROM samples WHERE ts < ?1", params![cutoff])?;
        }
        Ok(())
    }

    fn restore(&self, limit: usize) -> anyhow::Result<Vec<(HostInfo, Vec<Point>)>> {
        let mut out = Vec::new();
        let mut hosts = self.conn.prepare("SELECT name, info FROM hosts")?;
        let rows: Vec<(String, String)> = hosts
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        for (name, info) in rows {
            let Ok(info) = serde_json::from_str::<HostInfo>(&info) else {
                continue;
            };
            let mut q = self.conn.prepare(
                "SELECT ts, cpu, mem, swap, disk, temp, rx, tx FROM samples
                 WHERE host = ?1 ORDER BY ts DESC LIMIT ?2",
            )?;
            let mut pts: Vec<Point> = q
                .query_map(params![name, limit as i64], |r| {
                    Ok(Point {
                        ts_ms: r.get::<_, i64>(0)? as u64,
                        cpu: r.get(1)?,
                        mem_pct: r.get(2)?,
                        swap_pct: r.get(3)?,
                        disk_pct: r.get(4)?,
                        temp: r.get(5)?,
                        rx_bps: r.get(6)?,
                        tx_bps: r.get(7)?,
                    })
                })?
                .collect::<Result<_, _>>()?;
            pts.reverse();
            out.push((info, pts));
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use puls_core::alerts::{Metric, Op};
    use puls_core::model::NetInfo;

    pub fn host(name: &str) -> HostInfo {
        HostInfo {
            name: name.into(),
            os: "Linux".into(),
            kernel: "6".into(),
            cpu_brand: "cpu".into(),
            cpu_count: 4,
        }
    }

    pub fn snap(cpu: f32) -> Snapshot {
        Snapshot {
            ts_ms: now_ms(),
            cpu_total: cpu,
            cpu_cores: vec![cpu; 4],
            mem_total: 100,
            mem_used: 50,
            swap_total: 0,
            swap_used: 0,
            load: [0.0; 3],
            uptime_s: 1,
            disks: vec![],
            net: NetInfo::default(),
            temps: vec![],
            procs: vec![],
        }
    }

    fn rule() -> AlertRule {
        AlertRule {
            name: "cpu".into(),
            metric: Metric::Cpu,
            op: Op::Above,
            threshold: 80.0,
            for_samples: 2,
            severity: Severity::Critical,
        }
    }

    fn cfg() -> ServerConfig {
        ServerConfig {
            history_len: 5,
            max_hosts: 2,
            ..ServerConfig::default()
        }
    }

    #[test]
    fn history_is_bounded() {
        let s = Store::new(cfg(), vec![]).unwrap();
        for i in 0..9 {
            s.ingest(host("a"), snap(i as f32)).unwrap();
        }
        let h = s.history("a", 100).unwrap();
        assert_eq!(h.len(), 5);
        assert_eq!(h.last().unwrap().cpu, 8.0);
        assert_eq!(s.history("a", 2).unwrap().len(), 2);
        assert!(s.history("zzz", 2).is_none());
    }

    #[test]
    fn host_limit_enforced() {
        let s = Store::new(cfg(), vec![]).unwrap();
        s.ingest(host("a"), snap(1.0)).unwrap();
        s.ingest(host("b"), snap(1.0)).unwrap();
        assert_eq!(
            s.ingest(host("c"), snap(1.0)),
            Err(IngestError::TooManyHosts)
        );
        s.ingest(host("a"), snap(2.0)).unwrap();
    }

    #[test]
    fn alerts_fire_only_when_sustained_and_online() {
        let s = Store::new(cfg(), vec![rule()]).unwrap();
        s.ingest(host("a"), snap(95.0)).unwrap();
        assert!(s.all_alerts().is_empty());
        s.ingest(host("a"), snap(96.0)).unwrap();
        let al = s.all_alerts();
        assert_eq!(al.len(), 1);
        assert_eq!(al[0].host, "a");
        let sum = s.summaries();
        assert_eq!(sum[0].alert_count, 1);
        assert_eq!(sum[0].worst, Some(Severity::Critical));
        assert!(sum[0].online);
    }

    #[test]
    fn offline_host_has_no_alerts() {
        let mut c = cfg();
        c.offline_after_secs = 0;
        let s = Store::new(c, vec![rule()]).unwrap();
        s.ingest(host("a"), snap(95.0)).unwrap();
        s.ingest(host("a"), snap(96.0)).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(5));
        assert!(s.all_alerts().is_empty());
        assert!(!s.summaries()[0].online);
    }

    #[test]
    fn sqlite_roundtrip_restores_history() {
        let dir = tempfile::tempdir().unwrap();
        let mut c = cfg();
        c.sqlite_path = Some(dir.path().join("t.db"));
        {
            let s = Store::new(c.clone(), vec![]).unwrap();
            for i in 0..3 {
                s.ingest(host("a"), snap(10.0 + i as f32)).unwrap();
            }
        }
        let s = Store::new(c, vec![]).unwrap();
        let h = s.history("a", 10).unwrap();
        assert_eq!(h.len(), 3);
        assert_eq!(h[0].cpu, 10.0);
        assert_eq!(h[2].cpu, 12.0);
        let d = s.detail("a").unwrap();
        assert!(d.latest.is_none());
        assert_eq!(d.info.name, "a");
    }
}
