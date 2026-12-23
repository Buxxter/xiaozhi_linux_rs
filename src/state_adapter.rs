//! State adapter: forwards dialog state to `marusia-d` over its REST API.
//!
//! The adapter is a passive consumer of `CoreController::subscribe()`. It
//! never blocks the controller or the audio path: it runs in its own `tokio`
//! task, coalesces pending events, skips repeats of the last state and logs
//! errors (throttled). When `marusia_d.url` is empty the adapter is disabled
//! and no HTTP client or task is created.

use crate::config::MarusiaDConfig;
use crate::state_machine::SystemState;
use serde::Serialize;
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, watch};

/// Full HTTP requests are logged at most once per this interval; the rest go
/// to `debug` so a stopped `marusia-d` does not flood the log.
const ERROR_LOG_INTERVAL: Duration = Duration::from_secs(5);

/// REST representation of a client state (`marusia-d` `POST /state`).
pub fn state_to_marusia(state: SystemState) -> &'static str {
    match state {
        SystemState::Idle => "idle",
        SystemState::Listening => "listening",
        SystemState::Processing => "thinking",
        SystemState::Speaking => "speaking",
        // `marusia-d` has no error scene; fall back to idle so the ring is
        // not left in a dialog scene.
        SystemState::NetworkError => "idle",
    }
}

/// The adapter is disabled when the URL is empty (or whitespace only).
pub fn is_enabled(config: &MarusiaDConfig) -> bool {
    !config.url.trim().is_empty()
}

#[derive(Serialize)]
struct StateRequest<'a> {
    state: &'a str,
    owner: &'a str,
}

/// State reporter: holds the base URL, owner and an HTTP client with a hard
/// timeout. `push` never returns an error; failures only reach the log.
pub struct StateAdapter {
    url: String,
    owner: String,
    client: reqwest::Client,
    last_state: Option<&'static str>,
    last_error_at: Option<Instant>,
}

impl StateAdapter {
    pub fn new(config: &MarusiaDConfig) -> anyhow::Result<Self> {
        let url = config.url.trim().trim_end_matches('/').to_string();
        if url.is_empty() {
            anyhow::bail!("marusia_d.url is empty");
        }
        let timeout_ms = config.timeout_ms.max(1);
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_millis(timeout_ms))
            .timeout(Duration::from_millis(timeout_ms))
            .build()?;
        Ok(Self {
            url,
            owner: config.owner.trim().to_string(),
            client,
            last_state: None,
            last_error_at: None,
        })
    }

    /// Send the state unless it equals the last state we tried to send.
    /// The last-state marker is updated before the request, so a failing or
    /// hanging `marusia-d` cannot turn repeated events into a request storm;
    /// a state change is always sent.
    pub async fn push(&mut self, state: SystemState) {
        let mapped = state_to_marusia(state);
        if self.last_state == Some(mapped) {
            return;
        }
        self.last_state = Some(mapped);
        let endpoint = format!("{}/state", self.url);
        let result = {
            let body = StateRequest {
                state: mapped,
                owner: &self.owner,
            };
            self.client.post(&endpoint).json(&body).send().await
        };
        match result {
            Ok(resp) if resp.status().is_success() => {
                self.last_error_at = None;
                log::info!("[state-adapter] state sent: {}", mapped);
            }
            Ok(resp) if resp.status().as_u16() == 409 => {
                self.log_error(format!(
                    "state '{}' rejected: another owner holds the scene (409)",
                    mapped
                ));
            }
            Ok(resp) => {
                self.log_error(format!(
                    "state '{}' failed with HTTP {}",
                    mapped,
                    resp.status()
                ));
            }
            Err(e) => {
                self.log_error(format!("state '{}' request failed: {}", mapped, e));
            }
        }
    }

    /// Best-effort `idle` on shutdown: always tries, regardless of dedupe.
    pub async fn send_idle(&mut self) {
        self.last_state = None;
        self.push(SystemState::Idle).await;
    }

    fn log_error(&mut self, message: String) {
        let now = Instant::now();
        let quiet = self
            .last_error_at
            .map(|t| now.duration_since(t) < ERROR_LOG_INTERVAL)
            .unwrap_or(false);
        self.last_error_at = Some(now);
        if quiet {
            log::debug!("[state-adapter] {}", message);
        } else {
            log::warn!("[state-adapter] {}", message);
        }
    }
}

/// Background task: subscribe to controller state broadcasts and forward
/// them. Pending events are coalesced — after a slow request only the latest
/// state is sent; repeats of the last sent state are skipped.
pub async fn run(
    config: MarusiaDConfig,
    mut rx: broadcast::Receiver<SystemState>,
    mut shutdown: watch::Receiver<bool>,
) {
    if !is_enabled(&config) {
        return;
    }
    let mut adapter = match StateAdapter::new(&config) {
        Ok(a) => a,
        Err(e) => {
            log::error!("[state-adapter] disabled: {}", e);
            return;
        }
    };
    // Clear a scene left by a previous run if it has not expired yet.
    adapter.send_idle().await;
    loop {
        tokio::select! {
            res = rx.recv() => match res {
                Ok(state) => {
                    let mut latest = state;
                    while let Ok(s) = rx.try_recv() {
                        latest = s;
                    }
                    adapter.push(latest).await;
                }
                Err(broadcast::error::RecvError::Lagged(n)) => {
                    log::warn!("[state-adapter] skipped {} state events (subscriber lagged)", n);
                }
                Err(broadcast::error::RecvError::Closed) => break,
            },
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow() {
                    adapter.send_idle().await;
                    break;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio::sync::mpsc;

    fn cfg(url: String, timeout_ms: u64) -> MarusiaDConfig {
        MarusiaDConfig {
            url,
            owner: "xiaozhi".to_string(),
            timeout_ms,
        }
    }

    fn find_subslice(hay: &[u8], needle: &[u8]) -> Option<usize> {
        hay.windows(needle.len()).position(|w| w == needle)
    }

    async fn read_http_body(sock: &mut tokio::net::TcpStream) -> String {
        let mut buf = Vec::new();
        let mut tmp = [0u8; 1024];
        loop {
            let n = sock.read(&mut tmp).await.unwrap_or(0);
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&tmp[..n]);
            if let Some(pos) = find_subslice(&buf, b"\r\n\r\n") {
                let headers = String::from_utf8_lossy(&buf[..pos]).to_string();
                let content_len = headers
                    .lines()
                    .find_map(|l| {
                        let (k, v) = l.split_once(':')?;
                        if k.eq_ignore_ascii_case("content-length") {
                            v.trim().parse::<usize>().ok()
                        } else {
                            None
                        }
                    })
                    .unwrap_or(0);
                while buf.len() < pos + 4 + content_len {
                    let n = sock.read(&mut tmp).await.unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                }
                return String::from_utf8_lossy(&buf[pos + 4..]).to_string();
            }
        }
        String::new()
    }

    /// Tiny HTTP stub: records request bodies and replies with `status`
    /// after `delay_ms`.
    async fn start_stub(
        status: &'static str,
        delay_ms: u64,
    ) -> (String, mpsc::UnboundedReceiver<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (tx, rx) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let tx = tx.clone();
                tokio::spawn(async move {
                    let body = read_http_body(&mut sock).await;
                    let _ = tx.send(body);
                    if delay_ms > 0 {
                        tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                    }
                    let resp = format!(
                        "HTTP/1.1 {} X\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        status
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                });
            }
        });
        (format!("http://{}", addr), rx)
    }

    #[test]
    fn mapping_matches_rest_contract() {
        assert_eq!(state_to_marusia(SystemState::Idle), "idle");
        assert_eq!(state_to_marusia(SystemState::Listening), "listening");
        assert_eq!(state_to_marusia(SystemState::Processing), "thinking");
        assert_eq!(state_to_marusia(SystemState::Speaking), "speaking");
        assert_eq!(state_to_marusia(SystemState::NetworkError), "idle");
    }

    #[test]
    fn empty_url_disables_adapter() {
        assert!(!is_enabled(&cfg(String::new(), 1000)));
        assert!(!is_enabled(&cfg("   ".to_string(), 1000)));
        assert!(is_enabled(&cfg("http://localhost:6060".to_string(), 1000)));
    }

    #[tokio::test]
    async fn sends_payload_and_skips_repeats() {
        let (url, mut rx) = start_stub("200 OK", 0).await;
        let mut adapter = StateAdapter::new(&cfg(url, 1000)).unwrap();

        adapter.push(SystemState::Listening).await;
        let body = rx.recv().await.unwrap();
        let json: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(json["state"], "listening");
        assert_eq!(json["owner"], "xiaozhi");
        assert!(json.get("ttl_ms").is_none(), "server TTL must be used");

        // Repeat of the same state: no request.
        adapter.push(SystemState::Listening).await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(rx.try_recv().is_err());

        adapter.push(SystemState::Speaking).await;
        let body = rx.recv().await.unwrap();
        let json: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(json["state"], "speaking");

        adapter.send_idle().await;
        let body = rx.recv().await.unwrap();
        let json: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(json["state"], "idle");
    }

    #[tokio::test]
    async fn conflict_409_does_not_stop_next_state() {
        let (url, mut rx) = start_stub("409 Conflict", 0).await;
        let mut adapter = StateAdapter::new(&cfg(url, 1000)).unwrap();

        adapter.push(SystemState::Listening).await;
        assert!(rx.recv().await.is_some());
        adapter.push(SystemState::Listening).await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(rx.try_recv().is_err());

        adapter.push(SystemState::Speaking).await;
        let body = rx.recv().await.unwrap();
        let json: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(json["state"], "speaking");
    }

    #[tokio::test]
    async fn slow_server_is_bounded_by_timeout() {
        let (url, mut rx) = start_stub("200 OK", 500).await;
        let mut adapter = StateAdapter::new(&cfg(url, 100)).unwrap();

        let started = Instant::now();
        adapter.push(SystemState::Listening).await;
        let elapsed = started.elapsed();
        assert!(elapsed < Duration::from_millis(400), "push took {:?}", elapsed);
        assert!(rx.recv().await.is_some());
    }

    #[tokio::test]
    async fn run_sends_idle_on_shutdown() {
        let (url, mut rx) = start_stub("200 OK", 0).await;
        let (state_tx, state_rx) = broadcast::channel(8);
        let (shutdown_tx, shutdown_rx) = watch::channel(false);

        let task = tokio::spawn(run(cfg(url, 1000), state_rx, shutdown_rx));

        // Initial idle from the adapter start-up.
        let body = rx.recv().await.unwrap();
        assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["state"], "idle");

        state_tx.send(SystemState::Listening).unwrap();
        let body = rx.recv().await.unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&body).unwrap()["state"],
            "listening"
        );

        let _ = shutdown_tx.send(true);
        let body = rx.recv().await.unwrap();
        assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["state"], "idle");
        tokio::time::timeout(Duration::from_secs(1), task)
            .await
            .unwrap()
            .unwrap();
    }
}
