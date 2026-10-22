//! Scripted in-process HTTPS popeye stub (Phase 126.1, D-11).
//!
//! Drives the REAL [`crate::agent_key::AgentKeyClient`] over real TLS. Unlike the
//! one-shot precedent in `reverse.rs`, this stub loop-accepts forever.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use tokio::net::TcpListener;

/// Constant agent key returned in [`StubMode::Sentinel`] so tests can scan for it.
pub const SENTINEL_AGENT_KEY: &str = "nono-test-sentinel-agent-key-0001";
/// User key tests send; must only ever appear in the Authorization header.
pub const SENTINEL_USER_KEY: &str = "nono-test-sentinel-user-key-0001";

/// Scripted behaviours.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StubMode {
    /// Valid agent key.
    Normal,
    /// Valid response with the constant [`SENTINEL_AGENT_KEY`].
    Sentinel,
    /// Exchange answers HTTP 500.
    Http500,
    /// `principal_type` is `user`.
    UserTypeKey,
    /// Response `agent_id` differs from the request.
    MismatchedAgentId,
    /// Response `purpose` differs from the request.
    MismatchedPurpose,
    /// `on_behalf_of` is empty.
    EmptyOnBehalfOf,
    /// `on_behalf_of` is agent-shaped.
    AgentOnBehalfOf,
    /// `expires_at` is five seconds from now.
    ShortTtl,
    /// Revoke answers HTTP 500 (exchange normal).
    RevokeFails,
    /// Accept the request and never respond.
    Timeout,
    /// Exchange answers 302.
    Redirect,
}

/// One request as seen by the stub.
#[derive(Debug, Clone)]
pub struct RecordedRequest {
    /// HTTP method.
    pub method: String,
    /// Request path.
    pub path: String,
    /// Raw Authorization header value (empty if absent).
    pub authorization: String,
    /// Parsed JSON body (`Null` when empty/non-JSON).
    pub body: serde_json::Value,
}

struct State {
    mode: Mutex<StubMode>,
    requests: Mutex<Vec<RecordedRequest>>,
    exchange: AtomicUsize,
    revoke: AtomicUsize,
}

/// Handle to a running stub.
pub struct PopeyeStub {
    /// `https://127.0.0.1:<port>`.
    pub base_url: String,
    /// Self-signed server certificate (trust via `with_extra_root`).
    pub cert_der: rustls::pki_types::CertificateDer<'static>,
    state: Arc<State>,
}

fn rfc3339_utc(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    // Howard Hinnant civil-from-days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn json_resp(status: u16, v: serde_json::Value) -> hyper::Response<Full<Bytes>> {
    hyper::Response::builder()
        .status(status)
        .header("content-type", "application/json")
        .body(Full::new(Bytes::from(v.to_string())))
        .unwrap()
}

fn empty_resp(status: u16) -> hyper::Response<Full<Bytes>> {
    hyper::Response::builder()
        .status(status)
        .body(Full::new(Bytes::new()))
        .unwrap()
}

async fn handle(
    state: Arc<State>,
    req: hyper::Request<hyper::body::Incoming>,
) -> Result<hyper::Response<Full<Bytes>>, std::convert::Infallible> {
    let method = req.method().to_string();
    let path = req.uri().path().to_string();
    let authorization = req
        .headers()
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let bytes = req
        .into_body()
        .collect()
        .await
        .map(|b| b.to_bytes())
        .unwrap_or_default();
    let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
    state.requests.lock().unwrap().push(RecordedRequest {
        method: method.clone(),
        path: path.clone(),
        authorization,
        body: body.clone(),
    });
    let mode = *state.mode.lock().unwrap();

    if method == "DELETE" {
        state.revoke.fetch_add(1, Ordering::SeqCst);
        return match mode {
            StubMode::RevokeFails => Ok(empty_resp(500)),
            StubMode::Timeout => std::future::pending().await,
            _ => Ok(empty_resp(204)),
        };
    }

    let n = state.exchange.fetch_add(1, Ordering::SeqCst) + 1;
    let agent_id = body["agent_id"].as_str().unwrap_or("").to_string();
    let purpose = body["purpose"].as_str().unwrap_or("").to_string();
    let mut resp = serde_json::json!({
        "key": format!("nono-test-agent-key-{n:04}"),
        "key_id": format!("0190f3a0-1b2c-7d4e-8f50-{n:012x}"),
        "expires_at": rfc3339_utc(now_secs() + 3600),
        "agent_id": agent_id,
        "purpose": purpose,
        "on_behalf_of": "user:alice",
        "principal_type": "agent",
    });
    match mode {
        StubMode::Normal | StubMode::RevokeFails => {}
        StubMode::Sentinel => resp["key"] = SENTINEL_AGENT_KEY.into(),
        StubMode::Http500 => return Ok(empty_resp(500)),
        StubMode::UserTypeKey => resp["principal_type"] = "user".into(),
        StubMode::MismatchedAgentId => resp["agent_id"] = "someone-else".into(),
        StubMode::MismatchedPurpose => resp["purpose"] = "other-purpose".into(),
        StubMode::EmptyOnBehalfOf => resp["on_behalf_of"] = "".into(),
        StubMode::AgentOnBehalfOf => resp["on_behalf_of"] = format!("agent:{agent_id}").into(),
        StubMode::ShortTtl => resp["expires_at"] = rfc3339_utc(now_secs() + 5).into(),
        StubMode::Timeout => return std::future::pending().await,
        StubMode::Redirect => {
            return Ok(hyper::Response::builder()
                .status(302)
                .header("location", "https://evil.invalid/steal")
                .body(Full::new(Bytes::new()))
                .unwrap())
        }
    }
    Ok(json_resp(200, resp))
}

impl PopeyeStub {
    /// Start a stub on an ephemeral loopback port. Must run inside a tokio runtime.
    pub async fn spawn(mode: StubMode) -> Self {
        let key_pair = rcgen::KeyPair::generate().expect("rcgen key generation");
        let params = rcgen::CertificateParams::new(vec!["127.0.0.1".to_string()])
            .expect("rcgen params for IP SAN");
        let cert = params
            .self_signed(&key_pair)
            .expect("rcgen self-signed cert");
        let cert_der = cert.der().clone();
        let key_der = rustls::pki_types::PrivateKeyDer::Pkcs8(
            rustls::pki_types::PrivatePkcs8KeyDer::from(key_pair.serialize_der()),
        );
        let server_config = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert_der.clone()], key_der)
        .expect("stub server config");
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(server_config));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let state = Arc::new(State {
            mode: Mutex::new(mode),
            requests: Mutex::new(Vec::new()),
            exchange: AtomicUsize::new(0),
            revoke: AtomicUsize::new(0),
        });
        let st = state.clone();
        tokio::spawn(async move {
            loop {
                let Ok((tcp, _)) = listener.accept().await else {
                    continue;
                };
                let acceptor = acceptor.clone();
                let st = st.clone();
                tokio::spawn(async move {
                    let Ok(tls) = acceptor.accept(tcp).await else {
                        return;
                    };
                    let svc = service_fn(move |r| handle(st.clone(), r));
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(TokioIo::new(tls), svc)
                        .await;
                });
            }
        });
        Self {
            base_url: format!("https://127.0.0.1:{port}"),
            cert_der,
            state,
        }
    }

    /// Number of exchange (mint) requests received.
    pub fn exchange_calls(&self) -> usize {
        self.state.exchange.load(Ordering::SeqCst)
    }

    /// Number of revoke requests received.
    pub fn revoke_calls(&self) -> usize {
        self.state.revoke.load(Ordering::SeqCst)
    }

    /// All requests in arrival order.
    pub fn recorded_requests(&self) -> Vec<RecordedRequest> {
        self.state.requests.lock().unwrap().clone()
    }

    /// Change the scripted behaviour.
    pub fn set_mode(&self, mode: StubMode) {
        *self.state.mode.lock().unwrap() = mode;
    }
}

#[cfg(test)]
mod tests {
    use super::rfc3339_utc;

    #[test]
    fn rfc3339_known_values() {
        assert_eq!(rfc3339_utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(rfc3339_utc(1_709_210_096), "2024-02-29T12:34:56Z");
    }
}
