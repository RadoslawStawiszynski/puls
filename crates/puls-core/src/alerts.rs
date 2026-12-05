//! Threshold alert rules evaluated over a window of history points.

use crate::model::Point;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Metric {
    /// Total CPU usage, percent.
    Cpu,
    /// Memory usage, percent.
    Memory,
    /// Swap usage, percent.
    Swap,
    /// Fullest disk, percent.
    Disk,
    /// Hottest sensor, degrees Celsius.
    Temperature,
    /// Network receive, MiB/s.
    NetRx,
    /// Network transmit, MiB/s.
    NetTx,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Op {
    #[default]
    Above,
    Below,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    #[default]
    Warning,
    Critical,
}

fn one() -> usize {
    1
}

/// One configurable alert rule.
///
/// The rule fires when the metric breaches `threshold` in each of the last
/// `for_samples` samples (sustained breach, avoids flapping on single spikes).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AlertRule {
    pub name: String,
    pub metric: Metric,
    #[serde(default)]
    pub op: Op,
    pub threshold: f64,
    #[serde(default = "one")]
    pub for_samples: usize,
    #[serde(default)]
    pub severity: Severity,
}

/// A currently firing alert.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Alert {
    pub rule: String,
    pub metric: Metric,
    pub severity: Severity,
    pub threshold: f64,
    pub value: f64,
    pub message: String,
}

/// The default rule set used when the config defines none.
pub fn default_rules() -> Vec<AlertRule> {
    let r = |name: &str, metric, threshold, for_samples, severity| AlertRule {
        name: name.into(),
        metric,
        op: Op::Above,
        threshold,
        for_samples,
        severity,
    };
    vec![
        r("High CPU", Metric::Cpu, 90.0, 5, Severity::Warning),
        r("High memory", Metric::Memory, 90.0, 3, Severity::Warning),
        r(
            "Disk almost full",
            Metric::Disk,
            95.0,
            1,
            Severity::Critical,
        ),
        r(
            "High temperature",
            Metric::Temperature,
            85.0,
            3,
            Severity::Critical,
        ),
    ]
}

impl Metric {
    pub fn label(self) -> &'static str {
        match self {
            Metric::Cpu => "CPU",
            Metric::Memory => "memory",
            Metric::Swap => "swap",
            Metric::Disk => "disk",
            Metric::Temperature => "temperature",
            Metric::NetRx => "net rx",
            Metric::NetTx => "net tx",
        }
    }

    pub fn unit(self) -> &'static str {
        match self {
            Metric::Temperature => "°C",
            Metric::NetRx | Metric::NetTx => " MiB/s",
            _ => "%",
        }
    }

    /// Extracts the metric from a point; `None` when unavailable (e.g. no sensors).
    pub fn value(self, p: &Point) -> Option<f64> {
        match self {
            Metric::Cpu => Some(p.cpu as f64),
            Metric::Memory => Some(p.mem_pct as f64),
            Metric::Swap => Some(p.swap_pct as f64),
            Metric::Disk => Some(p.disk_pct as f64),
            Metric::Temperature => p.temp.map(|t| t as f64),
            Metric::NetRx => Some(p.rx_bps / 1_048_576.0),
            Metric::NetTx => Some(p.tx_bps / 1_048_576.0),
        }
    }
}

impl AlertRule {
    fn breached(&self, v: f64) -> bool {
        match self.op {
            Op::Above => v > self.threshold,
            Op::Below => v < self.threshold,
        }
    }
}

/// Evaluates `rules` over `points` (oldest first) and returns the firing alerts.
pub fn evaluate(rules: &[AlertRule], points: &[Point]) -> Vec<Alert> {
    let mut out = Vec::new();
    for rule in rules {
        let n = rule.for_samples.max(1);
        if points.len() < n {
            continue;
        }
        let window = &points[points.len() - n..];
        let values: Option<Vec<f64>> = window.iter().map(|p| rule.metric.value(p)).collect();
        let Some(values) = values else { continue };
        if values.iter().all(|v| rule.breached(*v)) {
            let value = *values.last().expect("window is non-empty");
            let cmp = match rule.op {
                Op::Above => "above",
                Op::Below => "below",
            };
            out.push(Alert {
                rule: rule.name.clone(),
                metric: rule.metric,
                severity: rule.severity,
                threshold: rule.threshold,
                value,
                message: format!(
                    "{}: {} {:.1}{} is {} {}{}",
                    rule.name,
                    rule.metric.label(),
                    value,
                    rule.metric.unit(),
                    cmp,
                    rule.threshold,
                    rule.metric.unit()
                ),
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pt(cpu: f32) -> Point {
        Point {
            ts_ms: 0,
            cpu,
            mem_pct: 10.0,
            swap_pct: 0.0,
            disk_pct: 50.0,
            temp: None,
            rx_bps: 0.0,
            tx_bps: 0.0,
        }
    }

    fn cpu_rule(for_samples: usize) -> AlertRule {
        AlertRule {
            name: "cpu".into(),
            metric: Metric::Cpu,
            op: Op::Above,
            threshold: 80.0,
            for_samples,
            severity: Severity::Warning,
        }
    }

    #[test]
    fn single_sample_rule_fires_immediately() {
        let a = evaluate(&[cpu_rule(1)], &[pt(10.0), pt(95.0)]);
        assert_eq!(a.len(), 1);
        assert_eq!(a[0].value, 95.0);
        assert!(a[0].message.contains("above 80"));
    }

    #[test]
    fn sustained_rule_needs_whole_window() {
        let rules = [cpu_rule(3)];
        assert!(evaluate(&rules, &[pt(95.0), pt(10.0), pt(95.0)]).is_empty());
        assert!(
            evaluate(&rules, &[pt(95.0), pt(95.0)]).is_empty(),
            "too few samples"
        );
        assert_eq!(
            evaluate(&rules, &[pt(10.0), pt(95.0), pt(96.0), pt(97.0)]).len(),
            1
        );
    }

    #[test]
    fn threshold_is_exclusive() {
        assert!(evaluate(&[cpu_rule(1)], &[pt(80.0)]).is_empty());
    }

    #[test]
    fn below_operator() {
        let mut r = cpu_rule(1);
        r.op = Op::Below;
        r.threshold = 5.0;
        assert_eq!(evaluate(&[r], &[pt(1.0)]).len(), 1);
    }

    #[test]
    fn missing_sensor_never_fires() {
        let r = AlertRule {
            name: "t".into(),
            metric: Metric::Temperature,
            op: Op::Above,
            threshold: 10.0,
            for_samples: 1,
            severity: Severity::Critical,
        };
        assert!(evaluate(std::slice::from_ref(&r), &[pt(1.0)]).is_empty());
        let mut hot = pt(1.0);
        hot.temp = Some(70.0);
        assert_eq!(evaluate(&[r], &[hot]).len(), 1);
    }

    #[test]
    fn network_rule_uses_mib_per_second() {
        let r = AlertRule {
            name: "rx".into(),
            metric: Metric::NetRx,
            op: Op::Above,
            threshold: 1.0,
            for_samples: 1,
            severity: Severity::Warning,
        };
        let mut p = pt(0.0);
        p.rx_bps = 2.0 * 1_048_576.0;
        assert_eq!(evaluate(&[r], &[p]).len(), 1);
    }

    #[test]
    fn rules_parse_from_toml_with_defaults() {
        #[derive(Deserialize)]
        struct W {
            alerts: Vec<AlertRule>,
        }
        let w: W = toml::from_str(
            r#"
            [[alerts]]
            name = "cpu"
            metric = "cpu"
            threshold = 75
            "#,
        )
        .unwrap();
        assert_eq!(w.alerts[0].op, Op::Above);
        assert_eq!(w.alerts[0].for_samples, 1);
        assert_eq!(w.alerts[0].severity, Severity::Warning);
    }
}
