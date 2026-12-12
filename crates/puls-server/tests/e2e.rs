//! End-to-end: a real server on an ephemeral port and the real agent loop.

use puls_core::alerts::{AlertRule, Metric, Op, Severity};
use puls_core::config::{AgentConfig, ServerConfig};
use puls_server::{app, store::Store, AppState};
use serde_json::Value;
use std::sync::Arc;

const TOKEN: &str = "test-token-123";

async fn start(rules: Vec<AlertRule>) -> String {
    let store = Arc::new(Store::new(ServerConfig::default(), rules).unwrap());
    let state = AppState {
        store,
        token: Arc::new(TOKEN.into()),
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app(state)).await.unwrap() });
    format!("http://{addr}")
}

fn agent_cfg(url: &str, token: &str) -> AgentConfig {
    AgentConfig {
        server_url: url.into(),
        token: token.into(),
        interval_secs: 1,
        host_name: Some("e2e-host".into()),
        top_processes: 5,
        exclude_mounts: vec![],
    }
}

async fn get(url: &str) -> Value {
    reqwest::get(url).await.unwrap().json().await.unwrap()
}

#[tokio::test]
async fn agent_data_reaches_server_api_and_alerts_fire() {
    let always_firing = AlertRule {
        name: "always".into(),
        metric: Metric::Cpu,
        op: Op::Below,
        threshold: 1000.0,
        for_samples: 2,
        severity: Severity::Critical,
    };
    let base = start(vec![always_firing]).await;

    let delivered = puls_agent::run(agent_cfg(&base, TOKEN), Some(3), std::future::pending())
        .await
        .unwrap();
    assert_eq!(delivered, 3);

    let hosts = get(&format!("{base}/api/hosts")).await;
    let h = &hosts["hosts"][0];
    assert_eq!(h["name"], "e2e-host");
    assert_eq!(h["online"], true);
    assert_eq!(h["alert_count"], 1);
    assert_eq!(h["worst"], "critical");

    let detail = get(&format!("{base}/api/hosts/e2e-host")).await;
    assert!(detail["latest"]["mem_total"].as_u64().unwrap() > 0);
    assert!(!detail["latest"]["cpu_cores"].as_array().unwrap().is_empty());
    assert!(detail["latest"]["procs"].as_array().unwrap().len() <= 5);

    let hist = get(&format!("{base}/api/hosts/e2e-host/history")).await;
    assert_eq!(hist["points"].as_array().unwrap().len(), 3);
    assert_eq!(hist["stats"]["samples"], 3);

    let alerts = get(&format!("{base}/api/alerts")).await;
    assert_eq!(alerts["alerts"][0]["host"], "e2e-host");
    assert_eq!(alerts["alerts"][0]["rule"], "always");

    let rules = get(&format!("{base}/api/rules")).await;
    assert_eq!(rules["rules"][0]["metric"], "cpu");
}

#[tokio::test]
async fn wrong_token_is_rejected_and_nothing_is_stored() {
    let base = start(vec![]).await;
    let delivered = puls_agent::run(agent_cfg(&base, "nope"), Some(1), std::future::pending())
        .await
        .unwrap();
    assert_eq!(delivered, 0);
    let hosts = get(&format!("{base}/api/hosts")).await;
    assert!(hosts["hosts"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn rejects_bad_input_and_serves_dashboard() {
    let base = start(vec![]).await;
    let c = reqwest::Client::new();

    // Missing auth
    let r = c
        .post(format!("{base}/api/ingest"))
        .json(&serde_json::json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401);

    // Malformed JSON with valid auth
    let r = c
        .post(format!("{base}/api/ingest"))
        .bearer_auth(TOKEN)
        .header("content-type", "application/json")
        .body("{not json")
        .send()
        .await
        .unwrap();
    assert!(r.status().is_client_error());

    // Oversized body
    let r = c
        .post(format!("{base}/api/ingest"))
        .bearer_auth(TOKEN)
        .header("content-type", "application/json")
        .body(vec![b' '; 600 * 1024])
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 413);

    // Unknown host
    assert_eq!(
        reqwest::get(format!("{base}/api/hosts/ghost"))
            .await
            .unwrap()
            .status(),
        404
    );

    // Dashboard + assets + security headers
    let r = reqwest::get(format!("{base}/")).await.unwrap();
    assert_eq!(r.status(), 200);
    assert!(r.headers()["content-security-policy"]
        .to_str()
        .unwrap()
        .contains("default-src 'self'"));
    assert!(r.text().await.unwrap().contains("<title>Puls</title>"));
    assert_eq!(
        reqwest::get(format!("{base}/assets/app.js"))
            .await
            .unwrap()
            .status(),
        200
    );
    assert_eq!(
        reqwest::get(format!("{base}/healthz"))
            .await
            .unwrap()
            .text()
            .await
            .unwrap(),
        "ok"
    );
}

#[tokio::test]
async fn invalid_host_name_is_400() {
    let base = start(vec![]).await;
    let mut cfg = agent_cfg(&base, TOKEN);
    cfg.host_name = Some("bad name".into()); // agent sanitises it, so build the payload by hand
    let mut col = puls_core::Collector::new(1).unwrap();
    let mut info = col.host_info(Some("bad/name"));
    info.name = "bad/name".into();
    let payload = puls_core::IngestPayload {
        host: info,
        snapshot: col.sample(),
    };
    let r = reqwest::Client::new()
        .post(format!("{base}/api/ingest"))
        .bearer_auth(TOKEN)
        .json(&payload)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 400);
}

#[tokio::test]
async fn history_csv_export() {
    let base = start(vec![]).await;
    let delivered = puls_agent::run(agent_cfg(&base, TOKEN), Some(3), std::future::pending())
        .await
        .unwrap();
    assert_eq!(delivered, 3);

    let resp = reqwest::get(format!("{base}/api/hosts/e2e-host/history.csv"))
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(
        resp.headers()["content-type"].to_str().unwrap(),
        "text/csv; charset=utf-8"
    );
    assert_eq!(
        resp.headers()["content-disposition"].to_str().unwrap(),
        "attachment; filename=\"e2e-host-history.csv\""
    );
    let body = resp.text().await.unwrap();
    let lines: Vec<&str> = body.lines().collect();
    assert_eq!(lines.len(), 4); // header + 3 data rows
    assert_eq!(
        lines[0],
        "ts_ms,cpu,mem_pct,swap_pct,disk_pct,temp,rx_bps,tx_bps"
    );
    for line in &lines[1..] {
        let fields: Vec<&str> = line.split(',').collect();
        assert_eq!(fields.len(), 8);
    }
}

#[tokio::test]
async fn history_csv_unknown_host_is_404() {
    let base = start(vec![]).await;
    let resp = reqwest::get(format!("{base}/api/hosts/ghost/history.csv"))
        .await
        .unwrap();
    assert_eq!(resp.status(), 404);
}

#[tokio::test]
async fn alerts_filter_by_severity_and_host() {
    let warn_rule = AlertRule {
        name: "warn".into(),
        metric: Metric::Cpu,
        op: Op::Below,
        threshold: 1000.0,
        for_samples: 1,
        severity: Severity::Warning,
    };
    let crit_rule = AlertRule {
        name: "crit".into(),
        metric: Metric::Cpu,
        op: Op::Below,
        threshold: 1000.0,
        for_samples: 1,
        severity: Severity::Critical,
    };
    let base = start(vec![warn_rule, crit_rule]).await;

    let delivered = puls_agent::run(agent_cfg(&base, TOKEN), Some(2), std::future::pending())
        .await
        .unwrap();
    assert_eq!(delivered, 2);

    // No filter: both alerts
    let all = get(&format!("{base}/api/alerts")).await;
    assert_eq!(all["alerts"].as_array().unwrap().len(), 2);

    // severity=critical: only the critical one
    let crit = get(&format!("{base}/api/alerts?severity=critical")).await;
    assert_eq!(crit["alerts"].as_array().unwrap().len(), 1);
    assert_eq!(crit["alerts"][0]["severity"], "critical");

    // host=inny: no alerts for that host
    let other = get(&format!("{base}/api/alerts?host=inny")).await;
    assert_eq!(other["alerts"].as_array().unwrap().len(), 0);

    // severity=xyz: 400 with JSON error
    let r = reqwest::get(format!("{base}/api/alerts?severity=xyz"))
        .await
        .unwrap();
    assert_eq!(r.status(), 400);
    let body: Value = r.json().await.unwrap();
    assert!(body["error"].as_str().unwrap().contains("severity"));
}

#[tokio::test]
async fn metrics_endpoint_exposes_hosts() {
    let base = start(vec![]).await;
    let delivered = puls_agent::run(agent_cfg(&base, TOKEN), Some(2), std::future::pending())
        .await
        .unwrap();
    assert_eq!(delivered, 2);

    let resp = reqwest::get(format!("{base}/metrics")).await.unwrap();
    assert!(resp
        .headers()
        .get("content-type")
        .unwrap()
        .to_str()
        .unwrap()
        .starts_with("text/plain; version=0.0.4"));
    let body = resp.text().await.unwrap();
    assert!(body.contains("puls_hosts 1"));
    assert!(body.contains("puls_host_online{host=\"e2e-host\"} 1"));
    assert!(body.contains("puls_cpu_percent{host=\"e2e-host\"}"));
}

#[tokio::test]
async fn demo_feed_serves_fictional_hosts_with_one_alert() {
    let store =
        Arc::new(Store::new(ServerConfig::default(), puls_core::alerts::default_rules()).unwrap());
    tokio::spawn(puls_server::run_demo_feed(
        store.clone(),
        std::time::Duration::from_secs(2),
        120,
    ));
    let state = AppState {
        store,
        token: Arc::new(String::new()),
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app(state)).await.unwrap() });
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;

    let hosts = get(&format!("http://{addr}/api/hosts")).await;
    let list = hosts["hosts"].as_array().unwrap();
    let mut names: Vec<&str> = list.iter().map(|h| h["name"].as_str().unwrap()).collect();
    names.sort();
    assert_eq!(names, ["db-01", "web-01", "worker-01"]);
    let alerting: Vec<&str> = list
        .iter()
        .filter(|h| h["alert_count"].as_u64().unwrap() > 0)
        .map(|h| h["name"].as_str().unwrap())
        .collect();
    assert_eq!(alerting, ["db-01"]);
    let detail = get(&format!("http://{addr}/api/hosts/web-01")).await;
    assert_eq!(detail["info"]["cpu_brand"], "Generic x86_64 CPU");
}

#[tokio::test]
async fn metrics_report_real_swap_usage() {
    let base = start(vec![]).await;
    let mut col = puls_core::Collector::new(1).unwrap();
    let info = col.host_info(Some("swap-host"));
    let mut snapshot = col.sample();
    snapshot.swap_total = 1000;
    snapshot.swap_used = 250;
    let payload = puls_core::IngestPayload {
        host: info,
        snapshot,
    };
    let r = reqwest::Client::new()
        .post(format!("{base}/api/ingest"))
        .bearer_auth(TOKEN)
        .json(&payload)
        .send()
        .await
        .unwrap();
    assert!(r.status().is_success());

    let body = reqwest::get(format!("{base}/metrics"))
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(
        body.contains("puls_swap_percent{host=\"swap-host\"} 25"),
        "swap gauge must come from the sample, got:\n{body}"
    );
}
