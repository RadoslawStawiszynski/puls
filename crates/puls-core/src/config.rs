//! TOML configuration shared by `puls`, `puls-agent` and `puls-server`.
//!
//! Every field has a default, so an empty (or missing) file is valid.

use crate::alerts::{default_rules, AlertRule, Metric};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("cannot read config {0}: {1}")]
    Read(PathBuf, std::io::Error),
    #[error("invalid config {0}: {1}")]
    Parse(PathBuf, toml::de::Error),
    #[error("{0}")]
    Invalid(String),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TuiConfig {
    /// Refresh period in milliseconds (min 250).
    pub refresh_ms: u64,
    /// `dark`, `light`, `nord` or `mono`.
    pub theme: String,
    /// Samples kept for sparklines.
    pub history: usize,
    /// Hide disks mounted at or below these paths.
    pub exclude_mounts: Vec<String>,
}

impl Default for TuiConfig {
    fn default() -> Self {
        Self {
            refresh_ms: 1000,
            theme: "dark".into(),
            history: 120,
            exclude_mounts: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AgentConfig {
    /// Base URL of the server, e.g. `http://127.0.0.1:8787`.
    pub server_url: String,
    /// Shared secret; also read from `PULS_TOKEN`.
    pub token: String,
    /// Seconds between samples.
    pub interval_secs: u64,
    /// Overrides the reported host name.
    pub host_name: Option<String>,
    /// How many top processes (by CPU) to send per sample.
    pub top_processes: usize,
    /// Hide disks mounted at or below these paths (privacy / noise).
    pub exclude_mounts: Vec<String>,
}

impl Default for AgentConfig {
    fn default() -> Self {
        Self {
            server_url: "http://127.0.0.1:8787".into(),
            token: String::new(),
            interval_secs: 2,
            host_name: None,
            top_processes: 10,
            exclude_mounts: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ServerConfig {
    /// Listen address. Loopback by default.
    pub bind: String,
    /// Shared secret agents must present; also read from `PULS_TOKEN`.
    pub token: String,
    /// Samples kept in memory per host.
    pub history_len: usize,
    /// Optional SQLite file for persistence across restarts.
    pub sqlite_path: Option<PathBuf>,
    /// Hours of history kept in SQLite.
    pub retention_hours: u64,
    /// A host is shown offline after this many seconds of silence.
    pub offline_after_secs: u64,
    /// Upper bound on distinct hosts (protects memory).
    pub max_hosts: usize,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            bind: "127.0.0.1:8787".into(),
            token: String::new(),
            history_len: 900,
            sqlite_path: None,
            retention_hours: 24,
            offline_after_secs: 15,
            max_hosts: 256,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub tui: TuiConfig,
    pub agent: AgentConfig,
    pub server: ServerConfig,
    pub alerts: Vec<AlertRule>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            tui: TuiConfig::default(),
            agent: AgentConfig::default(),
            server: ServerConfig::default(),
            alerts: default_rules(),
        }
    }
}

impl Config {
    pub fn from_toml(s: &str) -> Result<Self, toml::de::Error> {
        toml::from_str(s)
    }

    /// Validates that all configuration values are within acceptable ranges.
    pub fn validate(&self) -> Result<(), ConfigError> {
        if self.server.history_len < 10 {
            return Err(ConfigError::Invalid(format!(
                "server.history_len: {} < 10",
                self.server.history_len
            )));
        }
        if self.server.max_hosts < 1 {
            return Err(ConfigError::Invalid(format!(
                "server.max_hosts: {} < 1",
                self.server.max_hosts
            )));
        }
        if self.server.offline_after_secs < 1 {
            return Err(ConfigError::Invalid(format!(
                "server.offline_after_secs: {} < 1",
                self.server.offline_after_secs
            )));
        }
        if self.agent.interval_secs < 1 {
            return Err(ConfigError::Invalid(format!(
                "agent.interval_secs: {} < 1",
                self.agent.interval_secs
            )));
        }
        let mut seen: std::collections::HashSet<&str> = std::collections::HashSet::new();
        for (i, rule) in self.alerts.iter().enumerate() {
            if rule.name.is_empty() {
                return Err(ConfigError::Invalid(format!(
                    "alerts[{}].name: must not be empty",
                    i
                )));
            }
            if !seen.insert(rule.name.as_str()) {
                return Err(ConfigError::Invalid(format!(
                    "alerts[{}].name: duplicate name '{}'",
                    i, rule.name
                )));
            }
            if rule.for_samples < 1 {
                return Err(ConfigError::Invalid(format!(
                    "alerts[{}].for_samples: {} < 1",
                    i, rule.for_samples
                )));
            }
            let is_pct = matches!(
                rule.metric,
                Metric::Cpu | Metric::Memory | Metric::Swap | Metric::Disk
            );
            if is_pct && (rule.threshold < 0.0 || rule.threshold > 100.0) {
                return Err(ConfigError::Invalid(format!(
                    "alerts[{}].threshold: {} poza zakresem 0..=100",
                    i, rule.threshold
                )));
            }
        }
        Ok(())
    }

    /// Loads a config file.
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        let text = std::fs::read_to_string(path).map_err(|e| ConfigError::Read(path.into(), e))?;
        let cfg = Self::from_toml(&text).map_err(|e| ConfigError::Parse(path.into(), e))?;
        cfg.validate()?;
        Ok(cfg)
    }

    /// Loads `explicit` if given (error if broken); otherwise tries
    /// `./puls.toml` and `$XDG_CONFIG_HOME/puls/puls.toml` (`~/.config/...`),
    /// falling back to defaults.
    pub fn discover(explicit: Option<&Path>) -> Result<Self, ConfigError> {
        let mut cfg = if let Some(p) = explicit {
            Self::load(p)?
        } else {
            match Self::default_paths().into_iter().find(|p| p.is_file()) {
                Some(p) => Self::load(&p)?,
                None => Self::default(),
            }
        };
        if let Ok(t) = std::env::var("PULS_TOKEN") {
            if !t.is_empty() {
                cfg.agent.token = t.clone();
                cfg.server.token = t;
            }
        }
        Ok(cfg)
    }

    pub fn default_paths() -> Vec<PathBuf> {
        let mut v = vec![PathBuf::from("puls.toml")];
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| Path::new(&h).join(".config")));
        if let Some(b) = base {
            v.push(b.join("puls").join("puls.toml"));
        }
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_config_is_valid_and_default() {
        let c = Config::from_toml("").unwrap();
        assert_eq!(c, Config::default());
        assert_eq!(c.server.bind, "127.0.0.1:8787");
        assert!(!c.alerts.is_empty());
    }

    #[test]
    fn partial_override() {
        let c = Config::from_toml(
            r#"
            [server]
            bind = "0.0.0.0:9000"
            token = "abc"
            [tui]
            theme = "nord"
            "#,
        )
        .unwrap();
        assert_eq!(c.server.bind, "0.0.0.0:9000");
        assert_eq!(c.server.history_len, 900);
        assert_eq!(c.tui.theme, "nord");
        assert_eq!(c.tui.refresh_ms, 1000);
    }

    #[test]
    fn explicit_alerts_replace_defaults() {
        let c = Config::from_toml(
            r#"
            [[alerts]]
            name = "x"
            metric = "swap"
            threshold = 50
            "#,
        )
        .unwrap();
        assert_eq!(c.alerts.len(), 1);
    }

    #[test]
    fn unknown_metric_is_an_error() {
        assert!(Config::from_toml("[[alerts]]\nname='x'\nmetric='bogus'\nthreshold=1").is_err());
    }

    #[test]
    fn example_config_in_repo_parses() {
        let text = include_str!("../../../puls.example.toml");
        Config::from_toml(text).expect("puls.example.toml must parse");
    }

    #[test]
    fn validate_rejects_bad_values() {
        // 1. server.history_len < 10
        let mut c = Config::default();
        c.server.history_len = 5;
        assert!(c.validate().is_err());

        // 2. server.max_hosts < 1
        let mut c = Config::default();
        c.server.max_hosts = 0;
        assert!(c.validate().is_err());

        // 3. server.offline_after_secs < 1
        let mut c = Config::default();
        c.server.offline_after_secs = 0;
        assert!(c.validate().is_err());

        // 4. agent.interval_secs < 1
        let mut c = Config::default();
        c.agent.interval_secs = 0;
        assert!(c.validate().is_err());

        // 5. alert for_samples < 1
        let mut c = Config::default();
        c.alerts[0].for_samples = 0;
        assert!(c.validate().is_err());

        // 6. alert empty name
        let mut c = Config::default();
        c.alerts[0].name = String::new();
        assert!(c.validate().is_err());

        // 7. duplicate alert names
        let mut c = Config::default();
        c.alerts[1].name = c.alerts[0].name.clone();
        assert!(c.validate().is_err());

        // 8. percentage metric threshold out of range
        let mut c = Config::default();
        c.alerts[0].threshold = 250.0;
        assert!(c.validate().is_err());

        // Config::default() passes validation
        assert!(Config::default().validate().is_ok());

        // puls.example.toml passes validation
        let text = include_str!("../../../puls.example.toml");
        let c = Config::from_toml(text).unwrap();
        assert!(c.validate().is_ok());
    }
}
