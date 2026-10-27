//! OAuth2 `client_credentials` token exchange and caching.
//!
//! Provides [`TokenCache`] — a thread-safe cache that holds an OAuth2 access
//! token and refreshes it on demand before expiry. Designed for the reverse
//! proxy credential injection flow where the agent never sees the real
//! client_id/client_secret.
//!
//! ## Design
//!
//! - **No background tasks**: Token validity is checked on each use via
//!   [`TokenCache::get_or_refresh()`]. If the cached token is about to expire
//!   (within 30 seconds), a synchronous refresh is attempted.
//! - **Graceful degradation**: If a refresh attempt fails but a stale token
//!   exists, the stale token is returned with a warning log. This avoids
//!   transient auth-server outages from cascading into request failures.
//! - **TLS via rustls**: Uses the same `webpki-roots` + `tokio-rustls` stack
//!   as the rest of the proxy. No additional HTTP client dependencies.
//!
//! ## Credential memory (R4-A-WR-03, plan 126.1-50)
//!
//! Every buffer this module owns that holds a client id, client secret,
//! client assertion or access token zeroizes on drop and is never grown by
//! reallocation (which would free an unzeroed partial copy):
//!
//! - the form body ([`build_form_body`]) and the whole request (head and
//!   body, [`build_token_http_request`]) are built at their exact size: the
//!   length is summed with checked arithmetic, reserved with
//!   `try_reserve_exact`, then filled in place (percent-encoding included, no
//!   `format!` and no `urlencoding::encode` temporary);
//! - the response is read through a zeroizing stack buffer into a
//!   `Zeroizing<Vec<u8>>` that grows through
//!   [`crate::reverse::append_zeroizing`];
//! - the JSON body is a borrowed view of that buffer (identity) or the
//!   exact-size zeroizing chunked decode;
//! - the parsed JSON is held in [`crate::capture::ZeroizeOnDropJson`] and the
//!   access token is MOVED out of it into a `Zeroizing<String>`;
//! - [`TokenCache::get_or_refresh`] / [`SpiffeAssertionTokenCache::get_or_refresh`]
//!   return `Zeroizing<String>` clones of the cached token (exact size).
//!
//! Remaining copies, outside this module's control: rustls's TLS record
//! buffers and tokio's socket I/O inside their crates, and `url::Url`'s parse
//! of `token_url` (T-126.1-144 class); serde_json's internal scratch buffer
//! for a string with escapes, while `capture::parse_json_zeroizing` reads
//! the token response (the only copy left on that parse; contract 3 (e)
//! Copies item 3; T-126.1-212 class); the JWT-SVID inside
//! `spiffe_workload`'s own SVID value (see
//! [`crate::spiffe::SpiffeJwtSource::fetch_token`]). The values that parse
//! drops on trailing data, on a mid-parse error and on a duplicate key are
//! zeroized by its visitor (plan 126.1-63), so they are not remaining copies.

use crate::capture::ZeroizeOnDropJson;
use crate::error::{ProxyError, Result};
use crate::reverse::{
    append_zeroizing, checked_total, decimal_len, percent_encoded_len, push_decimal,
    push_percent_encoded,
};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::RwLock;
use tokio_rustls::TlsConnector;
use tracing::{debug, warn};
use zeroize::{Zeroize, Zeroizing};

/// Buffer subtracted from `expires_in` to refresh before the token actually
/// expires. Avoids edge cases where a token expires between check and use.
const EXPIRY_BUFFER_SECS: u64 = 30;

/// Default TTL when the token endpoint omits `expires_in`.
const DEFAULT_EXPIRES_IN_SECS: u64 = 3600;

/// Upper bound on a token endpoint's `expires_in` (365 days), applied at
/// parse time (R5-A-WR-04). `expires_in` is an outside value: unclamped, a
/// huge one made `Instant::now() + expires_in` panic at proxy start or on a
/// refresh. A token that claims to live longer is refreshed after a year.
const MAX_EXPIRES_IN_SECS: u64 = 365 * 24 * 3600;

/// Timeout for the TCP connect + TLS handshake + HTTP exchange.
const EXCHANGE_TIMEOUT: Duration = Duration::from_secs(30);

/// Maximum response body size from the token endpoint (64 KiB).
const MAX_TOKEN_RESPONSE: usize = 64 * 1024;

// ────────────────────────────────────────────────────────────────────────────
// Public types
// ────────────────────────────────────────────────────────────────────────────

/// Resolved OAuth2 credentials ready for token exchange.
///
/// All secret fields use [`Zeroizing`] so they are zeroed on drop.
pub struct OAuth2ExchangeConfig {
    pub token_url: String,
    pub client_id: Zeroizing<String>,
    pub client_secret: Zeroizing<String>,
    pub scope: String,
}

/// Custom Debug that redacts secrets.
impl std::fmt::Debug for OAuth2ExchangeConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OAuth2ExchangeConfig")
            .field("token_url", &crate::redact::RedactedUrl(&self.token_url))
            .field("client_id", &"[REDACTED]")
            .field("client_secret", &"[REDACTED]")
            .field("scope", &self.scope)
            .finish()
    }
}

/// Thread-safe OAuth2 access-token cache with on-demand refresh.
pub struct TokenCache {
    token: Arc<RwLock<CachedToken>>,
    config: OAuth2ExchangeConfig,
    tls_connector: TlsConnector,
}

impl std::fmt::Debug for TokenCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TokenCache")
            .field("config", &self.config)
            .finish()
    }
}

// ────────────────────────────────────────────────────────────────────────────
// Internal types
// ────────────────────────────────────────────────────────────────────────────

struct CachedToken {
    access_token: Zeroizing<String>,
    expires_at: Instant,
}

/// `now + d`, or `None` when the deadline is not representable as an
/// `Instant` (R5-A-WR-04). Every `Instant + Duration` in this module goes
/// through here, so no duration can panic the proxy.
fn deadline_after(d: Duration) -> Option<Instant> {
    Instant::now().checked_add(d)
}

/// The initial `expires_at` of a cache: an unrepresentable deadline is an
/// error, so a cache is never built on a bad deadline.
fn initial_expires_at(expires_in: Duration) -> Result<Instant> {
    deadline_after(expires_in)
        .ok_or_else(|| ProxyError::OAuth2Exchange("token expires_in out of range".to_string()))
}

/// The `expires_at` after a refresh. An unrepresentable deadline is logged
/// (fixed text) and becomes `now`, so the next call refreshes again; the
/// refresh path has no error channel in [`TokenCache::get_or_refresh`].
fn refreshed_expires_at(expires_in: Duration) -> Instant {
    deadline_after(expires_in).unwrap_or_else(|| {
        warn!("OAuth2 token expires_in out of range; the token will be refreshed on next use");
        Instant::now()
    })
}

/// True while `expires_at` is more than [`EXPIRY_BUFFER_SECS`] away. An
/// unrepresentable `now + buffer` counts as not fresh (refresh).
fn still_fresh(expires_at: Instant) -> bool {
    deadline_after(Duration::from_secs(EXPIRY_BUFFER_SECS)).is_some_and(|t| t < expires_at)
}

// ────────────────────────────────────────────────────────────────────────────
// TokenCache implementation
// ────────────────────────────────────────────────────────────────────────────

impl TokenCache {
    /// Create a new cache and perform the **initial** token exchange.
    ///
    /// Called during [`CredentialStore::load()`](crate::credential::CredentialStore::load)
    /// which is synchronous. We bridge into async via
    /// [`tokio::runtime::Handle::current().block_on()`].
    ///
    /// # Runtime requirements
    ///
    /// MN-01-M (Phase 22 review): this constructor MUST be invoked from a
    /// thread that has an active tokio runtime in its TLS slot but is NOT
    /// itself executing inside a tokio runtime worker. Specifically:
    ///
    /// - The inner [`Handle::current`] previously panicked if no runtime
    ///   context was available; we now detect that case via
    ///   [`Handle::try_current`] and return a structured
    ///   [`ProxyError::Config`] error instead — callers can degrade
    ///   gracefully rather than crash.
    /// - The inner [`Handle::block_on`] will still deadlock or panic if
    ///   invoked from inside an async task on a single-threaded scheduler.
    ///   Do NOT call this from inside `async fn` bodies on a current-thread
    ///   runtime; call from synchronous startup code or from a
    ///   [`tokio::task::spawn_blocking`] task.
    ///
    /// In short: call this from synchronous startup code that runs inside
    /// a `Runtime::block_on(async { ... })` or `Runtime::enter()` guard,
    /// not from inside an `async fn` itself. The proxy's startup flow
    /// (`CredentialStore::load` → `TokenCache::new`) satisfies this.
    ///
    /// # Errors
    ///
    /// Returns [`ProxyError::Config`] if no tokio runtime context is
    /// available (caller invoked outside `Runtime::block_on` /
    /// `Runtime::enter` scope). Returns [`ProxyError::OAuth2Exchange`] if
    /// the initial exchange fails (DNS, TCP, TLS, non-200, malformed JSON).
    /// The calling code skips the route so the proxy can still start for
    /// other routes.
    pub fn new(config: OAuth2ExchangeConfig, tls_connector: TlsConnector) -> Result<Self> {
        // Convert the previously-implicit panic on missing runtime context
        // into a structured error. The original `Handle::current()` panic
        // message ("there is no reactor running") is opaque; this surfaces
        // a contributor-friendly diagnostic that points at the runtime
        // contract documented above.
        let runtime_handle = tokio::runtime::Handle::try_current().map_err(|e| {
            ProxyError::Config(format!(
                "TokenCache::new requires an active tokio runtime context \
                 (call from Runtime::block_on/enter or tokio::task::spawn_blocking): {e}"
            ))
        })?;
        let (access_token, expires_in) =
            runtime_handle.block_on(exchange_token(&config, &tls_connector))?;

        let expires_at = initial_expires_at(expires_in)?;
        debug!(
            "OAuth2 initial token acquired, expires in {}s",
            expires_in.as_secs()
        );

        Ok(Self {
            token: Arc::new(RwLock::new(CachedToken {
                access_token,
                expires_at,
            })),
            config,
            tls_connector,
        })
    }

    /// Return a valid access token, refreshing if needed.
    ///
    /// If the cached token is still valid (expires > 30 s from now), returns
    /// the cached value without any network call.
    ///
    /// If expired, attempts one exchange. On failure, returns the **stale**
    /// token with a warning — better to try a possibly-expired token than to
    /// fail the request outright.
    pub async fn get_or_refresh(&self) -> Zeroizing<String> {
        // Fast path — token still valid.
        {
            let guard = self.token.read().await;
            if still_fresh(guard.expires_at) {
                return guard.access_token.clone();
            }
        }

        // Slow path — need to refresh.
        let mut guard = self.token.write().await;

        // Double-check after acquiring write lock (another task may have refreshed).
        if still_fresh(guard.expires_at) {
            return guard.access_token.clone();
        }

        match exchange_token(&self.config, &self.tls_connector).await {
            Ok((new_token, expires_in)) => {
                debug!(
                    "OAuth2 token refreshed, expires in {}s",
                    expires_in.as_secs()
                );
                // The deadline is known before the token is swapped in, so
                // the cache is never half-updated (R5-A-WR-04).
                let expires_at = refreshed_expires_at(expires_in);
                guard.access_token = new_token;
                guard.expires_at = expires_at;
                guard.access_token.clone()
            }
            Err(e) => {
                warn!("OAuth2 token refresh failed, returning stale token: {}", e);
                guard.access_token.clone()
            }
        }
    }
}

// ────────────────────────────────────────────────────────────────────────────
// Token exchange (HTTP POST)
// ────────────────────────────────────────────────────────────────────────────

/// Perform a single `client_credentials` token exchange against the token
/// endpoint described in `config`.
///
/// Returns `(access_token, expires_in_duration)`.
async fn exchange_token(
    config: &OAuth2ExchangeConfig,
    tls_connector: &TlsConnector,
) -> Result<(Zeroizing<String>, Duration)> {
    // ── Build form body ──────────────────────────────────────────────────
    let body = build_token_request_body(&config.client_id, &config.client_secret, &config.scope)?;
    post_token_request(&config.token_url, &body, tls_connector).await
}

/// Shared by [`exchange_token`] and [`exchange_assertion_for_token`]: POST
/// the form `body` to `token_url` and parse the token response.
///
/// The URL handling (scheme check, host, default port, path `/` when empty,
/// the query kept) is the same for both grants.
async fn post_token_request(
    token_url: &str,
    body: &str,
    tls_connector: &TlsConnector,
) -> Result<(Zeroizing<String>, Duration)> {
    let parsed = url::Url::parse(token_url)
        .map_err(|e| ProxyError::OAuth2Exchange(format!("invalid token_url: {}", e)))?;

    // T-113-09: HTTPS, or HTTP to a loopback address only.
    let is_https = validate_token_url_scheme(&parsed)?;

    let host = parsed
        .host_str()
        .ok_or_else(|| ProxyError::OAuth2Exchange("missing host in token_url".to_string()))?;

    let default_port: u16 = if is_https { 443 } else { 80 };
    let port = parsed.port().unwrap_or(default_port);
    let path = if parsed.path().is_empty() {
        "/"
    } else {
        parsed.path()
    };

    // ── Build HTTP/1.1 request (head + body, exact size) ─────────────────
    let request = build_token_http_request(path, parsed.query(), host, body)?;

    // ── TCP + optional TLS + HTTP exchange ───────────────────────────────
    let response =
        connect_and_send(host, port, is_https, request.as_bytes(), tls_connector).await?;

    // ── Parse HTTP response ──────────────────────────────────────────────
    let json_body = token_response_body(&response)?;
    parse_token_response(json_body.text())
}

/// The token endpoint's JSON body: a view of the zeroizing response buffer
/// (identity framing), or the exact-size zeroizing chunked decode.
enum TokenJsonBody<'a> {
    Identity(&'a str),
    Decoded(Zeroizing<String>),
}

impl TokenJsonBody<'_> {
    fn text(&self) -> &str {
        match self {
            Self::Identity(s) => s,
            Self::Decoded(s) => s.as_str(),
        }
    }
}

/// Shared by [`exchange_token`] and [`exchange_assertion_for_token`]: turn
/// the raw token endpoint HTTP response into the (de-chunked) JSON body.
///
/// Checks the status code, then honours `Transfer-Encoding: chunked` by
/// delegating to [`crate::reverse::decode_chunked_body`] (#1976). The decoded
/// body is held to [`MAX_TOKEN_RESPONSE`] as well. Every error here is a fixed
/// class message: the response body and header values are never echoed, since
/// token endpoints can return tokens, assertions or client identifiers.
///
/// The response is validated as UTF-8 in place (no copy); an identity body is
/// returned as a view of `response_bytes`.
fn token_response_body(response_bytes: &[u8]) -> Result<TokenJsonBody<'_>> {
    let response_str = std::str::from_utf8(response_bytes).map_err(|_| {
        ProxyError::OAuth2Exchange("token endpoint returned non-UTF-8 response".to_string())
    })?;

    // Split headers from body
    let body_start = response_str
        .find("\r\n\r\n")
        .map(|i| i + 4)
        .or_else(|| response_str.find("\n\n").map(|i| i + 2))
        .ok_or_else(|| {
            ProxyError::OAuth2Exchange(
                "malformed HTTP response: no header/body separator".to_string(),
            )
        })?;

    // Check status code
    let status_line = response_str.lines().next().unwrap_or("");
    let status_code = parse_status_code(status_line);
    if !(200..300).contains(&status_code) {
        // The body is deliberately not echoed: error bodies from a token
        // endpoint can carry tokens, assertions or client identifiers.
        return Err(ProxyError::OAuth2Exchange(format!(
            "token endpoint returned HTTP {}",
            status_code
        )));
    }

    let raw_body = &response_str[body_start..];
    let headers = crate::reverse::parse_capture_response_headers(&response_bytes[..body_start]);
    if !headers.chunked {
        return Ok(TokenJsonBody::Identity(raw_body));
    }

    let mut decoded = crate::reverse::decode_chunked_body(raw_body.as_bytes()).map_err(|_| {
        ProxyError::OAuth2Exchange(
            "malformed chunked token response from token endpoint".to_string(),
        )
    })?;
    if decoded.len() > MAX_TOKEN_RESPONSE {
        return Err(ProxyError::OAuth2Exchange(format!(
            "token response exceeds {} bytes",
            MAX_TOKEN_RESPONSE
        )));
    }
    // R4-A-WR-03: move the zeroizing decode's buffer into the String (no
    // copy); on invalid UTF-8 the bytes come back and are zeroized.
    let decoded_str = String::from_utf8(std::mem::take(&mut *decoded)).map_err(|e| {
        let mut bytes = e.into_bytes();
        bytes.zeroize();
        ProxyError::OAuth2Exchange("token endpoint returned non-UTF-8 response".to_string())
    })?;
    Ok(TokenJsonBody::Decoded(Zeroizing::new(decoded_str)))
}

/// Validate a token endpoint URL's scheme.
///
/// HTTPS is always allowed. HTTP is only permitted for loopback addresses
/// (testing / local mock servers) — sending a client_secret or a JWT-SVID
/// assertion over plaintext HTTP to a non-loopback host would expose the
/// credential on the network. Any other scheme is rejected.
///
/// Returns `Ok(true)` for `https`, `Ok(false)` for loopback `http`.
fn validate_token_url_scheme(parsed: &url::Url) -> Result<bool> {
    match parsed.scheme() {
        "https" => Ok(true),
        "http" => {
            let is_loopback = parsed.host_str().is_some_and(|h| {
                h == "localhost"
                    || h.parse::<std::net::IpAddr>()
                        .is_ok_and(|ip| ip.is_loopback())
            });
            if is_loopback {
                Ok(false)
            } else {
                Err(ProxyError::OAuth2Exchange(
                    "token_url must use https:// (http:// is only permitted for loopback addresses)"
                        .to_string(),
                ))
            }
        }
        other => Err(ProxyError::OAuth2Exchange(format!(
            "unsupported scheme '{}' in token_url",
            other
        ))),
    }
}

/// Connect to `host:port` (TLS if `is_https`), send `request`, and read the
/// full response body. Shared by [`exchange_token`] (`client_credentials`)
/// and [`exchange_jwt_assertion`] (RFC 7523 `jwt-bearer`) so the TCP/TLS
/// connection setup is defined exactly once.
async fn connect_and_send(
    host: &str,
    port: u16,
    is_https: bool,
    request: &[u8],
    tls_connector: &TlsConnector,
) -> Result<Zeroizing<Vec<u8>>> {
    let addr = format!("{}:{}", host, port);

    tokio::time::timeout(EXCHANGE_TIMEOUT, async {
        let tcp = TcpStream::connect(&addr)
            .await
            .map_err(|e| ProxyError::OAuth2Exchange(format!("TCP connect to {}: {}", addr, e)))?;

        if is_https {
            let server_name =
                rustls::pki_types::ServerName::try_from(host.to_string()).map_err(|_| {
                    ProxyError::OAuth2Exchange(format!("invalid TLS server name: {}", host))
                })?;

            let mut tls = tls_connector.connect(server_name, tcp).await.map_err(|e| {
                ProxyError::OAuth2Exchange(format!("TLS handshake with {}: {}", host, e))
            })?;

            tls.write_all(request)
                .await
                .map_err(|e| ProxyError::OAuth2Exchange(format!("write to {}: {}", host, e)))?;
            tls.flush()
                .await
                .map_err(|e| ProxyError::OAuth2Exchange(format!("flush to {}: {}", host, e)))?;

            read_http_response(&mut tls).await
        } else {
            let mut tcp = tcp;
            tcp.write_all(request)
                .await
                .map_err(|e| ProxyError::OAuth2Exchange(format!("write to {}: {}", host, e)))?;
            tcp.flush()
                .await
                .map_err(|e| ProxyError::OAuth2Exchange(format!("flush to {}: {}", host, e)))?;

            read_http_response(&mut tcp).await
        }
    })
    .await
    .map_err(|_| ProxyError::OAuth2Exchange(format!("token exchange with {} timed out", addr)))?
}

/// Read a full HTTP response from a stream up to [`MAX_TOKEN_RESPONSE`] bytes.
///
/// The response carries the access token: both the stack read buffer and the
/// accumulated response zeroize on drop, and the response grows through
/// [`append_zeroizing`] (a plain `Vec` growth would free the old allocation
/// unzeroed).
async fn read_http_response<S: tokio::io::AsyncRead + Unpin>(
    stream: &mut S,
) -> Result<Zeroizing<Vec<u8>>> {
    let mut buf: Zeroizing<Vec<u8>> = Zeroizing::new(Vec::with_capacity(4096));
    let mut tmp: Zeroizing<[u8; 4096]> = Zeroizing::new([0u8; 4096]);
    loop {
        let n = stream
            .read(&mut tmp[..])
            .await
            .map_err(|e| ProxyError::OAuth2Exchange(format!("read response: {}", e)))?;
        if n == 0 {
            break;
        }
        let chunk = tmp.get(..n).ok_or_else(|| {
            ProxyError::OAuth2Exchange("read response: invalid read length".to_string())
        })?;
        append_zeroizing(&mut buf, chunk).map_err(|_| {
            ProxyError::OAuth2Exchange("token response too large to buffer".to_string())
        })?;
        if buf.len() > MAX_TOKEN_RESPONSE {
            return Err(ProxyError::OAuth2Exchange(format!(
                "token response exceeds {} bytes",
                MAX_TOKEN_RESPONSE
            )));
        }
    }
    Ok(buf)
}

/// Parse the HTTP status code from the status line.
fn parse_status_code(line: &str) -> u16 {
    // "HTTP/1.1 200 OK" -> "200"
    let mut parts = line.split_whitespace();
    parts.nth(1).and_then(|code| code.parse().ok()).unwrap_or(0)
}

// ────────────────────────────────────────────────────────────────────────────
// Request / response helpers (pub(crate) for testing)
// ────────────────────────────────────────────────────────────────────────────

/// Build the `application/x-www-form-urlencoded` body for the token request.
///
/// The `scope` parameter is omitted when empty.
///
/// Built at its exact size by [`build_form_body`]; the bytes are those of the
/// former `format!` + `urlencoding::encode` construction.
fn build_token_request_body(
    client_id: &str,
    client_secret: &str,
    scope: &str,
) -> Result<Zeroizing<String>> {
    let mut parts = vec![
        FormPart::Raw("grant_type=client_credentials&client_id="),
        FormPart::Encoded(client_id),
        FormPart::Raw("&client_secret="),
        FormPart::Encoded(client_secret),
    ];
    if !scope.is_empty() {
        parts.push(FormPart::Raw("&scope="));
        parts.push(FormPart::Encoded(scope));
    }
    build_form_body(&parts)
}

/// Build the RFC 7523 jwt-bearer form body (URL-encoded per T-113-08):
/// `grant_type`, `client_assertion_type`, the `assertion`, then each extra
/// parameter with its name and value encoded. Exact size, see
/// [`build_form_body`].
fn build_assertion_request_body(
    assertion: &str,
    extra_params: &[(String, String)],
) -> Result<Zeroizing<String>> {
    // The parts are borrowed views (no byte is copied until build_form_body).
    let mut parts = vec![
        FormPart::Raw("grant_type="),
        FormPart::Encoded("urn:ietf:params:oauth:grant-type:jwt-bearer"),
        FormPart::Raw("&client_assertion_type="),
        FormPart::Encoded("urn:ietf:params:oauth:client-assertion-type:jwt-bearer"),
        FormPart::Raw("&assertion="),
        FormPart::Encoded(assertion),
    ];
    for (k, v) in extra_params {
        parts.push(FormPart::Raw("&"));
        parts.push(FormPart::Encoded(k.as_str()));
        parts.push(FormPart::Raw("="));
        parts.push(FormPart::Encoded(v.as_str()));
    }
    build_form_body(&parts)
}

/// One piece of a form body: literal text, or a value to percent-encode
/// (the `urlencoding::encode` alphabet, see
/// [`crate::reverse::push_percent_encoded`]).
#[derive(Clone, Copy)]
enum FormPart<'a> {
    Raw(&'a str),
    Encoded(&'a str),
}

fn too_large() -> ProxyError {
    ProxyError::OAuth2Exchange("token request too large to assemble".to_string())
}

/// Reserve exactly `total` bytes in a new zeroizing buffer.
fn exact_buffer(total: usize) -> Result<Zeroizing<String>> {
    let mut out = Zeroizing::new(String::new());
    out.try_reserve_exact(total).map_err(|_| too_large())?;
    Ok(out)
}

/// Assemble a form body in one `Zeroizing` buffer reserved at its exact final
/// length (checked sum), encoding in place: no temporary holds a credential.
fn build_form_body(parts: &[FormPart<'_>]) -> Result<Zeroizing<String>> {
    let mut lens = Vec::new();
    lens.try_reserve_exact(parts.len())
        .map_err(|_| too_large())?;
    for part in parts {
        lens.push(match part {
            FormPart::Raw(s) => s.len(),
            FormPart::Encoded(s) => percent_encoded_len(s),
        });
    }
    let total = checked_total(&lens).map_err(|_| too_large())?;
    let mut out = exact_buffer(total)?;
    for part in parts {
        match part {
            FormPart::Raw(s) => out.push_str(s),
            FormPart::Encoded(s) => push_percent_encoded(&mut out, s),
        }
    }
    Ok(out)
}

/// Build the whole token endpoint request (head and `body`) in one
/// `Zeroizing` buffer reserved at its exact length. The bytes are those of
/// the former `format!`: `POST <path>[?<query>] HTTP/1.1`, `Host`,
/// `Content-Type`, `Content-Length`, `Accept`, `Connection: close`, a blank
/// line, the body. The `Content-Length` digits are written by
/// [`crate::reverse::push_decimal`] (a stack digit buffer, no formatting
/// temporary).
fn build_token_http_request(
    path: &str,
    query: Option<&str>,
    host: &str,
    body: &str,
) -> Result<Zeroizing<String>> {
    const POST: &str = "POST ";
    const VERSION_HOST: &str = " HTTP/1.1\r\nHost: ";
    const CONTENT: &str = "\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: ";
    const TAIL: &str = "\r\nAccept: application/json\r\nConnection: close\r\n\r\n";
    let (query_sep, query) = match query {
        Some(q) => ("?", q),
        None => ("", ""),
    };
    let total = checked_total(&[
        POST.len(),
        path.len(),
        query_sep.len(),
        query.len(),
        VERSION_HOST.len(),
        host.len(),
        CONTENT.len(),
        decimal_len(body.len()),
        TAIL.len(),
        body.len(),
    ])
    .map_err(|_| too_large())?;
    let mut out = exact_buffer(total)?;
    for part in [POST, path, query_sep, query, VERSION_HOST, host, CONTENT] {
        out.push_str(part);
    }
    push_decimal(&mut out, body.len());
    out.push_str(TAIL);
    out.push_str(body);
    Ok(out)
}

/// Parse a standard OAuth2 token response JSON.
///
/// Expects `{"access_token": "...", "expires_in": 3600, ...}`.
/// - `access_token` is required.
/// - `expires_in` defaults to [`DEFAULT_EXPIRES_IN_SECS`] if missing.
///
/// The parsed value is held in [`ZeroizeOnDropJson`] (every string zeroized
/// on every return) and the access token is moved out of it, not copied. It
/// is parsed by [`crate::capture::parse_json_zeroizing`] (R5-A-WR-01), so a
/// trailing-data, mid-parse or duplicate-key case frees no token unzeroed.
/// The error text is fixed: a serde_json error can echo the body.
fn parse_token_response(json: &str) -> Result<(Zeroizing<String>, Duration)> {
    let mut value: ZeroizeOnDropJson = crate::capture::parse_json_zeroizing(json.as_bytes())
        .map_err(|()| ProxyError::OAuth2Exchange("invalid JSON from token endpoint".to_string()))?;

    let access_token = take_access_token(&mut value)?;

    // Clamped at parse (R5-A-WR-04): both caches take their deadline from here.
    let expires_in_secs = value
        .get("expires_in")
        .and_then(|v| v.as_u64())
        .unwrap_or(DEFAULT_EXPIRES_IN_SECS)
        .min(MAX_EXPIRES_IN_SECS);

    Ok((access_token, Duration::from_secs(expires_in_secs)))
}

/// Move the string at `access_token` out of the parsed response into a
/// `Zeroizing<String>` (the slot is left empty): the token's own allocation,
/// not a copy of it (`oauth2_access_token_is_moved`). A missing or
/// non-string `access_token` is an error.
fn take_access_token(value: &mut serde_json::Value) -> Result<Zeroizing<String>> {
    if let Some(serde_json::Value::String(slot)) = value.get_mut("access_token") {
        return Ok(Zeroizing::new(std::mem::take(slot)));
    }
    Err(ProxyError::OAuth2Exchange(
        "token response missing 'access_token' field".to_string(),
    ))
}

// ────────────────────────────────────────────────────────────────────────────
// SPIFFE JWT-bearer client assertion (RFC 7523) token cache
// ────────────────────────────────────────────────────────────────────────────

/// Like [`TokenCache`] but exchanges a SPIFFE JWT-SVID as the OAuth2
/// `client_assertion` (RFC 7523 `urn:ietf:params:oauth:grant-type:jwt-bearer`
/// grant) instead of a `client_id`/`client_secret` pair.
///
/// OD-1 scope note: this is the narrow SPIFFE-scoped slice of the jwt-bearer
/// flow only. The general (non-SPIFFE) `client_credentials` route-wiring
/// layer (`CredentialStore.oauth2_routes`/`OAuth2Route`/`get_oauth2()`) that
/// upstream's `credential.rs` hunk assumes as pre-existing context traces to
/// unabsorbed `b1ecbc02` and is explicitly NOT built here.
pub struct SpiffeAssertionTokenCache {
    token: Arc<RwLock<CachedToken>>,
    jwt_source: Arc<crate::spiffe::SpiffeJwtSource>,
    token_url: String,
    assertion_audience: Vec<String>,
    extra_params: Vec<(String, String)>,
    tls_connector: TlsConnector,
    pub workload_spiffe_id: String,
}

/// Custom Debug that redacts nothing secret (there is nothing secret in this
/// struct's non-token fields) but avoids deriving Debug on `jwt_source`
/// (`SpiffeJwtSource` already has its own redacted `Debug`) and keeps the
/// output stable, mirroring [`TokenCache`]'s redaction idiom.
impl std::fmt::Debug for SpiffeAssertionTokenCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        fmt_spiffe_cache_debug(f, &self.token_url)
    }
}

/// Body of [`SpiffeAssertionTokenCache`]'s `Debug`, factored out so it is
/// unit-testable without a live SPIRE source.
pub(crate) fn fmt_spiffe_cache_debug(
    f: &mut std::fmt::Formatter<'_>,
    token_url: &str,
) -> std::fmt::Result {
    f.debug_struct("SpiffeAssertionTokenCache")
        .field("token_url", &crate::redact::RedactedUrl(token_url))
        .finish()
}

impl SpiffeAssertionTokenCache {
    /// Create a new cache and perform the **initial** jwt-bearer token
    /// exchange. Unlike [`TokenCache::new`], this is a plain `async fn` —
    /// callers already run inside an async context (`CredentialStore::load`
    /// is itself async under D-04), so no `Handle::block_on` bridging is
    /// needed here.
    pub async fn new(
        token_url: String,
        jwt_source: Arc<crate::spiffe::SpiffeJwtSource>,
        assertion_audience: Vec<String>,
        extra_params: Vec<(String, String)>,
        tls_connector: TlsConnector,
    ) -> Result<Self> {
        let (access_token, expires_in, workload_spiffe_id) = exchange_jwt_assertion(
            &token_url,
            &jwt_source,
            &assertion_audience,
            &extra_params,
            &tls_connector,
        )
        .await?;

        let expires_at = initial_expires_at(expires_in)?;
        debug!(
            "OAuth2 jwt-bearer initial token acquired for {}, expires in {}s",
            workload_spiffe_id,
            expires_in.as_secs()
        );

        Ok(Self {
            token: Arc::new(RwLock::new(CachedToken {
                access_token,
                expires_at,
            })),
            jwt_source,
            token_url,
            assertion_audience,
            extra_params,
            tls_connector,
            workload_spiffe_id,
        })
    }

    /// Return a valid access token, refreshing if needed.
    ///
    /// Unlike [`TokenCache::get_or_refresh`], this can fail: if the SVID
    /// fetch itself fails (workload identity is gone — SPIRE agent down,
    /// socket unreachable, SVID expired with no refresh possible), the
    /// error is propagated rather than masked by a stale-token fallback
    /// (T-113-10). Only a failure of the *token exchange* step (network or
    /// IdP-side, the SVID fetch having succeeded) falls back to a stale
    /// token, matching [`TokenCache::get_or_refresh`]'s existing
    /// graceful-degradation behavior for that failure class.
    pub async fn get_or_refresh(&self) -> Result<Zeroizing<String>> {
        {
            let guard = self.token.read().await;
            if still_fresh(guard.expires_at) {
                return Ok(guard.access_token.clone());
            }
        }

        let mut guard = self.token.write().await;
        // Double-check after acquiring write lock (another task may have refreshed).
        if still_fresh(guard.expires_at) {
            return Ok(guard.access_token.clone());
        }

        match exchange_jwt_assertion(
            &self.token_url,
            &self.jwt_source,
            &self.assertion_audience,
            &self.extra_params,
            &self.tls_connector,
        )
        .await
        {
            Ok((new_token, expires_in, _)) => {
                debug!(
                    "OAuth2 jwt-bearer token refreshed, expires in {}s",
                    expires_in.as_secs()
                );
                // Deadline first, then the swap (R5-A-WR-04).
                let expires_at = refreshed_expires_at(expires_in);
                guard.access_token = new_token;
                guard.expires_at = expires_at;
                Ok(guard.access_token.clone())
            }
            // SVID fetch failed - workload identity is gone; fail the
            // request (do not serve stale) per T-113-10.
            Err(e @ ProxyError::Credential(_)) => Err(e),
            // Token exchange failed (network/auth) - use stale token if
            // available, matching TokenCache::get_or_refresh's existing
            // graceful-degradation idiom for the SAME class of failure.
            Err(e) => {
                warn!(
                    "OAuth2 jwt-bearer token refresh failed, returning stale token: {}",
                    e
                );
                Ok(guard.access_token.clone())
            }
        }
    }
}

/// Perform a single RFC 7523 jwt-bearer token exchange, using a freshly
/// fetched SPIFFE JWT-SVID as the `client_assertion`.
///
/// Returns `(access_token, expires_in_duration, workload_spiffe_id)`.
async fn exchange_jwt_assertion(
    token_url: &str,
    jwt_source: &crate::spiffe::SpiffeJwtSource,
    audience: &[String],
    extra_params: &[(String, String)],
    tls_connector: &TlsConnector,
) -> Result<(Zeroizing<String>, Duration, String)> {
    // Fetches (and internally caches/refreshes) the JWT-SVID from the SPIRE
    // Workload API. A failure here is a `ProxyError::Credential` — this is
    // the "workload identity is gone" case `get_or_refresh` fails closed on.
    let (assertion, spiffe_id) = jwt_source.fetch_token(audience).await?;
    exchange_assertion_for_token(assertion, spiffe_id, token_url, extra_params, tls_connector).await
}

/// Post-fetch half of [`exchange_jwt_assertion`]: POST an already-fetched
/// JWT-SVID `assertion` to `token_url` and parse the token response.
///
/// Split out so the exchange and its error sites can be driven against a
/// loopback token endpoint without a live SPIRE Workload API.
async fn exchange_assertion_for_token(
    assertion: Zeroizing<String>,
    spiffe_id: String,
    token_url: &str,
    extra_params: &[(String, String)],
    tls_connector: &TlsConnector,
) -> Result<(Zeroizing<String>, Duration, String)> {
    // ── Build form body (URL-encoded per T-113-08, exact size) ──────────
    let body = build_assertion_request_body(assertion.as_str(), extra_params)?;

    // Reuses the same URL handling (T-113-09 HTTPS-or-loopback), request
    // builder, connect + send + read chain, response-body helper (status
    // check + chunked decode) and JSON-parse helper as exchange_token; wraps
    // the result with spiffe_id as the 3rd tuple element.
    let (access_token, expires_in) = post_token_request(token_url, &body, tls_connector).await?;
    Ok((access_token, expires_in, spiffe_id))
}

// ────────────────────────────────────────────────────────────────────────────
// Tests
// ────────────────────────────────────────────────────────────────────────────

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    // ── parse_token_response ─────────────────────────────────────────────

    #[test]
    fn test_parse_token_response_success() {
        let json =
            r#"{"access_token":"eyJhbGciOiJSUzI1NiJ9","token_type":"Bearer","expires_in":3600}"#;
        let (token, expires) = parse_token_response(json).unwrap();
        assert_eq!(token.as_str(), "eyJhbGciOiJSUzI1NiJ9");
        assert_eq!(expires, Duration::from_secs(3600));
    }

    #[test]
    fn test_parse_token_response_missing_expires_defaults() {
        let json = r#"{"access_token":"tok_abc","token_type":"Bearer"}"#;
        let (token, expires) = parse_token_response(json).unwrap();
        assert_eq!(token.as_str(), "tok_abc");
        assert_eq!(expires, Duration::from_secs(DEFAULT_EXPIRES_IN_SECS));
    }

    #[test]
    fn test_parse_token_response_missing_access_token_errors() {
        let json = r#"{"token_type":"Bearer","expires_in":3600}"#;
        let err = parse_token_response(json).unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("access_token"),
            "error should mention access_token: {}",
            msg
        );
    }

    #[test]
    fn test_parse_token_response_non_json_errors() {
        let err = parse_token_response("this is not json").unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("invalid JSON"),
            "error should mention invalid JSON: {}",
            msg
        );
    }

    /// R5-A-WR-01: a token body with trailing data is fully parsed before
    /// the trailing-data check fails; the value is zeroized (the walk hook
    /// runs) and the error text is fixed (no body bytes).
    #[test]
    fn oauth2_parse_trailing_data_zeroized() {
        let json = "{\"access_token\":\"real-oauth2-token-value\",\"expires_in\":3600}\0";
        let before = crate::capture::JSON_ZEROIZE_WALKS.with(std::cell::Cell::get);
        let err = parse_token_response(json).unwrap_err();
        let after = crate::capture::JSON_ZEROIZE_WALKS.with(std::cell::Cell::get);
        assert!(after - before >= 1, "the parsed value must be zeroized");
        let msg = err.to_string();
        assert!(msg.contains("invalid JSON from token endpoint"), "{msg}");
        assert!(!msg.contains("real-oauth2-token-value"), "{msg}");
        assert!(!msg.contains("trailing"), "no serde_json error text: {msg}");
    }

    // ── build_token_request_body ─────────────────────────────────────────

    #[test]
    fn test_build_token_request_body() {
        let body = build_token_request_body("my-client", "s3cret!", "read write").unwrap();
        assert!(body.contains("grant_type=client_credentials"));
        assert!(body.contains("client_id=my-client"));
        assert!(body.contains("client_secret=s3cret%21"));
        assert!(body.contains("scope=read%20write"));
    }

    #[test]
    fn test_build_token_request_body_no_scope() {
        let body = build_token_request_body("cid", "csec", "").unwrap();
        assert!(body.contains("grant_type=client_credentials"));
        assert!(body.contains("client_id=cid"));
        assert!(body.contains("client_secret=csec"));
        assert!(!body.contains("scope="), "empty scope should be omitted");
    }

    // ── parse_status_code ────────────────────────────────────────────────

    #[test]
    fn test_parse_status_code_200() {
        assert_eq!(parse_status_code("HTTP/1.1 200 OK"), 200);
    }

    #[test]
    fn test_parse_status_code_401() {
        assert_eq!(parse_status_code("HTTP/1.1 401 Unauthorized"), 401);
    }

    #[test]
    fn test_parse_status_code_garbage() {
        assert_eq!(parse_status_code("not http"), 0);
    }

    // ── TokenCache expiry logic ──────────────────────────────────────────

    #[tokio::test]
    async fn test_token_cache_returns_valid_token() {
        // Construct a cache with a token that expires far in the future.
        let cache = make_test_cache("valid_token", Duration::from_secs(3600));
        let token = cache.get_or_refresh().await;
        assert_eq!(token.as_str(), "valid_token");
    }

    #[tokio::test]
    async fn test_token_cache_detects_expiry() {
        // Token that "expired" 10 seconds ago. Because exchange_token will
        // fail (no real server), the stale token is returned.
        let cache = make_test_cache("stale_token", Duration::from_secs(0));
        // Manually set expires_at to the past.
        {
            let mut guard = cache.token.write().await;
            guard.expires_at = Instant::now() - Duration::from_secs(10);
        }
        let token = cache.get_or_refresh().await;
        // Should still get the stale token (graceful degradation).
        assert_eq!(token.as_str(), "stale_token");
    }

    // ── R5-A-WR-04 / R5-A-IN-06: time arithmetic on outside values ───────

    const HUGE_EXPIRES_JSON: &str =
        r#"{"access_token":"TOKEN-SENTINEL-VALUE","expires_in":18446744073709551615}"#;
    const YEAR: Duration = Duration::from_secs(MAX_EXPIRES_IN_SECS);

    #[test]
    fn token_response_expires_in_clamped() {
        let (token, expires_in) = parse_token_response(HUGE_EXPIRES_JSON).unwrap();
        assert_eq!(token.as_str(), TOKEN);
        assert_eq!(expires_in, Duration::from_secs(MAX_EXPIRES_IN_SECS));
        assert_eq!(MAX_EXPIRES_IN_SECS, 365 * 24 * 3600);
        // At the bound and below it, unchanged.
        let at = format!(r#"{{"access_token":"t","expires_in":{MAX_EXPIRES_IN_SECS}}}"#);
        assert_eq!(parse_token_response(&at).unwrap().1, YEAR);
        let small = r#"{"access_token":"t","expires_in":60}"#;
        assert_eq!(
            parse_token_response(small).unwrap().1,
            Duration::from_secs(60)
        );
    }

    /// `expires_at` lies within a minute of `now + 365 days`.
    fn assert_about_a_year(expires_at: Instant) {
        let lo = Instant::now()
            .checked_add(YEAR - Duration::from_secs(60))
            .unwrap();
        let hi = Instant::now()
            .checked_add(YEAR + Duration::from_secs(60))
            .unwrap();
        assert!(lo < expires_at && expires_at < hi, "expires_at not ~1 year");
    }

    /// A token endpoint answering `expires_in: u64::MAX` at proxy start
    /// (`TokenCache::new`, inside `CredentialStore::load`): Ok, deadline at the
    /// clamp, no panic.
    #[test]
    fn token_cache_new_huge_expires_no_panic() {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let _enter = rt.enter();
        let (port, server) = serve_once(http_response("200 OK", HUGE_EXPIRES_JSON));
        let config = OAuth2ExchangeConfig {
            token_url: format!("http://127.0.0.1:{port}/token"),
            client_id: Zeroizing::new("cid".to_string()),
            client_secret: Zeroizing::new("csec".to_string()),
            scope: String::new(),
        };
        let cache = TokenCache::new(config, wr02_connector()).unwrap();
        server.join().unwrap();
        let guard = rt.block_on(cache.token.read());
        assert_eq!(guard.access_token.as_str(), TOKEN);
        assert_about_a_year(guard.expires_at);
    }

    /// Without the clamp, the checked path is an error at start, never a
    /// panic, and a refresh degrades to "refresh on next use".
    #[test]
    fn token_cache_unrepresentable_deadline_fails_closed() {
        for d in [Duration::MAX, Duration::from_secs(u64::MAX)] {
            assert!(deadline_after(d).is_none());
            let err = initial_expires_at(d).unwrap_err();
            assert!(
                matches!(&err, ProxyError::OAuth2Exchange(m) if m == "token expires_in out of range"),
                "{err}"
            );
            let at = refreshed_expires_at(d);
            assert!(at <= Instant::now(), "refresh deadline must be now");
            assert!(
                !still_fresh(at),
                "an unrepresentable deadline forces a refresh"
            );
        }
        assert!(still_fresh(Instant::now().checked_add(YEAR).unwrap()));
        assert!(!still_fresh(
            Instant::now()
                .checked_add(Duration::from_secs(EXPIRY_BUFFER_SECS - 1))
                .unwrap()
        ));
    }

    /// The refresh path with the same endpoint returns the new token, sets a
    /// clamped deadline, and the next call is served from the cache (no
    /// refresh loop: the endpoint answers once).
    #[tokio::test]
    async fn token_cache_refresh_huge_expires_no_panic() {
        let (port, server) = serve_once(http_response("200 OK", HUGE_EXPIRES_JSON));
        let cache = wr02_cache(&format!("http://127.0.0.1:{port}/token"));
        assert_eq!(cache.get_or_refresh().await.as_str(), TOKEN);
        server.join().unwrap();
        let first = cache.token.read().await.expires_at;
        assert_about_a_year(first);
        assert_eq!(cache.get_or_refresh().await.as_str(), TOKEN);
        assert_eq!(
            cache.token.read().await.expires_at,
            first,
            "the second call must not refresh"
        );
    }

    /// Production part of a module source: everything before the
    /// `#[cfg(test)]` item that opens `mod tests` (an item boundary, not the
    /// first `#[cfg(test)]` substring), with `//` comment lines removed.
    fn production_part(src: &str) -> String {
        let lines: Vec<&str> = src.lines().collect();
        let cut = (0..lines.len())
            .find(|&i| {
                lines[i] == "#[cfg(test)]"
                    && lines[i + 1..]
                        .iter()
                        .find(|l| !l.starts_with("#["))
                        .is_some_and(|l| l.starts_with("mod tests"))
            })
            .expect("a #[cfg(test)] mod tests item");
        lines[..cut]
            .iter()
            .filter(|l| !l.trim_start().starts_with("//"))
            .copied()
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// `s` with every whitespace character removed, so a respelling across
    /// spaces or lines is the same text.
    fn no_ws(s: &str) -> String {
        s.chars().filter(|c| !c.is_whitespace()).collect()
    }

    /// Tokens of `src`: identifier/number runs and single punctuation
    /// characters, whitespace dropped. Token sequences are boundary-exact
    /// (`snow +` is not `now +`) and blind to spacing and line breaks.
    fn tokens(src: &str) -> Vec<String> {
        let mut out = Vec::new();
        let mut word = String::new();
        for c in src.chars() {
            if c.is_alphanumeric() || c == '_' {
                word.push(c);
                continue;
            }
            if !word.is_empty() {
                out.push(std::mem::take(&mut word));
            }
            if !c.is_whitespace() {
                out.push(c.to_string());
            }
        }
        if !word.is_empty() {
            out.push(word);
        }
        out
    }

    /// Every way `src` adds a `Duration` to an `Instant` other than
    /// `checked_add` (R6-A-IN-03). Bindings are collected from
    /// `let [mut] <name> [: <type>] = [tokio::time:: | std::time::]Instant::now();`
    /// and then `<name> +` (which covers `+=`) and `<name>.add(` are
    /// forbidden, as are `Instant::now() +` and `Instant::now().add(` under
    /// any path prefix. `checked_add` is a method call and matches neither.
    fn unchecked_instant_add(src: &str) -> Vec<String> {
        const NOW: [&str; 6] = ["Instant", ":", ":", "now", "(", ")"];
        const INITS: [&str; 3] = [
            "Instant::now()",
            "tokio::time::Instant::now()",
            "std::time::Instant::now()",
        ];
        let t = tokens(src);
        let seq = |i: usize, pat: &[&str]| -> bool {
            pat.iter()
                .enumerate()
                .all(|(k, p)| t.get(i + k).is_some_and(|x| x == p))
        };
        let mut bindings: Vec<String> = Vec::new();
        for i in 0..t.len() {
            if t[i] != "let" {
                continue;
            }
            let mut j = i + 1;
            if t.get(j).is_some_and(|x| x == "mut") {
                j += 1;
            }
            let Some(name) = t.get(j) else { continue };
            let Some(eq) = (j..t.len()).find(|&k| t[k] == "=" || t[k] == ";") else {
                continue;
            };
            if t[eq] != "=" || t.get(eq + 1).is_some_and(|x| x == "=") {
                continue;
            }
            let Some(semi) = (eq..t.len()).find(|&k| t[k] == ";") else {
                continue;
            };
            if INITS.contains(&t[eq + 1..semi].concat().as_str()) {
                bindings.push(name.clone());
            }
        }
        let mut found = Vec::new();
        for i in 0..t.len() {
            if seq(i, &NOW) {
                let after = i + NOW.len();
                if seq(after, &["+"]) {
                    found.push("Instant::now() +".to_string());
                }
                if seq(after, &[".", "add", "("]) {
                    found.push("Instant::now().add(".to_string());
                }
            }
            // `.b` is a field or method of another value, not the binding.
            if i > 0 && t[i - 1] == "." {
                continue;
            }
            for b in &bindings {
                if seq(i, &[b.as_str(), "+"]) {
                    found.push(format!("binding `{b}` from Instant::now(): `{b} +`"));
                }
                if seq(i, &[b.as_str(), ".", "add", "("]) {
                    found.push(format!("binding `{b}` from Instant::now(): `{b}.add(`"));
                }
            }
        }
        found
    }

    /// Secondary guard (structural): no `Duration` is added to an `Instant`
    /// in oauth2.rs's production code except through `checked_add`, in any
    /// spelling [`unchecked_instant_add`] knows (a `let` binding of
    /// `Instant::now()` then `+`, `+=` or `.add(`, or `Instant::now()`
    /// directly), and no `- now_ts` in spiffe.rs's. The behaviour tests
    /// above are the primary guards; this is a spelling guard only.
    #[test]
    fn time_arithmetic_checked_structurally() {
        let oauth2 = production_part(include_str!("oauth2.rs"));
        let spiffe = production_part(include_str!("spiffe.rs"));
        assert!(
            oauth2.contains("async fn exchange_assertion_for_token(")
                && oauth2.contains("fn still_fresh(")
                && oauth2.contains("Instant::now().checked_add(")
                && !oauth2.contains("fn time_arithmetic_checked_structurally"),
            "non-vacuity: oauth2.rs production part"
        );
        assert!(
            spiffe.contains("pub fn delegation_from_jwt(")
                && spiffe.contains("fn remaining_secs(")
                && !spiffe.contains("fn spiffe_remaining_checked"),
            "non-vacuity: spiffe.rs production part"
        );
        let found = unchecked_instant_add(&oauth2);
        assert!(
            found.is_empty(),
            "unchecked Instant + Duration in oauth2.rs production code: {found:?}"
        );
        let spiffe = no_ws(&spiffe);
        assert!(
            !spiffe.contains("-now_ts"),
            "unchecked `- now_ts` in spiffe.rs production code"
        );
        assert!(spiffe.contains("checked_sub(now_ts)"));

        // The matcher catches every spelling, one by one, in any spacing.
        for probe in [
            "let now = Instant::now();\nlet t = now + d;",
            "let mut now = Instant::now();\nnow += d;",
            "let now = Instant::now(); let t = now.add(d);",
            "let now: Instant = std::time::Instant::now();\nlet t = now\n    + d;",
            "let t = Instant::now() + d;",
            "let t = Instant::now()\n        + expires_in;",
            "let t = Instant::now().add(d);",
            "let t = tokio::time::Instant::now() + d;",
            "let now = tokio::time::Instant::now();\nlet t = now + d;",
        ] {
            assert!(
                !unchecked_instant_add(probe).is_empty(),
                "matcher missed {probe:?}"
            );
        }
        // The checked spellings, and look-alike names, are not flagged.
        for ok in [
            "let now = Instant::now();\nlet t = now.checked_add(d);",
            "let t = Instant::now().checked_add(d);",
            "let now = Instant::now();\nlet t = snow + d; let u = self.now + d;",
            "let now = Instant::now().checked_add(d);\nlet t = now;",
        ] {
            let found = unchecked_instant_add(ok);
            assert!(found.is_empty(), "false positive {found:?} on {ok:?}");
        }
        assert!(no_ws("let remaining = exp_ts - now_ts;").contains("-now_ts"));
    }

    // ── Helpers ──────────────────────────────────────────────────────────

    /// Build a `TokenCache` with a pre-populated token for unit tests.
    /// The `exchange_token` config points to a non-routable address so any
    /// actual exchange attempt will fail (which is fine — we test cache logic).
    fn make_test_cache(token: &str, ttl: Duration) -> TokenCache {
        let config = OAuth2ExchangeConfig {
            token_url: "https://127.0.0.1:1/oauth/token".to_string(),
            client_id: Zeroizing::new("test-client".to_string()),
            client_secret: Zeroizing::new("test-secret".to_string()),
            scope: String::new(),
        };

        // Build a minimal TLS connector (never actually used in these tests).
        let mut root_store = rustls::RootCertStore::empty();
        root_store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        let tls_config = rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(root_store)
        .with_no_client_auth();
        let tls_connector = TlsConnector::from(Arc::new(tls_config));

        TokenCache {
            token: Arc::new(RwLock::new(CachedToken {
                access_token: Zeroizing::new(token.to_string()),
                expires_at: Instant::now() + ttl,
            })),
            config,
            tls_connector,
        }
    }

    // ── validate_token_url_scheme (shared by exchange_token and
    //    exchange_jwt_assertion — Task 1 acceptance criterion) ────────────
    //
    // exchange_jwt_assertion cannot be exercised directly in a unit test:
    // it fetches the JWT-SVID via `jwt_source.fetch_token()` BEFORE
    // validating the token_url scheme (matching upstream c831dade's exact
    // ordering), and `SpiffeJwtSource` has no test-only constructor that
    // bypasses a live SPIRE Workload API connection (see spiffe.rs's own
    // `test_jwt_source_fails_closed_on_missing_socket`). These tests
    // exercise `validate_token_url_scheme` directly instead — the exact
    // function both `exchange_token` and `exchange_jwt_assertion` delegate
    // to for this check, so the rejection behavior under test is identical.

    #[test]
    fn test_validate_token_url_scheme_accepts_https() {
        let url = url::Url::parse("https://auth.example.com/oauth/token").unwrap();
        let is_https = validate_token_url_scheme(&url).expect("https should be accepted");
        assert!(is_https);
    }

    #[test]
    fn test_validate_token_url_scheme_accepts_loopback_http() {
        // Matches exchange_token's existing loopback check exactly (verbatim
        // from upstream c831dade): `localhost` and IPv4 loopback are covered.
        // IPv6 `[::1]` is NOT special-cased by that check (Url::host_str()
        // returns the bracketed form for IPv6 hosts, which does not parse as
        // an IpAddr) — an inherited limitation from upstream's own logic,
        // not something this plan's absorb introduces or is scoped to fix.
        for token_url in ["http://localhost:8080/token", "http://127.0.0.1:8080/token"] {
            let url = url::Url::parse(token_url).unwrap();
            let is_https = validate_token_url_scheme(&url).unwrap_or_else(|e| {
                panic!("loopback http should be accepted for {token_url}: {e}")
            });
            assert!(!is_https);
        }
    }

    #[test]
    fn test_validate_token_url_scheme_rejects_non_loopback_http() {
        let token_url = "http://auth.example.com/oauth/token";
        let url = url::Url::parse(token_url).unwrap();
        let err = validate_token_url_scheme(&url).unwrap_err();
        match err {
            ProxyError::OAuth2Exchange(msg) => {
                assert!(
                    msg.contains("https://"),
                    "error should explain https:// is required: {msg}"
                );
            }
            other => panic!("expected ProxyError::OAuth2Exchange, got {other:?}"),
        }
    }

    #[test]
    fn test_validate_token_url_scheme_rejects_other_scheme() {
        let token_url = "ftp://auth.example.com/oauth/token";
        let url = url::Url::parse(token_url).unwrap();
        let err = validate_token_url_scheme(&url).unwrap_err();
        assert!(matches!(err, ProxyError::OAuth2Exchange(_)));
    }

    // ── WR-02: token endpoint errors / bodies never reach errors or logs ──

    fn wr02_connector() -> TlsConnector {
        let mut root_store = rustls::RootCertStore::empty();
        root_store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        let tls_config = rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(root_store)
        .with_no_client_auth();
        TlsConnector::from(Arc::new(tls_config))
    }

    fn wr02_cache(token_url: &str) -> TokenCache {
        TokenCache {
            token: Arc::new(RwLock::new(CachedToken {
                access_token: Zeroizing::new("stale".to_string()),
                // Already expired so get_or_refresh attempts an exchange.
                expires_at: Instant::now() - Duration::from_secs(10),
            })),
            config: OAuth2ExchangeConfig {
                token_url: token_url.to_string(),
                client_id: Zeroizing::new("cid".to_string()),
                client_secret: Zeroizing::new("csec".to_string()),
                scope: String::new(),
            },
            tls_connector: wr02_connector(),
        }
    }

    #[tokio::test]
    async fn wr02_oauth2_token_url_error_lacks_secret() {
        let (events, _guard) = crate::reverse::wr02_capture::install();
        for token_url in [
            "https://user:SECRET@host:badport/?k=SECRET",
            "http://user:SECRET@auth.example.com/oauth/token?k=SECRET",
            "ftp://user:SECRET@auth.example.com/oauth/token?k=SECRET",
        ] {
            let cache = wr02_cache(token_url);
            let err = exchange_token(&cache.config, &cache.tls_connector)
                .await
                .expect_err(token_url);
            let msg = err.to_string();
            assert!(!msg.contains("SECRET"), "{token_url}: {msg}");
            if token_url.starts_with("http:") {
                assert!(msg.contains("https://"), "hint must survive: {msg}");
            }
            // The refresh path logs the error at warn!; same URL, same rule.
            let _ = cache.get_or_refresh().await;
        }
        crate::reverse::wr02_capture::assert_clean(&events, &["SECRET"]);
    }

    #[tokio::test]
    async fn wr02_oauth2_error_body_not_logged() {
        let (events, _guard) = crate::reverse::wr02_capture::install();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            use std::io::{Read, Write};
            for _ in 0..2 {
                let Ok((mut conn, _)) = listener.accept() else {
                    return;
                };
                let mut buf = [0u8; 4096];
                let _ = conn.read(&mut buf);
                let body = r#"{"error":"invalid_client","detail":"SECRET-BODY"}"#;
                let _ = conn.write_all(
                    format!(
                        "HTTP/1.1 400 Bad Request\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    )
                    .as_bytes(),
                );
            }
        });
        let cache = wr02_cache(&format!("http://127.0.0.1:{port}/token"));
        let err = exchange_token(&cache.config, &cache.tls_connector)
            .await
            .expect_err("400 must fail");
        let msg = err.to_string();
        assert!(msg.contains("400"), "status must be reported: {msg}");
        assert!(!msg.contains("SECRET-BODY"), "body leaked: {msg}");
        // The refresh path logs the same error at warn!.
        let _ = cache.get_or_refresh().await;
        server.join().unwrap();
        let captured = crate::reverse::wr02_capture::snapshot(&events);
        assert!(
            captured.iter().any(|l| l.contains("refresh failed")),
            "warn! sink not exercised: {captured:?}"
        );
        crate::reverse::wr02_capture::assert_clean(&events, &["SECRET-BODY"]);
    }

    const ASSERTION: &str = "ASSERTION-SENTINEL-VALUE";
    const TOKEN: &str = "TOKEN-SENTINEL-VALUE";

    /// Serve one canned response; for loopback tests of the jwt-bearer exchange.
    fn serve_once(response: String) -> (u16, std::thread::JoinHandle<()>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let h = std::thread::spawn(move || {
            use std::io::{Read, Write};
            let Ok((mut conn, _)) = listener.accept() else {
                return;
            };
            let mut buf = [0u8; 4096];
            let _ = conn.read(&mut buf);
            let _ = conn.write_all(response.as_bytes());
        });
        (port, h)
    }

    /// The SPIFFE cache logs exchange errors at warn! (see get_or_refresh);
    /// emit the same event so the capture sink is exercised by the error text.
    fn log_like_refresh(e: &ProxyError) {
        warn!(
            "OAuth2 jwt-bearer token refresh failed, returning stale token: {}",
            e
        );
    }

    fn http_response(status: &str, body: &str) -> String {
        format!(
            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
    }

    #[tokio::test]
    async fn wr02_jwt_assertion_invalid_token_url_lacks_secret() {
        let (events, _guard) = crate::reverse::wr02_capture::install();
        for token_url in [
            "http://auth.example.com/token", // non-loopback http
            "https://host:badport/token",    // unparsable
        ] {
            let err = exchange_assertion_for_token(
                Zeroizing::new(ASSERTION.to_string()),
                "spiffe://x/y".to_string(),
                token_url,
                &[],
                &wr02_connector(),
            )
            .await
            .expect_err(token_url);
            let msg = err.to_string();
            log_like_refresh(&err);
            assert!(!msg.contains(ASSERTION), "{token_url}: {msg}");
            assert!(!msg.contains(TOKEN), "{token_url}: {msg}");
        }
        crate::reverse::wr02_capture::assert_clean(&events, &[ASSERTION, TOKEN]);
    }

    #[tokio::test]
    async fn wr02_jwt_assertion_error_status_body_not_echoed() {
        let (events, _guard) = crate::reverse::wr02_capture::install();
        let body = format!(r#"{{"error":"invalid_grant","echo":"{ASSERTION}","t":"{TOKEN}"}}"#);
        let (port, server) = serve_once(http_response("401 Unauthorized", &body));
        let err = exchange_assertion_for_token(
            Zeroizing::new(ASSERTION.to_string()),
            "spiffe://x/y".to_string(),
            &format!("http://127.0.0.1:{port}/token"),
            &[],
            &wr02_connector(),
        )
        .await
        .expect_err("401 must fail");
        server.join().unwrap();
        let msg = err.to_string();
        log_like_refresh(&err);
        assert!(msg.contains("401"), "status must be reported: {msg}");
        assert!(!msg.contains(ASSERTION), "assertion leaked: {msg}");
        assert!(!msg.contains(TOKEN), "token leaked: {msg}");
        crate::reverse::wr02_capture::assert_clean(&events, &[ASSERTION, TOKEN]);
    }

    #[tokio::test]
    async fn wr02_jwt_assertion_malformed_json_not_echoed() {
        let (events, _guard) = crate::reverse::wr02_capture::install();
        let body = format!(r#"{{"access_token":"{TOKEN}", "echo":"{ASSERTION}" "#);
        let (port, server) = serve_once(http_response("200 OK", &body));
        let err = exchange_assertion_for_token(
            Zeroizing::new(ASSERTION.to_string()),
            "spiffe://x/y".to_string(),
            &format!("http://127.0.0.1:{port}/token"),
            &[],
            &wr02_connector(),
        )
        .await
        .expect_err("malformed JSON must fail");
        server.join().unwrap();
        let msg = err.to_string();
        log_like_refresh(&err);
        assert!(matches!(err, ProxyError::OAuth2Exchange(_)), "{msg}");
        assert!(!msg.contains(ASSERTION), "assertion leaked: {msg}");
        assert!(!msg.contains(TOKEN), "token leaked: {msg}");
        crate::reverse::wr02_capture::assert_clean(&events, &[ASSERTION, TOKEN]);
    }

    // ── #1976: chunked token responses; #1913: jwt-bearer token_url query ──

    /// Frame `body` as a `Transfer-Encoding: chunked` 200 response, splitting
    /// the body into two chunks.
    fn chunked_response(body: &str) -> String {
        let mid = body.len() / 2;
        let (a, b) = body.split_at(mid);
        format!(
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n{:x}\r\n{}\r\n{:x}\r\n{}\r\n0\r\n\r\n",
            a.len(),
            a,
            b.len(),
            b
        )
    }

    const CHUNKED_TOKEN_JSON: &str =
        r#"{"access_token":"TOKEN-SENTINEL-VALUE","token_type":"Bearer","expires_in":1234}"#;

    async fn exchange_cc(response: String) -> Result<(Zeroizing<String>, Duration)> {
        let (port, server) = serve_once(response);
        let cache = wr02_cache(&format!("http://127.0.0.1:{port}/token"));
        let r = exchange_token(&cache.config, &cache.tls_connector).await;
        server.join().unwrap();
        r
    }

    async fn exchange_jwt(response: String) -> Result<(Zeroizing<String>, Duration, String)> {
        let (port, server) = serve_once(response);
        let r = exchange_assertion_for_token(
            Zeroizing::new(ASSERTION.to_string()),
            "spiffe://x/y".to_string(),
            &format!("http://127.0.0.1:{port}/token"),
            &[],
            &wr02_connector(),
        )
        .await;
        server.join().unwrap();
        r
    }

    fn assert_no_leak(msg: &str) {
        assert!(!msg.contains(TOKEN), "token leaked: {msg}");
        assert!(!msg.contains(ASSERTION), "assertion leaked: {msg}");
        assert!(!msg.contains("access_token"), "body leaked: {msg}");
    }

    #[tokio::test]
    async fn chunked_client_credentials_token_response_is_decoded() {
        let (tok, ttl) = exchange_cc(chunked_response(CHUNKED_TOKEN_JSON))
            .await
            .expect("chunked response must decode");
        assert_eq!(tok.as_str(), TOKEN);
        assert_eq!(ttl, Duration::from_secs(1234));
    }

    #[tokio::test]
    async fn chunked_jwt_bearer_token_response_is_decoded() {
        let (tok, ttl, id) = exchange_jwt(chunked_response(CHUNKED_TOKEN_JSON))
            .await
            .expect("chunked response must decode");
        assert_eq!(tok.as_str(), TOKEN);
        assert_eq!(ttl, Duration::from_secs(1234));
        assert_eq!(id, "spiffe://x/y");
    }

    #[tokio::test]
    async fn chunked_malformed_and_truncated_token_responses_fail_without_echo() {
        // Identity JSON body mislabelled as chunked: the "chunk-size line" is
        // the token JSON itself and must never be echoed.
        let mislabelled = format!(
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n{CHUNKED_TOKEN_JSON}\r\n"
        );
        // Declares 0x40 bytes but supplies fewer, with no terminator.
        let truncated = format!(
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n40\r\n{}",
            &CHUNKED_TOKEN_JSON[..20]
        );
        for resp in [mislabelled, truncated] {
            let e1 = exchange_cc(resp.clone()).await.expect_err("must fail");
            let m1 = e1.to_string();
            assert!(
                m1.contains("chunked"),
                "must be a chunked-class error: {m1}"
            );
            assert_no_leak(&m1);
            let e2 = exchange_jwt(resp).await.expect_err("must fail");
            let m2 = e2.to_string();
            assert!(
                m2.contains("chunked"),
                "must be a chunked-class error: {m2}"
            );
            assert_no_leak(&m2);
        }
    }

    /// Oversize chunked body is rejected on both paths. Characterization:
    /// the raw-size guard in `read_http_response` already rejects this on the
    /// pre-change fork; kept so the decoded-size check cannot regress it.
    #[tokio::test]
    async fn chunked_oversize_token_response_is_rejected() {
        let big = "A".repeat(MAX_TOKEN_RESPONSE + 1024);
        let resp = format!(
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n{:x}\r\n{}\r\n0\r\n\r\n",
            big.len(),
            big
        );
        let m1 = exchange_cc(resp.clone())
            .await
            .expect_err("oversize must fail")
            .to_string();
        assert!(m1.contains("exceeds"), "{m1}");
        let m2 = exchange_jwt(resp)
            .await
            .expect_err("oversize must fail")
            .to_string();
        assert!(m2.contains("exceeds"), "{m2}");
    }

    /// D-26 characterization: green on the pre-change fork by design (already
    /// present); excepted from RED-first. The jwt-bearer `token_url` query
    /// string must reach the wire (#1913).
    #[tokio::test]
    async fn jwt_bearer_token_url_query_reaches_the_wire() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            use std::io::{Read, Write};
            let (mut conn, _) = listener.accept().unwrap();
            let mut buf = [0u8; 8192];
            let n = conn.read(&mut buf).unwrap();
            let _ = conn.write_all(http_response("200 OK", CHUNKED_TOKEN_JSON).as_bytes());
            String::from_utf8_lossy(&buf[..n]).to_string()
        });
        let r = exchange_assertion_for_token(
            Zeroizing::new(ASSERTION.to_string()),
            "spiffe://x/y".to_string(),
            &format!("http://127.0.0.1:{port}/token?tenant=abc"),
            &[],
            &wr02_connector(),
        )
        .await;
        let wire = server.join().unwrap();
        assert!(r.is_ok(), "exchange should succeed: {r:?}");
        assert!(
            wire.starts_with("POST /token?tenant=abc HTTP/1.1\r\n"),
            "query string must reach the wire, got: {wire:?}"
        );
    }

    // ── Plan 126.1-50: zeroizing, exact-size token exchange ─────────────

    /// The client-credentials body as the pre-126.1-50 code built it.
    fn old_cc_body(client_id: &str, client_secret: &str, scope: &str) -> String {
        let mut body = format!(
            "grant_type=client_credentials&client_id={}&client_secret={}",
            urlencoding::encode(client_id),
            urlencoding::encode(client_secret),
        );
        if !scope.is_empty() {
            body.push_str(&format!("&scope={}", urlencoding::encode(scope)));
        }
        body
    }

    /// The jwt-bearer body as the pre-126.1-50 code built it.
    fn old_assertion_body(assertion: &str, extra_params: &[(String, String)]) -> String {
        let mut body = format!(
            "grant_type={}&client_assertion_type={}&assertion={}",
            urlencoding::encode("urn:ietf:params:oauth:grant-type:jwt-bearer"),
            urlencoding::encode("urn:ietf:params:oauth:client-assertion-type:jwt-bearer"),
            urlencoding::encode(assertion),
        );
        for (k, v) in extra_params {
            body.push_str(&format!(
                "&{}={}",
                urlencoding::encode(k),
                urlencoding::encode(v)
            ));
        }
        body
    }

    /// The request (head + body) as the pre-126.1-50 code built it, for both
    /// grants (the two `format!` strings were identical).
    fn old_request(path_with_query: &str, host: &str, body: &str) -> String {
        format!(
            "POST {} HTTP/1.1\r\n\
             Host: {}\r\n\
             Content-Type: application/x-www-form-urlencoded\r\n\
             Content-Length: {}\r\n\
             Accept: application/json\r\n\
             Connection: close\r\n\
             \r\n\
             {}",
            path_with_query,
            host,
            body.len(),
            body
        )
    }

    fn assert_exact(s: &Zeroizing<String>, what: &str) {
        assert_eq!(
            s.capacity(),
            s.len(),
            "{what}: not exact-size (capacity {}, len {})",
            s.capacity(),
            s.len()
        );
    }

    #[test]
    fn oauth2_request_body_exact_and_identical() {
        let long_secret = format!("{}&=?#/ %+", "s".repeat(1000));
        let cc_cases: &[(&str, &str, &str)] = &[
            ("my-client", "s3cret!", "read write"),
            ("cid", "csec", ""),
            ("a b&c=d", "p@ss/w?rd#%+=&", "scope:x y/z"),
            ("кли\u{0435}нт", "秘密\u{1F511}", "\u{00FC}ber"),
            ("", "", ""),
            ("-_.~", "AZaz09-_.~", "-"),
            ("id", long_secret.as_str(), "a b"),
        ];
        for (id, secret, scope) in cc_cases {
            let body = build_token_request_body(id, secret, scope).unwrap();
            assert_eq!(
                body.as_str(),
                old_cc_body(id, secret, scope),
                "{id:?}/{scope:?}: body differs"
            );
            assert_exact(&body, "client-credentials body");
        }

        let p = |k: &str, v: &str| (k.to_string(), v.to_string());
        let extras: Vec<Vec<(String, String)>> = vec![
            vec![],
            vec![p("audience", "https://api.example.com/v1?x=1&y=2")],
            vec![
                p("scope", "read write"),
                p("resource", "urn:x:\u{00E9}t\u{00E9}"),
                p("k&=", "v #%+"),
            ],
        ];
        for assertion in ["eyJhbGciOiJFUzI1NiJ9.eyJzdWIiOiJ4In0.sig-_", "a+b/c=", ""] {
            for extra in &extras {
                let body = build_assertion_request_body(assertion, extra).unwrap();
                assert_eq!(
                    body.as_str(),
                    old_assertion_body(assertion, extra),
                    "{assertion:?} with {} extra params: body differs",
                    extra.len()
                );
                assert_exact(&body, "jwt-bearer body");
            }
        }
    }

    #[test]
    fn oauth2_request_head_exact() {
        let bodies: Vec<String> = [0usize, 1, 9, 10, 99, 100, 999, 1000, 4097]
            .iter()
            .map(|n| "b".repeat(*n))
            .collect();
        let targets: &[(&str, Option<&str>, &str)] = &[
            ("/token", None, "127.0.0.1"),
            ("/oauth/token", Some("tenant=abc&x=1"), "auth.example.com"),
            ("/", Some(""), "[::1]"),
            ("/a/b", Some("q=%20"), "localhost"),
        ];
        for (path, query, host) in targets {
            let path_with_query = match query {
                Some(q) => format!("{path}?{q}"),
                None => (*path).to_string(),
            };
            for body in &bodies {
                let req = build_token_http_request(path, *query, host, body).unwrap();
                assert_eq!(
                    req.as_str(),
                    old_request(&path_with_query, host, body),
                    "{path_with_query} {host} body len {}: request differs",
                    body.len()
                );
                assert_exact(&req, "request");
            }
        }
    }

    /// Accept one connection, read the whole request (head + Content-Length
    /// body), answer with `response`, return the request bytes.
    fn serve_capture(response: String) -> (u16, std::thread::JoinHandle<Vec<u8>>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let h = std::thread::spawn(move || {
            use std::io::{Read, Write};
            let (mut conn, _) = listener.accept().unwrap();
            let mut got = Vec::new();
            let mut buf = [0u8; 4096];
            loop {
                let n = conn.read(&mut buf).unwrap();
                if n == 0 {
                    break;
                }
                got.extend_from_slice(&buf[..n]);
                if let Some(h) = got.windows(4).position(|w| w == b"\r\n\r\n") {
                    let head = String::from_utf8_lossy(&got[..h]).to_string();
                    let cl = head
                        .lines()
                        .find_map(|l| l.strip_prefix("Content-Length: "))
                        .map_or(0, |v| v.parse::<usize>().unwrap());
                    if got.len() >= h + 4 + cl {
                        break;
                    }
                }
            }
            let _ = conn.write_all(response.as_bytes());
            got
        });
        (port, h)
    }

    /// Both grants put exactly the pre-126.1-50 bytes on the wire.
    #[tokio::test]
    async fn oauth2_request_wire_bytes_unchanged() {
        let (port, server) = serve_capture(http_response("200 OK", CHUNKED_TOKEN_JSON));
        let mut cache = wr02_cache(&format!("http://127.0.0.1:{port}/token?tenant=abc"));
        cache.config.client_secret = Zeroizing::new("p@ss w&rd".to_string());
        cache.config.scope = "read write".to_string();
        let (tok, _) = exchange_token(&cache.config, &cache.tls_connector)
            .await
            .unwrap();
        assert_eq!(tok.as_str(), TOKEN);
        let wire = server.join().unwrap();
        let expected = old_request(
            "/token?tenant=abc",
            "127.0.0.1",
            &old_cc_body("cid", "p@ss w&rd", "read write"),
        );
        assert_eq!(String::from_utf8(wire).unwrap(), expected);

        let extra = vec![("audience".to_string(), "x y".to_string())];
        let (port, server) = serve_capture(http_response("200 OK", CHUNKED_TOKEN_JSON));
        let (tok, _, id) = exchange_assertion_for_token(
            Zeroizing::new(ASSERTION.to_string()),
            "spiffe://x/y".to_string(),
            &format!("http://127.0.0.1:{port}"),
            &extra,
            &wr02_connector(),
        )
        .await
        .unwrap();
        assert_eq!(tok.as_str(), TOKEN);
        assert_eq!(id, "spiffe://x/y");
        let wire = server.join().unwrap();
        let expected = old_request("/", "127.0.0.1", &old_assertion_body(ASSERTION, &extra));
        assert_eq!(String::from_utf8(wire).unwrap(), expected);
    }

    /// The access token leaves the parsed response by MOVE: the returned
    /// buffer is the JSON slot's own allocation and the slot is left empty.
    #[test]
    fn oauth2_access_token_is_moved() {
        let mut value: serde_json::Value = serde_json::from_str(CHUNKED_TOKEN_JSON).unwrap();
        let before = value["access_token"].as_str().unwrap().as_ptr();
        let tok = take_access_token(&mut value).unwrap();
        assert_eq!(tok.as_str(), TOKEN);
        assert_eq!(tok.as_ptr(), before, "the token was copied, not moved");
        assert_eq!(value["access_token"].as_str(), Some(""));
        // Missing and non-string tokens are still refused.
        for json in [r#"{"expires_in":1}"#, r#"{"access_token":7}"#, "[]"] {
            let mut v: serde_json::Value = serde_json::from_str(json).unwrap();
            let err = take_access_token(&mut v).unwrap_err().to_string();
            assert!(err.contains("access_token"), "{json}: {err}");
        }
    }

    /// An `AsyncRead` that returns `chunks` one per read, then EOF.
    struct ScriptedReader {
        chunks: std::collections::VecDeque<Vec<u8>>,
    }

    impl ScriptedReader {
        fn new(bytes: &[u8], sizes: &[usize]) -> Self {
            let mut chunks = std::collections::VecDeque::new();
            let mut at = 0;
            let mut i = 0;
            while at < bytes.len() {
                let n = sizes[i % sizes.len()].min(bytes.len() - at);
                chunks.push_back(bytes[at..at + n].to_vec());
                at += n;
                i += 1;
            }
            Self { chunks }
        }
    }

    impl tokio::io::AsyncRead for ScriptedReader {
        fn poll_read(
            mut self: std::pin::Pin<&mut Self>,
            _cx: &mut std::task::Context<'_>,
            buf: &mut tokio::io::ReadBuf<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            if let Some(mut c) = self.chunks.pop_front() {
                let n = c.len().min(buf.remaining());
                buf.put_slice(&c[..n]);
                if n < c.len() {
                    let rest = c.split_off(n);
                    self.chunks.push_front(rest);
                }
            }
            std::task::Poll::Ready(Ok(()))
        }
    }

    /// The pre-126.1-50 reader (plain `Vec` growth), as the reference.
    async fn old_read_http_response<S: tokio::io::AsyncRead + Unpin>(
        stream: &mut S,
    ) -> Result<Vec<u8>> {
        let mut buf = Vec::with_capacity(4096);
        let mut tmp = [0u8; 4096];
        loop {
            let n = stream
                .read(&mut tmp)
                .await
                .map_err(|e| ProxyError::OAuth2Exchange(format!("read response: {}", e)))?;
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&tmp[..n]);
            if buf.len() > MAX_TOKEN_RESPONSE {
                return Err(ProxyError::OAuth2Exchange(format!(
                    "token response exceeds {} bytes",
                    MAX_TOKEN_RESPONSE
                )));
            }
        }
        Ok(buf)
    }

    #[tokio::test]
    async fn oauth2_read_response_zeroizing() {
        let body = format!(
            r#"{{"access_token":"{TOKEN}","pad":"{}","expires_in":60}}"#,
            "p".repeat(9000)
        );
        let response = http_response("200 OK", &body).into_bytes();
        let scripts: &[&[usize]] = &[&[1], &[4096], &[1, 4095, 4096, 7, 3000, 2]];
        for sizes in scripts {
            let mut r = ScriptedReader::new(&response, sizes);
            let got: Zeroizing<Vec<u8>> = read_http_response(&mut r).await.unwrap();
            let mut r = ScriptedReader::new(&response, sizes);
            let old = old_read_http_response(&mut r).await.unwrap();
            assert_eq!(got.as_slice(), old.as_slice(), "{sizes:?}: bytes differ");
            assert_eq!(got.as_slice(), response.as_slice(), "{sizes:?}");
            // The identity JSON body is a view of the zeroizing response
            // buffer, not a copy of it.
            match token_response_body(&got).unwrap() {
                TokenJsonBody::Identity(json) => {
                    let range = got.as_ptr_range();
                    assert!(range.contains(&json.as_ptr()), "{sizes:?}: body copied");
                    assert_eq!(json, body);
                }
                TokenJsonBody::Decoded(_) => panic!("identity response decoded as chunked"),
            }
        }

        // The size cap is unchanged: MAX_TOKEN_RESPONSE bytes read, one more
        // byte is refused (by both readers, with the same error).
        for sizes in [&[1usize][..], &[4096], &[3000, 1, 4096]] {
            let at_cap = vec![b'x'; MAX_TOKEN_RESPONSE];
            let got = read_http_response(&mut ScriptedReader::new(&at_cap, sizes))
                .await
                .unwrap();
            assert_eq!(got.len(), MAX_TOKEN_RESPONSE);
            let over = vec![b'x'; MAX_TOKEN_RESPONSE + 1];
            let err = read_http_response(&mut ScriptedReader::new(&over, sizes))
                .await
                .unwrap_err()
                .to_string();
            assert!(err.contains("exceeds"), "{sizes:?}: {err}");
            let old_err = old_read_http_response(&mut ScriptedReader::new(&over, sizes))
                .await
                .unwrap_err()
                .to_string();
            assert_eq!(err, old_err, "{sizes:?}");
        }
    }
}
