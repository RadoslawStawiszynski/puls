//! `puls-agent`: samples this machine and pushes JSON to a Puls server.

use anyhow::{Context, Result};
use puls_core::config::AgentConfig;
use puls_core::model::IngestPayload;
use puls_core::Collector;
use std::future::Future;
use std::time::Duration;

/// Server accepts `[A-Za-z0-9._-]{1,64}`; map everything else to `-`.
pub fn sanitize_host_name(raw: &str) -> String {
    let s: String = raw
        .chars()
        .take(64)
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '-'
            }
        })
        .collect();
    if s.is_empty() {
        "unknown".into()
    } else {
        s
    }
}

/// `http://host:port/` + `/api/ingest` without doubled slashes.
pub fn ingest_url(server_url: &str) -> String {
    format!("{}/api/ingest", server_url.trim_end_matches('/'))
}

/// Exponential backoff: `interval * 2^failures`, clamped to `[interval, 60s]`.
///
/// For `failures == 0` returns `interval` unchanged. Overflow-safe for any `u32` input.
pub fn backoff_delay(failures: u32, interval: Duration) -> Duration {
    if failures == 0 {
        return interval;
    }
    let cap = Duration::from_secs(60);
    let shift = failures.min(63);
    let multiplier: u64 = 1u64 << shift;
    let total_nanos = interval.as_secs() * 1_000_000_000 + interval.subsec_nanos() as u64;
    let result_nanos = total_nanos.saturating_mul(multiplier);
    Duration::from_nanos(result_nanos).min(cap).max(interval)
}

/// Sends one payload. Returns an error on transport failure or non-2xx status.
pub async fn push(
    client: &reqwest::Client,
    url: &str,
    token: &str,
    payload: &IngestPayload,
) -> Result<()> {
    let mut req = client.post(url).json(payload);
    if !token.is_empty() {
        req = req.bearer_auth(token);
    }
    let resp = req.send().await.with_context(|| format!("POST {url}"))?;
    let status = resp.status();
    if !status.is_success() {
        anyhow::bail!("server answered {status}");
    }
    Ok(())
}

/// Runs the sampling loop until `stop` resolves, or after `count` successful or
/// failed attempts when `count` is `Some`. Returns the number of samples delivered.
///
/// Delivery failures are logged (once per outage) and never abort the loop:
/// the agent keeps trying so it recovers when the server comes back.
pub async fn run(
    cfg: AgentConfig,
    count: Option<u64>,
    stop: impl Future<Output = ()>,
) -> Result<u64> {
    let mut collector = Collector::new(cfg.top_processes)?;
    collector.set_exclude_mounts(cfg.exclude_mounts.clone());
    let host = {
        let mut h = collector.host_info(cfg.host_name.as_deref());
        h.name = sanitize_host_name(&h.name);
        h
    };
    let url = ingest_url(&cfg.server_url);
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .user_agent(concat!("puls-agent/", env!("CARGO_PKG_VERSION")))
        .build()?;
    let base_interval = Duration::from_secs(cfg.interval_secs.max(1));
    let mut tick = tokio::time::interval(base_interval);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    tokio::pin!(stop);

    tracing::info!(
        "reporting as '{}' to {url} every {}s",
        host.name,
        cfg.interval_secs.max(1)
    );
    let (mut delivered, mut attempts, mut failing) = (0u64, 0u64, false);
    let mut consecutive_failures: u32 = 0;
    loop {
        if consecutive_failures > 0 {
            let delay = backoff_delay(consecutive_failures, base_interval);
            tokio::select! {
                _ = &mut stop => break,
                _ = tokio::time::sleep(delay) => {}
            }
        } else {
            tokio::select! {
                _ = &mut stop => break,
                _ = tick.tick() => {}
            }
        }
        let payload = IngestPayload {
            host: host.clone(),
            snapshot: collector.sample(),
        };
        attempts += 1;
        match push(&client, &url, &cfg.token, &payload).await {
            Ok(()) => {
                delivered += 1;
                consecutive_failures = 0;
                if failing {
                    tracing::info!("server reachable again");
                    failing = false;
                }
            }
            Err(e) => {
                consecutive_failures = consecutive_failures.saturating_add(1);
                if !failing {
                    tracing::warn!("delivery failed: {e:#} (will keep retrying)");
                    failing = true;
                }
            }
        }
        if count.is_some_and(|c| attempts >= c) {
            break;
        }
    }
    Ok(delivered)
}

/// Demo mode: pushes synthetic samples for the fictional fleet (never reads this
/// machine). Same delivery rules as [`run`]; returns the number of delivered samples.
pub async fn run_demo(
    cfg: AgentConfig,
    count: Option<u64>,
    stop: impl Future<Output = ()>,
) -> Result<u64> {
    let hosts = puls_core::demo::fleet(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0),
    );
    let url = ingest_url(&cfg.server_url);
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .user_agent(concat!("puls-agent/", env!("CARGO_PKG_VERSION")))
        .build()?;
    let mut tick = tokio::time::interval(Duration::from_secs(cfg.interval_secs.max(1)));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    tokio::pin!(stop);
    tracing::info!("demo mode: reporting fictional hosts to {url}");
    let (mut delivered, mut attempts) = (0u64, 0u64);
    loop {
        tokio::select! {
            _ = &mut stop => break,
            _ = tick.tick() => {}
        }
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        attempts += 1;
        for h in &hosts {
            let payload = IngestPayload {
                host: h.info(),
                snapshot: h.snapshot(ts),
            };
            match push(&client, &url, &cfg.token, &payload).await {
                Ok(()) => delivered += 1,
                Err(e) => tracing::warn!("delivery failed: {e:#}"),
            }
        }
        if count.is_some_and(|c| attempts >= c) {
            break;
        }
    }
    Ok(delivered)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_name_sanitized() {
        assert_eq!(sanitize_host_name("my host/é"), "my-host--");
        assert_eq!(sanitize_host_name("ok-1.local"), "ok-1.local");
        assert_eq!(sanitize_host_name(""), "unknown");
        assert_eq!(sanitize_host_name(&"a".repeat(100)).len(), 64);
    }

    #[test]
    fn url_joining() {
        assert_eq!(ingest_url("http://h:1/"), "http://h:1/api/ingest");
        assert_eq!(ingest_url("http://h:1"), "http://h:1/api/ingest");
    }

    #[test]
    fn backoff_grows_and_caps() {
        let interval = Duration::from_secs(2);
        assert_eq!(backoff_delay(0, interval), Duration::from_secs(2));
        assert_eq!(backoff_delay(1, interval), Duration::from_secs(4));
        assert_eq!(backoff_delay(2, interval), Duration::from_secs(8));
        assert_eq!(backoff_delay(3, interval), Duration::from_secs(16));
        assert_eq!(backoff_delay(10, interval), Duration::from_secs(60));
        assert_eq!(backoff_delay(u32::MAX, interval), Duration::from_secs(60));
    }
}
