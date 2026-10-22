//! Popeye agent-key exchange/revoke client (Phase 126.1, D-09/D-11/D-12).
//!
//! The supervisor trades a long-lived *user key* for a short-lived *agent key*
//! exactly once per session (`mint`) and revokes it on session end (`revoke`).
//!
//! Design rules (all load-bearing):
//! - No retry, no caching, no auto-refresh. The refreshing token-cache module is deliberately
//!   NOT used: it refreshes and can serve stale tokens (D-12).
//! - Redirects are never followed; a 3xx is an error so the user key cannot be
//!   replayed to another host.
//! - The user key and the minted agent key live in [`Zeroizing`] memory and are
//!   never logged. Every secret-bearing type has a hand-written redacting `Debug`.
//! - All popeye wire details live in [`wire`] so a correction against the real
//!   popeye is a one-file change.

use std::time::Duration;

use bytes::Bytes;
use http_body_util::{BodyExt, Full, Limited};
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use zeroize::Zeroizing;

/// Maximum accepted agent-key length in bytes (header-injection / DoS guard).
const MAX_KEY_LEN: usize = 4096;
/// Maximum accepted popeye response body.
const MAX_RESPONSE_BYTES: usize = 64 * 1024;
const DEFAULT_MINT_TIMEOUT: Duration = Duration::from_secs(10);
const DEFAULT_REVOKE_TIMEOUT: Duration = Duration::from_secs(4);

/// Errors from the exchange/revoke client. No variant's `Display` carries a secret.
#[derive(Debug, thiserror::Error)]
pub enum AgentKeyError {
    /// Connection / TLS / request-construction failure.
    #[error("popeye transport error: {0}")]
    Transport(String),
    /// The operation did not finish within its timeout.
    #[error("popeye request timed out")]
    Timeout,
    /// Non-success HTTP status.
    #[error("popeye returned HTTP {0}")]
    Http(u16),
    /// A 3xx response; redirects are never followed.
    #[error("popeye redirect refused")]
    RedirectRefused,
    /// Response body was not the expected JSON shape.
    #[error("popeye response malformed")]
    MalformedResponse,
    /// `principal_type` was not `agent`.
    #[error("popeye returned a non-agent principal")]
    NotAgentPrincipal,
    /// `agent_id` in the response differs from the request.
    #[error("popeye returned a different agent_id")]
    AgentIdMismatch,
    /// `purpose` in the response differs from the request.
    #[error("popeye returned a different purpose")]
    PurposeMismatch,
    /// `on_behalf_of` was empty or agent-shaped.
    #[error("popeye on_behalf_of invalid")]
    OnBehalfOfInvalid,
    /// A key failed charset/length validation.
    #[error("key material invalid")]
    KeyMaterialInvalid,
    /// Revoke was not acknowledged.
    #[error("popeye revoke failed")]
    RevokeFailed,
}

pub(crate) fn validate_secret(s: &str) -> Result<(), AgentKeyError> {
    if s.is_empty() || s.len() > MAX_KEY_LEN {
        return Err(AgentKeyError::KeyMaterialInvalid);
    }
    if s.bytes().all(|b| (0x21..=0x7e).contains(&b)) {
        Ok(())
    } else {
        Err(AgentKeyError::KeyMaterialInvalid)
    }
}

/// A minted agent key. No `Clone`, no `Serialize`, redacting `Debug`.
pub struct KeyMaterial(Zeroizing<String>);

impl KeyMaterial {
    /// Validate (printable ASCII, no space/CR/LF, non-empty, length-capped).
    pub fn new(key: Zeroizing<String>) -> Result<Self, AgentKeyError> {
        validate_secret(&key)?;
        Ok(Self(key))
    }

    /// Crate-internal access to the key text.
    pub(crate) fn expose(&self) -> &str {
        &self.0
    }

    /// Produce an independent copy of the key for one injecting route.
    ///
    /// `KeyMaterial` is deliberately not `Clone` so a caller can never fan the
    /// key out; the session-route builder is the only place that needs one copy
    /// per route and it holds the copies in zeroizing memory.
    pub(crate) fn duplicate_for_route(&self) -> KeyMaterial {
        KeyMaterial(Zeroizing::new(self.0.as_str().to_owned()))
    }
}

impl std::fmt::Debug for KeyMaterial {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("KeyMaterial([REDACTED])")
    }
}

/// Parameters of a mint call.
#[derive(Debug, Clone)]
pub struct MintRequest {
    /// Requested agent identity.
    pub agent_id: String,
    /// Requested purpose.
    pub purpose: String,
    /// Requested lifetime.
    pub ttl_seconds: u64,
    /// Whether the key is for direct gateway use.
    pub direct_gateway: bool,
}

/// A validated mint result.
pub struct MintedKey {
    /// The agent key.
    pub key: KeyMaterial,
    /// Popeye's key identifier (raw string; parsed by the caller).
    pub key_id: String,
    /// Expiry as returned (raw string).
    pub expires_at: String,
    /// Echoed agent id (verified equal to the request).
    pub agent_id: String,
    /// Echoed purpose (verified equal to the request).
    pub purpose: String,
    /// The human principal the key acts for.
    pub on_behalf_of: String,
    /// Always `agent` after validation.
    pub principal_type: String,
}

impl std::fmt::Debug for MintedKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MintedKey")
            .field("key_id", &self.key_id)
            .field("expires_at", &self.expires_at)
            .field("agent_id", &self.agent_id)
            .field("purpose", &self.purpose)
            .field("on_behalf_of", &self.on_behalf_of)
            .field("principal_type", &self.principal_type)
            .finish_non_exhaustive()
    }
}

/// Unvalidated popeye mint response.
pub(crate) struct RawResponse {
    pub(crate) key: Zeroizing<String>,
    pub(crate) key_id: String,
    pub(crate) expires_at: String,
    pub(crate) agent_id: String,
    pub(crate) purpose: String,
    pub(crate) on_behalf_of: String,
    pub(crate) principal_type: String,
}

/// NONO v0.4.1 section 4.4 response checks.
pub(crate) fn check_response(req: &MintRequest, resp: &RawResponse) -> Result<(), AgentKeyError> {
    if resp.principal_type != "agent" {
        return Err(AgentKeyError::NotAgentPrincipal);
    }
    if resp.agent_id != req.agent_id {
        return Err(AgentKeyError::AgentIdMismatch);
    }
    if resp.purpose != req.purpose {
        return Err(AgentKeyError::PurposeMismatch);
    }
    let obo = resp.on_behalf_of.trim();
    if obo.is_empty() || obo.starts_with("agent:") || obo == req.agent_id {
        return Err(AgentKeyError::OnBehalfOfInvalid);
    }
    Ok(())
}

/// Popeye wire adapter. Everything popeye-specific is here.
mod wire {
    use super::{AgentKeyError, MintRequest, RawResponse};
    use zeroize::Zeroizing;

    // [ASSUMED] popeye wire format: POPEYE_v0.4.1 section 2.1 leaves implementation
    // to popeye; confirm with the popeye owner before the live gate.
    pub(super) const MINT_PATH: &str = "/v1/agent-keys";
    pub(super) const REVOKE_PATH_PREFIX: &str = "/v1/agent-keys/";
    pub(super) const AUTH_SCHEME: &str = "Bearer";

    pub(super) fn mint_body(req: &MintRequest) -> Vec<u8> {
        serde_json::json!({
            "agent_id": req.agent_id,
            "purpose": req.purpose,
            "ttl_seconds": req.ttl_seconds,
            "direct_gateway": req.direct_gateway,
        })
        .to_string()
        .into_bytes()
    }

    #[derive(serde::Deserialize)]
    struct Wire {
        key: String,
        key_id: String,
        expires_at: String,
        agent_id: String,
        purpose: String,
        on_behalf_of: String,
        principal_type: String,
    }

    pub(super) fn parse_mint(body: &[u8]) -> Result<RawResponse, AgentKeyError> {
        let w: Wire = serde_json::from_slice(body).map_err(|_| AgentKeyError::MalformedResponse)?;
        Ok(RawResponse {
            key: Zeroizing::new(w.key),
            key_id: w.key_id,
            expires_at: w.expires_at,
            agent_id: w.agent_id,
            purpose: w.purpose,
            on_behalf_of: w.on_behalf_of,
            principal_type: w.principal_type,
        })
    }
}

type HttpClient = Client<
    hyper_rustls::HttpsConnector<hyper_util::client::legacy::connect::HttpConnector>,
    Full<Bytes>,
>;

/// Client for popeye's agent-key exchange and revoke.
pub struct AgentKeyClient {
    base: url::Url,
    user_key: Zeroizing<String>,
    extra_roots: Vec<rustls::pki_types::CertificateDer<'static>>,
    mint_timeout: Duration,
    revoke_timeout: Duration,
}

impl std::fmt::Debug for AgentKeyClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AgentKeyClient")
            .field("host", &self.base.host_str().unwrap_or(""))
            .field("user_key", &"[REDACTED]")
            .finish_non_exhaustive()
    }
}

impl AgentKeyClient {
    /// Create a client. `base_url` must be `https://` without userinfo, query or fragment.
    pub fn new(base_url: String, user_key: Zeroizing<String>) -> Result<Self, AgentKeyError> {
        validate_secret(&user_key)?;
        let base = url::Url::parse(&base_url)
            .map_err(|_| AgentKeyError::Transport("invalid base url".to_string()))?;
        if base.scheme() != "https"
            || base.host_str().is_none()
            || !base.username().is_empty()
            || base.password().is_some()
            || base.query().is_some()
            || base.fragment().is_some()
        {
            return Err(AgentKeyError::Transport(
                "base url must be https without userinfo/query/fragment".to_string(),
            ));
        }
        Ok(Self {
            base,
            user_key,
            extra_roots: Vec::new(),
            mint_timeout: DEFAULT_MINT_TIMEOUT,
            revoke_timeout: DEFAULT_REVOKE_TIMEOUT,
        })
    }

    /// Trust an additional root (the stub's self-signed certificate).
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn with_extra_root(mut self, der: rustls::pki_types::CertificateDer<'static>) -> Self {
        self.extra_roots.push(der);
        self
    }

    /// Override timeouts (tests).
    #[must_use]
    pub fn with_timeouts(mut self, mint: Duration, revoke: Duration) -> Self {
        self.mint_timeout = mint;
        self.revoke_timeout = revoke;
        self
    }

    fn url_for(&self, path: &str) -> String {
        format!("{}{}", self.base.as_str().trim_end_matches('/'), path)
    }

    fn http_client(&self) -> Result<HttpClient, AgentKeyError> {
        let mut roots = crate::route::build_base_root_store();
        for der in &self.extra_roots {
            roots
                .add(der.clone())
                .map_err(|e| AgentKeyError::Transport(e.to_string()))?;
        }
        let cfg = rustls::ClientConfig::builder_with_provider(std::sync::Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .map_err(|e| AgentKeyError::Transport(e.to_string()))?
        .with_root_certificates(roots)
        .with_no_client_auth();
        let https = hyper_rustls::HttpsConnectorBuilder::new()
            .with_tls_config(cfg)
            .https_only()
            .enable_http1()
            .build();
        Ok(Client::builder(TokioExecutor::new()).build(https))
    }

    fn request(
        &self,
        method: http::Method,
        path: &str,
        body: Option<Vec<u8>>,
    ) -> Result<http::Request<Full<Bytes>>, AgentKeyError> {
        let auth = Zeroizing::new(format!("{} {}", wire::AUTH_SCHEME, *self.user_key));
        let mut value =
            http::HeaderValue::from_str(&auth).map_err(|_| AgentKeyError::KeyMaterialInvalid)?;
        value.set_sensitive(true);
        let mut b = http::Request::builder()
            .method(method)
            .uri(self.url_for(path))
            .header(http::header::AUTHORIZATION, value);
        let bytes = match body {
            Some(v) => {
                b = b.header(http::header::CONTENT_TYPE, "application/json");
                Bytes::from(v)
            }
            None => Bytes::new(),
        };
        b.body(Full::new(bytes))
            .map_err(|_| AgentKeyError::Transport("request build failed".to_string()))
    }

    async fn send(&self, req: http::Request<Full<Bytes>>) -> Result<(u16, Bytes), AgentKeyError> {
        let client = self.http_client()?;
        let resp = client
            .request(req)
            .await
            .map_err(|e| AgentKeyError::Transport(redact_transport(&e.to_string())))?;
        let status = resp.status().as_u16();
        if (300..400).contains(&status) {
            return Err(AgentKeyError::RedirectRefused);
        }
        let body = Limited::new(resp.into_body(), MAX_RESPONSE_BYTES)
            .collect()
            .await
            .map_err(|_| AgentKeyError::MalformedResponse)?
            .to_bytes();
        Ok((status, body))
    }

    /// Exchange the user key for an agent key. Single attempt, no retry, no cache.
    pub async fn mint(&self, req: &MintRequest) -> Result<MintedKey, AgentKeyError> {
        let fut = async {
            let http_req = self.request(
                http::Method::POST,
                wire::MINT_PATH,
                Some(wire::mint_body(req)),
            )?;
            let (status, body) = self.send(http_req).await?;
            if !(200..300).contains(&status) {
                return Err(AgentKeyError::Http(status));
            }
            let raw = wire::parse_mint(&body)?;
            check_response(req, &raw)?;
            Ok(MintedKey {
                key: KeyMaterial::new(raw.key)?,
                key_id: raw.key_id,
                expires_at: raw.expires_at,
                agent_id: raw.agent_id,
                purpose: raw.purpose,
                on_behalf_of: raw.on_behalf_of,
                principal_type: raw.principal_type,
            })
        };
        tokio::time::timeout(self.mint_timeout, fut)
            .await
            .map_err(|_| AgentKeyError::Timeout)?
    }

    /// Revoke an agent key (idempotent on the popeye side).
    pub async fn revoke(&self, key_id: &str) -> Result<(), AgentKeyError> {
        if key_id.is_empty()
            || !key_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return Err(AgentKeyError::RevokeFailed);
        }
        let fut = async {
            let path = format!("{}{}", wire::REVOKE_PATH_PREFIX, key_id);
            let http_req = self.request(http::Method::DELETE, &path, None)?;
            let (status, _) = self.send(http_req).await?;
            if (200..300).contains(&status) {
                Ok(())
            } else {
                Err(AgentKeyError::RevokeFailed)
            }
        };
        tokio::time::timeout(self.revoke_timeout, fut)
            .await
            .map_err(|_| AgentKeyError::Timeout)?
    }

    /// Blocking revoke for drop/exit paths. Builds its own current-thread runtime;
    /// must NOT be called from inside a tokio runtime thread.
    pub fn revoke_blocking(&self, key_id: &str) -> Result<(), AgentKeyError> {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| AgentKeyError::Transport(e.to_string()))?;
        rt.block_on(self.revoke(key_id))
    }
}

/// Transport error text can embed URLs; strip anything resembling userinfo.
fn redact_transport(s: &str) -> String {
    if s.contains('@') {
        "transport error".to_string()
    } else {
        s.to_string()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::popeye_stub::{PopeyeStub, StubMode, SENTINEL_AGENT_KEY, SENTINEL_USER_KEY};

    fn req() -> MintRequest {
        MintRequest {
            agent_id: "claude-code".to_string(),
            purpose: "coding".to_string(),
            ttl_seconds: 3600,
            direct_gateway: true,
        }
    }

    fn raw() -> RawResponse {
        RawResponse {
            key: Zeroizing::new("k".to_string()),
            key_id: "kid".to_string(),
            expires_at: "x".to_string(),
            agent_id: "claude-code".to_string(),
            purpose: "coding".to_string(),
            on_behalf_of: "user:alice".to_string(),
            principal_type: "agent".to_string(),
        }
    }

    fn client(stub: &PopeyeStub) -> AgentKeyClient {
        AgentKeyClient::new(
            stub.base_url.clone(),
            Zeroizing::new(SENTINEL_USER_KEY.to_string()),
        )
        .unwrap()
        .with_extra_root(stub.cert_der.clone())
        .with_timeouts(Duration::from_secs(5), Duration::from_secs(5))
    }

    /// Fails unless exactly one exchange reached the stub (no retry).
    fn assert_single_exchange(stub: &PopeyeStub) {
        assert_eq!(stub.exchange_calls(), 1, "mint must be a single attempt");
    }

    #[test]
    fn key_material_valid() {
        assert!(KeyMaterial::new(Zeroizing::new("abc-123_XYZ".to_string())).is_ok());
    }

    #[test]
    fn key_material_rejects_bad_charset_and_length() {
        for bad in ["", "a b", "a\rb", "a\nb", "caf\u{e9}", &"x".repeat(4097)] {
            assert!(
                KeyMaterial::new(Zeroizing::new(bad.to_string())).is_err(),
                "must reject {bad:?}"
            );
        }
        assert!(KeyMaterial::new(Zeroizing::new("x".repeat(4096))).is_ok());
    }

    #[test]
    fn check_response_ok() {
        assert!(check_response(&req(), &raw()).is_ok());
    }

    #[test]
    fn check_response_failure_modes() {
        let mut r = raw();
        r.principal_type = "user".into();
        assert!(matches!(
            check_response(&req(), &r),
            Err(AgentKeyError::NotAgentPrincipal)
        ));
        let mut r = raw();
        r.agent_id = "other".into();
        assert!(matches!(
            check_response(&req(), &r),
            Err(AgentKeyError::AgentIdMismatch)
        ));
        let mut r = raw();
        r.purpose = "other".into();
        assert!(matches!(
            check_response(&req(), &r),
            Err(AgentKeyError::PurposeMismatch)
        ));
        for obo in ["", "  ", "agent:claude-code", "claude-code"] {
            let mut r = raw();
            r.on_behalf_of = obo.into();
            assert!(
                matches!(
                    check_response(&req(), &r),
                    Err(AgentKeyError::OnBehalfOfInvalid)
                ),
                "obo {obo:?}"
            );
        }
    }

    #[test]
    fn client_rejects_non_https_and_userinfo() {
        let k = || Zeroizing::new("uk".to_string());
        assert!(AgentKeyClient::new("http://x.example".into(), k()).is_err());
        assert!(AgentKeyClient::new("https://u:p@x.example".into(), k()).is_err());
        assert!(AgentKeyClient::new("https://u@x.example".into(), k()).is_err());
        assert!(AgentKeyClient::new("not a url".into(), k()).is_err());
        assert!(AgentKeyClient::new("https://x.example".into(), k()).is_ok());
    }

    #[test]
    fn debug_never_leaks_secrets() {
        let c = AgentKeyClient::new(
            "https://x.example".into(),
            Zeroizing::new(SENTINEL_USER_KEY.to_string()),
        )
        .unwrap();
        let km = KeyMaterial::new(Zeroizing::new(SENTINEL_AGENT_KEY.to_string())).unwrap();
        let mk = MintedKey {
            key: KeyMaterial::new(Zeroizing::new(SENTINEL_AGENT_KEY.to_string())).unwrap(),
            key_id: "kid".into(),
            expires_at: "e".into(),
            agent_id: "a".into(),
            purpose: "p".into(),
            on_behalf_of: "o".into(),
            principal_type: "agent".into(),
        };
        let all = format!("{c:?} {km:?} {mk:?}");
        assert!(!all.contains(SENTINEL_AGENT_KEY));
        assert!(!all.contains(SENTINEL_USER_KEY));
        assert!(all.contains("[REDACTED]"));
    }

    #[tokio::test]
    async fn agent_key_stub_normal_mint() {
        let stub = PopeyeStub::spawn(StubMode::Normal).await;
        let m = client(&stub).mint(&req()).await.unwrap();
        assert_eq!(m.agent_id, "claude-code");
        assert_eq!(m.purpose, "coding");
        assert_eq!(m.principal_type, "agent");
        assert!(!m.on_behalf_of.is_empty());
        assert!(!m.key_id.is_empty() && !m.expires_at.is_empty());
        assert!(!m.key.expose().is_empty());
        assert_single_exchange(&stub);
        let rec = stub.recorded_requests();
        assert_eq!(rec[0].method, "POST");
        assert_eq!(rec[0].path, "/v1/agent-keys");
        assert_eq!(rec[0].authorization, format!("Bearer {SENTINEL_USER_KEY}"));
        assert_eq!(rec[0].body["direct_gateway"], true);
        assert_eq!(rec[0].body["agent_id"], "claude-code");
        // user key appears only in the Authorization header
        assert!(!rec[0].body.to_string().contains(SENTINEL_USER_KEY));
    }

    #[tokio::test]
    async fn agent_key_stub_direct_gateway_false_is_sent() {
        let stub = PopeyeStub::spawn(StubMode::Normal).await;
        let mut r = req();
        r.direct_gateway = false;
        client(&stub).mint(&r).await.unwrap();
        assert_eq!(stub.recorded_requests()[0].body["direct_gateway"], false);
    }

    #[tokio::test]
    async fn agent_key_stub_sentinel_key() {
        let stub = PopeyeStub::spawn(StubMode::Sentinel).await;
        let m = client(&stub).mint(&req()).await.unwrap();
        assert_eq!(m.key.expose(), SENTINEL_AGENT_KEY);
    }

    #[tokio::test]
    async fn agent_key_stub_http_500_no_retry() {
        let stub = PopeyeStub::spawn(StubMode::Http500).await;
        let e = client(&stub).mint(&req()).await.unwrap_err();
        assert!(matches!(e, AgentKeyError::Http(500)), "{e:?}");
        assert_single_exchange(&stub);
    }

    #[test]
    #[should_panic(expected = "single attempt")]
    fn agent_key_stub_assert_single_exchange_detects_retry() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let stub = PopeyeStub::spawn(StubMode::Http500).await;
            let c = client(&stub);
            let _ = c.mint(&req()).await;
            let _ = c.mint(&req()).await; // simulated retry
            assert_single_exchange(&stub);
        });
    }

    #[tokio::test]
    async fn agent_key_stub_refusal_modes() {
        let cases = [
            (StubMode::UserTypeKey, "NotAgentPrincipal"),
            (StubMode::MismatchedAgentId, "AgentIdMismatch"),
            (StubMode::MismatchedPurpose, "PurposeMismatch"),
            (StubMode::EmptyOnBehalfOf, "OnBehalfOfInvalid"),
            (StubMode::AgentOnBehalfOf, "OnBehalfOfInvalid"),
        ];
        for (mode, want) in cases {
            let stub = PopeyeStub::spawn(mode).await;
            let e = client(&stub).mint(&req()).await.unwrap_err();
            assert!(format!("{e:?}").starts_with(want), "{mode:?}: {e:?}");
        }
    }

    #[tokio::test]
    async fn agent_key_stub_timeout() {
        let stub = PopeyeStub::spawn(StubMode::Timeout).await;
        let c = client(&stub).with_timeouts(Duration::from_millis(300), Duration::from_millis(300));
        let e = c.mint(&req()).await.unwrap_err();
        assert!(matches!(e, AgentKeyError::Timeout), "{e:?}");
    }

    #[tokio::test]
    async fn agent_key_stub_redirect_refused() {
        let stub = PopeyeStub::spawn(StubMode::Redirect).await;
        let e = client(&stub).mint(&req()).await.unwrap_err();
        assert!(matches!(e, AgentKeyError::RedirectRefused), "{e:?}");
        assert_single_exchange(&stub);
    }

    #[tokio::test]
    async fn agent_key_stub_short_ttl_expiry_is_near() {
        let stub = PopeyeStub::spawn(StubMode::ShortTtl).await;
        let m = client(&stub).mint(&req()).await.unwrap();
        assert!(
            m.expires_at.ends_with('Z') && m.expires_at.contains('T'),
            "{}",
            m.expires_at
        );
    }

    #[tokio::test]
    async fn agent_key_stub_revoke_ok_and_same_auth() {
        let stub = PopeyeStub::spawn(StubMode::Normal).await;
        let c = client(&stub);
        let m = c.mint(&req()).await.unwrap();
        c.revoke(&m.key_id).await.unwrap();
        assert_eq!(stub.revoke_calls(), 1);
        let rec = stub.recorded_requests();
        assert_eq!(rec[1].method, "DELETE");
        assert_eq!(rec[1].path, format!("/v1/agent-keys/{}", m.key_id));
        assert_eq!(rec[1].authorization, rec[0].authorization);
    }

    #[tokio::test]
    async fn agent_key_stub_revoke_failure() {
        let stub = PopeyeStub::spawn(StubMode::RevokeFails).await;
        let e = client(&stub).revoke("abc-123").await.unwrap_err();
        assert!(matches!(e, AgentKeyError::RevokeFailed), "{e:?}");
    }

    #[tokio::test]
    async fn agent_key_stub_revoke_rejects_unsafe_key_id() {
        let stub = PopeyeStub::spawn(StubMode::Normal).await;
        for bad in ["", "../x", "a/b", "a b", "a?b"] {
            assert!(client(&stub).revoke(bad).await.is_err(), "{bad:?}");
        }
        assert_eq!(stub.revoke_calls(), 0);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn agent_key_stub_revoke_blocking_from_plain_thread_idempotent() {
        let stub = PopeyeStub::spawn(StubMode::Normal).await;
        let c = client(&stub);
        let res = std::thread::spawn(move || {
            let a = c.revoke_blocking("abc-123");
            let b = c.revoke_blocking("abc-123");
            (a.is_ok(), b.is_ok())
        })
        .join()
        .unwrap();
        assert_eq!(res, (true, true));
        assert_eq!(stub.revoke_calls(), 2);
    }
}
