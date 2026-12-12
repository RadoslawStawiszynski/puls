//! `puls-server`: ingest API, history, alert evaluation and the web dashboard.

pub mod store;

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use puls_core::alerts::Severity;
use puls_core::model::{downsample, summarize, IngestPayload, Point, Stats};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use store::{IngestError, Store};

const INDEX_HTML: &str = include_str!("../web/index.html");
const APP_JS: &str = include_str!("../web/app.js");
const STYLE_CSS: &str = include_str!("../web/style.css");

/// Hard cap for a single ingest request body.
pub const MAX_BODY_BYTES: usize = 512 * 1024;

#[derive(Clone)]
pub struct AppState {
    pub store: Arc<Store>,
    /// Shared secret. Empty means "no authentication" (only allowed on loopback).
    pub token: Arc<String>,
}

/// Builds the full router (API + static dashboard).
pub fn app(state: AppState) -> Router {
    Router::new()
        .route("/", get(index))
        .route("/assets/app.js", get(app_js))
        .route("/assets/style.css", get(style_css))
        .route("/healthz", get(|| async { "ok" }))
        .route("/metrics", get(metrics))
        .route("/api/ingest", post(ingest))
        .route("/api/hosts", get(hosts))
        .route("/api/hosts/{name}", get(host_detail))
        .route("/api/hosts/{name}/history", get(host_history))
        .route("/api/hosts/{name}/history.csv", get(host_history_csv))
        .route("/api/alerts", get(alerts))
        .route("/api/rules", get(rules))
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
        .layer(axum::middleware::map_response(security_headers))
        .with_state(state)
}

async fn security_headers(mut res: Response) -> Response {
    let h = res.headers_mut();
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(
            "default-src 'self'; img-src 'self' data:; frame-ancestors 'none'; base-uri 'none'",
        ),
    );
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    h.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    res
}

fn asset(ct: &'static str, body: &'static str) -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, ct),
            (header::CACHE_CONTROL, "no-cache"),
        ],
        body,
    )
}

async fn index() -> impl IntoResponse {
    asset("text/html; charset=utf-8", INDEX_HTML)
}
async fn app_js() -> impl IntoResponse {
    asset("text/javascript; charset=utf-8", APP_JS)
}
async fn style_css() -> impl IntoResponse {
    asset("text/css; charset=utf-8", STYLE_CSS)
}

#[derive(Debug)]
pub enum ApiError {
    Unauthorized,
    BadRequest(String),
    NotFound,
    TooManyHosts,
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (code, msg) = match self {
            ApiError::Unauthorized => (
                StatusCode::UNAUTHORIZED,
                "invalid or missing token".to_string(),
            ),
            ApiError::BadRequest(m) => (StatusCode::BAD_REQUEST, m),
            ApiError::NotFound => (StatusCode::NOT_FOUND, "not found".to_string()),
            ApiError::TooManyHosts => (
                StatusCode::SERVICE_UNAVAILABLE,
                "host limit reached".to_string(),
            ),
        };
        (code, Json(serde_json::json!({ "error": msg }))).into_response()
    }
}

/// Constant-time byte comparison (length leak only).
pub fn token_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn authorized(state: &AppState, headers: &HeaderMap) -> bool {
    if state.token.is_empty() {
        return true;
    }
    headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .is_some_and(|t| token_eq(t.trim(), &state.token))
}

/// Host names appear in URLs, so keep them boring.
pub fn valid_host_name(n: &str) -> bool {
    !n.is_empty()
        && n.len() <= 64
        && n.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

fn validate(p: &IngestPayload) -> Result<(), ApiError> {
    let bad = |m: &str| Err(ApiError::BadRequest(m.to_string()));
    if !valid_host_name(&p.host.name) {
        return bad("host.name must be 1-64 chars of [A-Za-z0-9._-]");
    }
    let s = &p.snapshot;
    if s.cpu_cores.len() > 1024 || s.disks.len() > 64 || s.temps.len() > 256 || s.procs.len() > 200
    {
        return bad("snapshot lists too long");
    }
    if p.host.os.len() > 256 || p.host.kernel.len() > 256 || p.host.cpu_brand.len() > 256 {
        return bad("host strings too long");
    }
    Ok(())
}

async fn ingest(
    State(st): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<StatusCode, ApiError> {
    // Authenticate before parsing anything from the body.
    if !authorized(&st, &headers) {
        return Err(ApiError::Unauthorized);
    }
    let payload: IngestPayload = serde_json::from_slice(&body)
        .map_err(|e| ApiError::BadRequest(format!("invalid JSON payload: {e}")))?;
    validate(&payload)?;
    let store = st.store.clone();
    // SQLite writes are blocking; keep them off the async workers.
    tokio::task::spawn_blocking(move || store.ingest(payload.host, payload.snapshot))
        .await
        .map_err(|_| ApiError::BadRequest("internal error".into()))?
        .map_err(|e| match e {
            IngestError::TooManyHosts => ApiError::TooManyHosts,
        })?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Serialize)]
struct HostsResponse {
    hosts: Vec<store::HostSummary>,
}

async fn hosts(State(st): State<AppState>) -> Json<HostsResponse> {
    Json(HostsResponse {
        hosts: st.store.summaries(),
    })
}

async fn host_detail(
    State(st): State<AppState>,
    Path(name): Path<String>,
) -> Result<Json<store::HostDetail>, ApiError> {
    st.store.detail(&name).map(Json).ok_or(ApiError::NotFound)
}

#[derive(Deserialize)]
struct HistoryQuery {
    /// Newest N samples to consider (default 300).
    limit: Option<usize>,
    /// Downsample to at most this many points (default 300, max 1000).
    points: Option<usize>,
}

#[derive(Serialize)]
struct HistoryResponse {
    points: Vec<Point>,
    stats: Stats,
}

async fn host_history(
    State(st): State<AppState>,
    Path(name): Path<String>,
    Query(q): Query<HistoryQuery>,
) -> Result<Json<HistoryResponse>, ApiError> {
    let limit = q.limit.unwrap_or(300).clamp(1, st.store.history_capacity());
    let raw = st.store.history(&name, limit).ok_or(ApiError::NotFound)?;
    let stats = summarize(&raw);
    let points = downsample(&raw, q.points.unwrap_or(300).clamp(1, 1000));
    Ok(Json(HistoryResponse { points, stats }))
}

/// `GET /api/hosts/{name}/history.csv` — exports host history as a CSV download.
async fn host_history_csv(
    State(st): State<AppState>,
    Path(name): Path<String>,
    Query(q): Query<HistoryQuery>,
) -> Result<impl IntoResponse, ApiError> {
    if !valid_host_name(&name) {
        return Err(ApiError::BadRequest("invalid host name".into()));
    }
    let limit = q.limit.unwrap_or(300).clamp(1, st.store.history_capacity());
    let points = st.store.history(&name, limit).ok_or(ApiError::NotFound)?;

    let mut csv = String::from("ts_ms,cpu,mem_pct,swap_pct,disk_pct,temp,rx_bps,tx_bps\n");
    for p in &points {
        let temp = p.temp.map_or_else(String::new, |t| t.to_string());
        csv.push_str(&format!(
            "{},{},{},{},{},{},{},{}\n",
            p.ts_ms, p.cpu, p.mem_pct, p.swap_pct, p.disk_pct, temp, p.rx_bps, p.tx_bps
        ));
    }

    let disposition = format!("attachment; filename=\"{}-history.csv\"", name);
    let disposition = HeaderValue::from_str(&disposition)
        .map_err(|_| ApiError::BadRequest("invalid host name".into()))?;

    Ok((
        [
            (
                header::CONTENT_TYPE,
                HeaderValue::from_static("text/csv; charset=utf-8"),
            ),
            (header::CONTENT_DISPOSITION, disposition),
        ],
        csv,
    ))
}

#[derive(Deserialize)]
struct AlertsQuery {
    /// Minimum severity: `warning` (all) or `critical` (critical only).
    severity: Option<String>,
    /// Filter to a single host name.
    host: Option<String>,
}

#[derive(Serialize)]
struct AlertsResponse {
    alerts: Vec<store::HostAlert>,
}

/// `GET /api/alerts` — active alerts, optionally filtered by `severity` and/or `host`.
async fn alerts(
    State(st): State<AppState>,
    Query(q): Query<AlertsQuery>,
) -> Result<Json<AlertsResponse>, ApiError> {
    let min_sev = match q.severity.as_deref() {
        None => Some(Severity::Warning),
        Some("warning") => Some(Severity::Warning),
        Some("critical") => Some(Severity::Critical),
        Some(other) => {
            return Err(ApiError::BadRequest(format!(
                "invalid severity '{other}', expected 'warning' or 'critical'"
            )))
        }
    };
    if let Some(host) = &q.host {
        if !valid_host_name(host) {
            return Err(ApiError::BadRequest("invalid host name".into()));
        }
    }
    let mut alerts = st.store.all_alerts();
    if let Some(sev) = min_sev {
        alerts.retain(|a| match (a.alert.severity, sev) {
            (Severity::Critical, _) => true,
            (Severity::Warning, Severity::Warning) => true,
            (Severity::Warning, Severity::Critical) => false,
        });
    }
    if let Some(host) = &q.host {
        alerts.retain(|a| a.host == *host);
    }
    Ok(Json(AlertsResponse { alerts }))
}

async fn rules(State(st): State<AppState>) -> Json<serde_json::Value> {
    Json(serde_json::json!({ "rules": st.store.rules() }))
}

/// Escapes a string for use as a Prometheus label value (`\`, `"`, newline).
fn prom_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            _ => out.push(c),
        }
    }
    out
}

/// `GET /metrics` — Prometheus text exposition format (no auth, like other read endpoints).
async fn metrics(State(st): State<AppState>) -> impl IntoResponse {
    let summaries = st.store.summaries();
    let mut out = String::new();

    out.push_str("# HELP puls_hosts Total number of known hosts.\n");
    out.push_str("# TYPE puls_hosts gauge\n");
    out.push_str(&format!("puls_hosts {}\n", summaries.len()));

    out.push_str("# HELP puls_host_online Whether the host is online (1) or offline (0).\n");
    out.push_str("# TYPE puls_host_online gauge\n");
    for h in &summaries {
        out.push_str(&format!(
            "puls_host_online{{host=\"{}\"}} {}\n",
            prom_escape(&h.name),
            h.online as u8
        ));
    }

    out.push_str("# HELP puls_cpu_percent CPU usage percentage.\n");
    out.push_str("# TYPE puls_cpu_percent gauge\n");
    for h in &summaries {
        out.push_str(&format!(
            "puls_cpu_percent{{host=\"{}\"}} {}\n",
            prom_escape(&h.name),
            h.cpu
        ));
    }

    out.push_str("# HELP puls_memory_percent Memory usage percentage.\n");
    out.push_str("# TYPE puls_memory_percent gauge\n");
    for h in &summaries {
        out.push_str(&format!(
            "puls_memory_percent{{host=\"{}\"}} {}\n",
            prom_escape(&h.name),
            h.mem_pct
        ));
    }

    out.push_str("# HELP puls_swap_percent Swap usage percentage.\n");
    out.push_str("# TYPE puls_swap_percent gauge\n");
    for h in &summaries {
        out.push_str(&format!(
            "puls_swap_percent{{host=\"{}\"}} {}\n",
            prom_escape(&h.name),
            h.swap_pct
        ));
    }

    out.push_str("# HELP puls_disk_percent Highest disk usage percentage.\n");
    out.push_str("# TYPE puls_disk_percent gauge\n");
    for h in &summaries {
        out.push_str(&format!(
            "puls_disk_percent{{host=\"{}\"}} {}\n",
            prom_escape(&h.name),
            h.disk_pct
        ));
    }

    out.push_str("# HELP puls_temperature_celsius Hottest sensor temperature in Celsius.\n");
    out.push_str("# TYPE puls_temperature_celsius gauge\n");
    for h in &summaries {
        if let Some(t) = h.temp {
            out.push_str(&format!(
                "puls_temperature_celsius{{host=\"{}\"}} {}\n",
                prom_escape(&h.name),
                t
            ));
        }
    }

    out.push_str("# HELP puls_active_alerts Number of active alerts for the host.\n");
    out.push_str("# TYPE puls_active_alerts gauge\n");
    for h in &summaries {
        out.push_str(&format!(
            "puls_active_alerts{{host=\"{}\"}} {}\n",
            prom_escape(&h.name),
            h.alert_count
        ));
    }

    ([(header::CONTENT_TYPE, "text/plain; version=0.0.4")], out)
}

/// True for loopback socket addresses such as `127.0.0.1:8787` or `[::1]:8787`.
pub fn is_loopback_addr(addr: &str) -> bool {
    addr.parse::<std::net::SocketAddr>()
        .is_ok_and(|a| a.ip().is_loopback())
}

/// Demo mode: fills `store` with synthetic history for the fictional fleet and keeps
/// feeding it live samples every `interval`. Touches nothing of the real machine.
pub async fn run_demo_feed(store: Arc<Store>, interval: std::time::Duration, backfill: usize) {
    let now = store::now_ms();
    let hosts = puls_core::demo::fleet(now);
    let step = interval.as_millis() as u64;
    for i in (1..=backfill as u64).rev() {
        for h in &hosts {
            let _ = store.ingest(h.info(), h.snapshot(now.saturating_sub(i * step)));
        }
    }
    let mut tick = tokio::time::interval(interval);
    loop {
        tick.tick().await;
        let ts = store::now_ms();
        for h in &hosts {
            let _ = store.ingest(h.info(), h.snapshot(ts));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_comparison() {
        assert!(token_eq("abc", "abc"));
        assert!(!token_eq("abc", "abd"));
        assert!(!token_eq("abc", "abcd"));
        assert!(!token_eq("", "a"));
    }

    #[test]
    fn host_name_validation() {
        assert!(valid_host_name("my-host_1.local"));
        assert!(!valid_host_name(""));
        assert!(!valid_host_name("a/b"));
        assert!(!valid_host_name("a b"));
        assert!(!valid_host_name("<script>"));
        assert!(!valid_host_name(&"x".repeat(65)));
    }

    #[test]
    fn loopback_detection() {
        assert!(is_loopback_addr("127.0.0.1:8787"));
        assert!(is_loopback_addr("[::1]:80"));
        assert!(!is_loopback_addr("0.0.0.0:8787"));
        assert!(!is_loopback_addr("192.168.1.2:80"));
        assert!(!is_loopback_addr("not an address"));
    }
}
