//! Full-stack integration: config loading, agent backoff, metrics, alerts, CSV — all together.

use puls_core::alerts::{AlertRule, Metric, Op, Severity};
use puls_core::config::{AgentConfig, Config};
use puls_server::{app, store::Store, AppState};
use serde_json::Value;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

const TOKEN: &str = "full-stack-token";

#[tokio::test]
async fn all_features_together() {
    // (1) Load puls.example.toml through Config::load (file read + parse + validate).
    let cfg_path = Path::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../puls.example.toml"
    ));
    let cfg = Config::load(cfg_path).expect("puls.example.toml must load and validate");

    // Use the file's server settings; replace alerts with two always-firing rules.
    let server_cfg = cfg.server;
    let warn_rule = AlertRule {
        name: "always-warn".into(),
        metric: Metric::Cpu,
        op: Op::Below,
        threshold: 1000.0,
        for_samples: 1,
        severity: Severity::Warning,
    };
    let crit_rule = AlertRule {
        name: "always-crit".into(),
        metric: Metric::Cpu,
        op: Op::Below,
        threshold: 1000.0,
        for_samples: 1,
        severity: Severity::Critical,
    };

    // (2) Reserve a port, start the agent BEFORE the server listens.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base_url = format!("http://{addr}");

    let agent_cfg = AgentConfig {
        server_url: base_url.clone(),
        token: TOKEN.into(),
        interval_secs: 1,
        host_name: Some("full-stack-host".into()),
        top_processes: 5,
        exclude_mounts: vec![],
    };

    let agent_handle = tokio::spawn(async move {
        puls_agent::run(agent_cfg, Some(5), std::future::pending())
            .await
            .expect("agent run failed")
    });

    // Let the agent experience at least one connection failure.
    tokio::time::sleep(Duration::from_secs(2)).await;

    // Now start the server on the reserved port.
    let store = Arc::new(Store::new(server_cfg, vec![warn_rule, crit_rule]).unwrap());
    let state = AppState {
        store,
        token: Arc::new(TOKEN.into()),
    };
    tokio::spawn(async move { axum::serve(listener, app(state)).await.unwrap() });

    // Wait for the agent to finish (it retries with backoff until count is reached).
    let delivered = tokio::time::timeout(Duration::from_secs(20), agent_handle)
        .await
        .expect("agent timed out")
        .expect("agent task panicked");
    assert!(
        delivered >= 3,
        "agent should deliver at least 3 samples after server starts, got {delivered}"
    );

    // (3) /metrics: puls_hosts == 1, puls_active_alerts matches /api/alerts count.
    let metrics_body = reqwest::get(format!("{base_url}/metrics"))
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(
        metrics_body.contains("puls_hosts 1"),
        "metrics should report puls_hosts 1"
    );
    assert!(
        metrics_body.contains("puls_active_alerts{host=\"full-stack-host\"} 2"),
        "metrics should report 2 active alerts for full-stack-host"
    );

    // (4) /api/alerts: 2 total, 1 critical.
    let all_alerts: Value = reqwest::get(format!("{base_url}/api/alerts"))
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let all_count = all_alerts["alerts"].as_array().unwrap().len();
    assert_eq!(all_count, 2, "expected 2 alerts without filter");

    let crit_alerts: Value = reqwest::get(format!("{base_url}/api/alerts?severity=critical"))
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let crit_count = crit_alerts["alerts"].as_array().unwrap().len();
    assert_eq!(crit_count, 1, "expected 1 critical alert");
    assert_eq!(crit_alerts["alerts"][0]["severity"], "critical");

    // Cross-check: metrics alert count == /api/alerts count.
    assert_eq!(all_count, 2);

    // (5) history.csv data rows == /api/hosts/{name}/history points (same limit).
    let limit = 10;
    let hist: Value = reqwest::get(format!(
        "{base_url}/api/hosts/full-stack-host/history?limit={limit}"
    ))
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
    let point_count = hist["points"].as_array().unwrap().len();

    let csv_body = reqwest::get(format!(
        "{base_url}/api/hosts/full-stack-host/history.csv?limit={limit}"
    ))
    .await
    .unwrap()
    .text()
    .await
    .unwrap();
    let csv_lines: Vec<&str> = csv_body.lines().collect();
    let data_rows = csv_lines.len().saturating_sub(1); // exclude header
    assert_eq!(
        data_rows, point_count,
        "CSV data rows ({data_rows}) must equal history API points ({point_count})"
    );
}
