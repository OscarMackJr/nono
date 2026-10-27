//! Credential loading and management for reverse proxy mode.
//!
//! Loads API credentials from the system keystore or 1Password at proxy startup.
//! Credentials are stored in `Zeroizing<String>` and injected into
//! requests via headers, URL paths, query parameters, or Basic Auth.
//! The sandboxed agent never sees the real credentials.
//!
//! Every copy of a credential this crate builds is created in place at its
//! exact final capacity (no `format!` temporary, no growth), so zeroizing on
//! drop really clears every heap copy (R2-A-WR-03, R3-A-WR-04). The request
//! head that carries the credential is assembled the same way in `reverse.rs`,
//! and the per-request forward-path check normalizes through
//! `config::normalize_path_zeroizing`.
//!
//! The load-time `url_path` probe (`validate_substituted_url_path`: the real
//! credential spliced into the replacement template) is handed to
//! `config::path_is_ambiguous`, which is a NON-COPYING consumer
//! (R4-A-WR-02): a case-insensitive byte-window compare instead of
//! `to_ascii_lowercase`, the shared zeroizing decode
//! `config::decode_path_zeroizing`, and borrowed dot-segment resolution. The
//! `url_path_has_dot_segment` / `url_path_empty_segments` checks borrow only.
//!
//! The complete list of copies that remain lives in
//! proj/AGENT-KEY-SESSION-CONTRACT.md section 3 (e); this doc does not repeat
//! it (R5-A-IN-04).
//!
//! The capacity tests (`credential_load_zeroize_*`) are the primary guard on
//! this property; the structural scanner in `reverse.rs` is a secondary one.
//!
//! Route-level configuration (upstream URL, L7 endpoint rules, custom TLS CA)
//! is handled by [`crate::route::RouteStore`], which loads independently of
//! credentials. This module handles only credential-specific concerns.

use crate::config::{
    path_is_ambiguous, url_path_empty_segments, url_path_has_dot_segment, ClientAssertionConfig,
    InjectMode, RouteConfig,
};
use crate::diagnostic::ProxyDiagnostic;
use crate::error::{ProxyError, Result};
use base64::Engine;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use tokio_rustls::TlsConnector;
use tracing::{debug, warn};
use zeroize::Zeroizing;

/// Exact-capacity `Zeroizing` copy of a secret (no growth, no temporary).
fn copy_secret_exact(secret: &str) -> Result<Zeroizing<String>> {
    let mut out = Zeroizing::new(String::new());
    out.try_reserve_exact(secret.len())
        .map_err(|_| ProxyError::Credential("credential too large to hold".to_string()))?;
    out.push_str(secret);
    Ok(out)
}

/// Build `Bearer <key>` in place at capacity `7 + key.len()` (R2-A-WR-03):
/// no `format!` temporary and no reallocation, so no unzeroed copy of the
/// key is left in freed heap.
fn build_bearer_value(secret: &str) -> Result<Zeroizing<String>> {
    const PREFIX: &str = "Bearer ";
    let total = PREFIX
        .len()
        .checked_add(secret.len())
        .ok_or_else(|| ProxyError::Credential("credential too large to hold".to_string()))?;
    let mut out = Zeroizing::new(String::new());
    out.try_reserve_exact(total)
        .map_err(|_| ProxyError::Credential("credential too large to hold".to_string()))?;
    out.push_str(PREFIX);
    out.push_str(secret);
    Ok(out)
}

/// Substitute `secret` for every `{}` in `format` in place at the exact final
/// capacity (replaces `str::replace`, whose result grows and leaves freed
/// copies).
fn build_header_value(format: &str, secret: &str) -> Result<Zeroizing<String>> {
    let pieces = format.matches("{}").count();
    let too_large = || ProxyError::Credential("credential too large to hold".to_string());
    let total = pieces
        .checked_mul(secret.len())
        .and_then(|subst| subst.checked_add(format.len().saturating_sub(pieces.saturating_mul(2))))
        .ok_or_else(too_large)?;
    let mut out = Zeroizing::new(String::new());
    out.try_reserve_exact(total).map_err(|_| too_large())?;
    for (i, piece) in format.split("{}").enumerate() {
        if i > 0 {
            out.push_str(secret);
        }
        out.push_str(piece);
    }
    Ok(out)
}

/// Build `Basic <base64(secret)>` in place: the base64 text is encoded into a
/// `Zeroizing` byte buffer of exact size, never into a plain `String`.
fn build_basic_auth_value(secret: &str) -> Result<Zeroizing<String>> {
    const PREFIX: &str = "Basic ";
    let too_large = || ProxyError::Credential("credential too large to hold".to_string());
    let enc_len = base64::encoded_len(secret.len(), true).ok_or_else(too_large)?;
    let total = PREFIX.len().checked_add(enc_len).ok_or_else(too_large)?;
    let mut encoded = Zeroizing::new(vec![0u8; enc_len]);
    let written = base64::engine::general_purpose::STANDARD
        .encode_slice(secret.as_bytes(), &mut encoded)
        .map_err(|_| ProxyError::Credential("credential encoding failed".to_string()))?;
    let text = std::str::from_utf8(&encoded[..written])
        .map_err(|_| ProxyError::Credential("credential encoding failed".to_string()))?;
    let mut out = Zeroizing::new(String::new());
    out.try_reserve_exact(total).map_err(|_| too_large())?;
    out.push_str(PREFIX);
    out.push_str(text);
    Ok(out)
}

/// Result of loading credentials at proxy startup.
#[derive(Debug)]
pub struct CredentialLoadOutcome {
    /// Loaded store; may omit routes whose credentials were unavailable.
    pub store: CredentialStore,
    /// Per-route warnings for missing or unavailable credentials.
    pub diagnostics: Vec<ProxyDiagnostic>,
}

impl CredentialLoadOutcome {
    /// Extract the store, discarding diagnostics.
    #[must_use]
    pub fn into_store(self) -> CredentialStore {
        self.store
    }
}

/// A loaded credential ready for injection.
///
/// Contains only credential-specific fields (injection mode, header name/value,
/// raw secret). Route-level configuration (upstream URL, L7 endpoint rules,
/// custom TLS CA) is stored in [`crate::route::LoadedRoute`].
pub struct LoadedCredential {
    /// Injection mode
    pub inject_mode: InjectMode,
    /// Raw credential value from keystore (for modes that need it directly)
    pub raw_credential: Zeroizing<String>,

    // --- Header mode ---
    /// Header name to inject (e.g., "Authorization")
    pub header_name: String,
    /// Formatted header value (e.g., "Bearer sk-...")
    pub header_value: Zeroizing<String>,

    // --- URL path mode ---
    /// Pattern to match in incoming path (with {} placeholder)
    pub path_pattern: Option<String>,
    /// Pattern for outgoing path (with {} placeholder)
    pub path_replacement: Option<String>,

    // --- Query param mode ---
    /// Query parameter name
    pub query_param_name: Option<String>,
}

/// Custom Debug impl that redacts secret values to prevent accidental leakage
/// in logs, panic messages, or debug output.
impl std::fmt::Debug for LoadedCredential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LoadedCredential")
            .field("inject_mode", &self.inject_mode)
            .field("raw_credential", &"[REDACTED]")
            .field("header_name", &self.header_name)
            .field("header_value", &"[REDACTED]")
            .field("path_pattern", &self.path_pattern)
            .field("path_replacement", &self.path_replacement)
            .field("query_param_name", &self.query_param_name)
            .finish()
    }
}

/// A route authenticated via the RFC 7523 jwt-bearer OAuth2 `client_assertion`
/// flow: a SPIFFE JWT-SVID is exchanged for an access token at `oauth2.token_url`,
/// and that access token (not the raw SVID) is injected into upstream requests.
///
/// OD-1 scope note: this is the narrow SPIFFE-scoped slice of the jwt-bearer
/// flow only. The general (non-SPIFFE) `client_credentials` route-wiring
/// layer that upstream's diff builds alongside this one — a parallel map,
/// route struct, and accessor for plain client_id/client_secret exchange —
/// is explicitly NOT built here: it traces to unabsorbed `b1ecbc02` and is
/// out of this plan's scope. See OD-1 in `113-03-PLAN.md` for the full
/// disposition.
pub struct SpiffeAssertionRoute {
    /// Cached, auto-refreshing OAuth2 access token, backed by a JWT-SVID
    /// assertion fetched from the SPIRE Workload API.
    pub cache: crate::oauth2::SpiffeAssertionTokenCache,
    /// Upstream URL to forward to, mirroring [`RouteConfig::upstream`].
    pub upstream: String,
    /// HTTP header name the exchanged access token is injected under,
    /// mirroring [`RouteConfig::inject_header`].
    pub inject_header: String,
}

impl std::fmt::Debug for SpiffeAssertionRoute {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let SpiffeAssertionRoute {
            cache,
            upstream,
            inject_header,
        } = self;
        fmt_spiffe_route_debug(f, cache, upstream, inject_header)
    }
}

/// Body of [`SpiffeAssertionRoute`]'s `Debug`, factored out so it is
/// unit-testable without a live SPIRE source.
pub(crate) fn fmt_spiffe_route_debug(
    f: &mut std::fmt::Formatter<'_>,
    cache: &dyn std::fmt::Debug,
    upstream: &str,
    inject_header: &str,
) -> std::fmt::Result {
    f.debug_struct("SpiffeAssertionRoute")
        .field("cache", &cache)
        .field("upstream", &crate::redact::RedactedUrl(upstream))
        .field("inject_header", &inject_header)
        .finish()
}

/// Credential store for all configured routes.
///
/// # Credential-match policy (D-20 replay of upstream f77e0e3)
///
/// Upstream `f77e0e3` ("absolute match / 2 matches = deny / no match =
/// passthrough w no creds") defines selection semantics when **multiple
/// credential routes share the same upstream host** (e.g. two GitHub
/// orgs with different tokens injected at TLS-intercept time based on
/// the inner-request path). Per D-40-B2, the fork does NOT host the
/// `tls_intercept` module that owns that selection algorithm. Instead,
/// the fork's reverse proxy is **path-prefix routed**: each request's
/// service prefix is parsed from the path (see
/// [`crate::reverse::parse_service_prefix`]) and looked up directly in
/// [`CredentialStore::get`]. The three f77e0e3 cases collapse as
/// follows in the fork's architecture:
///
/// 1. **Absolute match** — one and only one credential per service
///    prefix is structurally enforced: `credentials` is a
///    `HashMap<String, LoadedCredential>` keyed by prefix, so each
///    prefix maps to at most one credential by construction. There is
///    no path through which two `LoadedCredential` values can be
///    selected for one request.
///
/// 2. **2-match-deny** — structurally impossible in this store. The
///    upstream "ambiguous selection" case only arises when multiple
///    routes share an upstream host AND the inner-request path can
///    match more than one route's `endpoint_rules`. Both preconditions
///    require the TLS-intercept multi-route dispatch surface that the
///    fork does not have.
///
/// 3. **No match → passthrough with no credentials** — already the
///    fork's behavior: `get(&prefix)` returns `None` when no
///    credential is configured for the service prefix, and the
///    downstream reverse-proxy code path forwards the request without
///    injecting any credential header / URL transform. This is
///    semantically Option A (uniform no-creds passthrough) from the
///    Plan 40-06 D-40-B2 Windows-fallback decision: see the disposition
///    commit body for the explicit Windows-side analysis (no
///    Windows-specific credential fallback exists in the fork; Windows
///    credential injection is a transitive consequence of
///    `nono::keystore::load_secret_by_ref` using the `keyring v3`
///    crate, which is cross-platform).
#[derive(Debug)]
pub struct CredentialStore {
    /// Map from route prefix to loaded credential.
    ///
    /// Single-credential-per-prefix is a structural invariant of
    /// `HashMap`; this guarantees the f77e0e3 "absolute match" case
    /// without runtime checks.
    credentials: HashMap<String, LoadedCredential>,
    /// Map from route prefix to AWS SigV4 route (placeholder until full
    /// SigV4 signing is implemented; value is () because no runtime state
    /// is needed yet).
    aws_routes: HashMap<String, ()>,
    /// Map from route prefix to a SPIFFE-JWT-SVID-backed OAuth2 jwt-bearer
    /// assertion route (RFC 7523, NET-02/OD-1). See [`SpiffeAssertionRoute`].
    spiffe_assertion_routes: HashMap<String, SpiffeAssertionRoute>,
    /// Route prefixes that declare a direct `route.spiffe` (JWT-SVID bearer)
    /// auth source (WR-01).
    ///
    /// This is a sibling of `spiffe_assertion_routes` for the OTHER SPIFFE
    /// flow added by this phase: direct JWT-SVID injection, dispatched
    /// entirely via `RouteStore`/`LoadedRoute.managed_auth` (`route.rs`'s
    /// D-04 branch), never through this store. `CredentialStore::load`
    /// never connects to the SPIRE Workload API or exchanges anything for
    /// these routes — it only records that the route's config *declares*
    /// the auth source, mirroring the "declared vs connected" split
    /// `route.rs::LoadedRoute::declares_spiffe`'s doc comment already
    /// documents for that store. Before this field existed, a route
    /// configured with only `spiffe: Some(..)` was invisible to
    /// `loaded_prefixes()`, which made `credential_env_vars()` skip its
    /// phantom API-key env var and `route_diagnostics()` misreport
    /// `"cred: none"` for a route with a live, working managed credential.
    declared_spiffe_routes: HashSet<String>,
    /// Session-scoped credentials with an expiry deadline (Phase 126.1,
    /// D-12). Keyed by the session route key (e.g. `svc/hometown`). Looked
    /// up only through [`CredentialStore::lookup`], whose tri-state result
    /// makes an expired entry distinguishable from an absent one so it can
    /// never fall through to the no-credential passthrough.
    session_credentials: HashMap<String, SessionCredential>,
    /// Test-only injected clock (seconds since the Unix epoch). When `Some`,
    /// replaces the system clock so expiry tests need no sleeping.
    #[cfg(test)]
    test_clock: Option<Arc<std::sync::atomic::AtomicU64>>,
}

/// A credential that is only valid until `expires_at_unix`.
struct SessionCredential {
    cred: LoadedCredential,
    expires_at_unix: u64,
}

impl std::fmt::Debug for SessionCredential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionCredential")
            .field("cred", &self.cred)
            .field("expires_at_unix", &self.expires_at_unix)
            .finish()
    }
}

/// Tri-state result of a credential lookup (D-12).
///
/// `Expired` is deliberately a distinct state: callers MUST deny it and never
/// treat it as [`CredentialLookup::None`], which means "no credential
/// configured, forward without injection".
#[derive(Debug)]
pub enum CredentialLookup<'a> {
    /// No credential is configured for this prefix.
    None,
    /// A usable credential.
    Active {
        /// The credential to inject.
        cred: &'a LoadedCredential,
        /// The session deadline (seconds since the Unix epoch) for a session
        /// credential; `None` for a static keystore credential. Callers MUST
        /// re-check it with [`CredentialStore::deadline_passed`] immediately
        /// before injecting (A-WR-04): the lookup happens before the request
        /// body is read, so the key can expire in between.
        deadline_unix: Option<u64>,
    },
    /// A session credential exists but its deadline has passed.
    Expired,
}

/// Seconds since the Unix epoch. A clock before the epoch yields `u64::MAX`
/// so every session credential reads as expired (fail closed).
fn system_now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(u64::MAX)
}

impl CredentialStore {
    /// Load credentials for all configured routes from the system keystore.
    ///
    /// Routes without a `credential_key` are skipped (no credential injection).
    /// Routes whose credential is not found (e.g. unset env var) are skipped
    /// with a warning — this allows profiles to declare optional credentials
    /// without failing when they are unavailable.
    ///
    /// Returns an error only for hard failures (config parse errors,
    /// non-UTF-8 values). Missing or inaccessible credentials are logged
    /// as warnings and the route is skipped.
    ///
    /// # Async (D-04)
    ///
    /// Async because a route with `oauth2.client_assertion` (SPIFFE jwt-bearer,
    /// NET-02/OD-1) requires an awaited `SpiffeJwtSource::connect()` to the
    /// SPIRE Workload API and an awaited initial `SpiffeAssertionTokenCache::new()`
    /// token exchange. That connect sits inside this per-route branch only — a
    /// profile with no `client_assertion` routes never touches the Workload API
    /// and gains no live-SPIRE startup dependency.
    pub async fn load(routes: &[RouteConfig]) -> Result<Self> {
        let mut credentials = HashMap::new();
        let mut aws_routes = HashMap::new();
        let mut spiffe_assertion_routes = HashMap::new();
        let mut declared_spiffe_routes = HashSet::new();
        // Lazily built: only routes with `oauth2.client_assertion` need a TLS
        // connector, so proxies with none of those never pay this cost.
        let mut assertion_tls_connector: Option<TlsConnector> = None;

        for route in routes {
            // Normalize prefix: strip leading/trailing slashes so it matches
            // the bare service name returned by parse_service_prefix() in
            // the reverse proxy path (e.g., "/anthropic" -> "anthropic").
            let normalized_prefix = route.prefix.trim_matches('/').to_string();

            // WR-01: record every route that declares a direct `route.spiffe`
            // (JWT-SVID bearer) auth source, independent of whichever branch
            // below (or none) also applies to this route. This does NOT
            // connect to the SPIRE Workload API or exchange anything — the
            // live SVID fetch happens entirely in `RouteStore`/
            // `LoadedRoute.managed_auth` (`route.rs`'s D-04 branch). Only the
            // prefix string is recorded here, never a token or SVID.
            if route.spiffe.is_some() {
                declared_spiffe_routes.insert(normalized_prefix.clone());
            }

            if let Some(ref key) = route.credential_key {
                debug!(
                    "Loading credential for route prefix: {} (mode: {:?})",
                    normalized_prefix, route.inject_mode
                );

                let secret = match nono::keystore::load_secret_by_ref(KEYRING_SERVICE, key) {
                    Ok(s) => s,
                    Err(nono::NonoError::SecretNotFound(msg)) => {
                        let redacted = redact_credential_ref(key);
                        let hint = build_credential_miss_hint(key);
                        warn!(
                            "Credential '{}' not available for route '{}': {}.{} \
                             Managed-credential requests on this route will be denied.",
                            redacted, normalized_prefix, msg, hint
                        );
                        continue;
                    }
                    Err(nono::NonoError::KeystoreAccess(msg)) => {
                        let redacted = redact_credential_ref(key);
                        warn!(
                            "Credential '{}' not available for route '{}': {}. \
                             Managed-credential requests on this route will be denied until the credential is available. \
                             Set NONO_KEYRING_TIMEOUT_SECS=N (default 120) to wait longer for keychain unlock; 0 disables the timeout.",
                            redacted, normalized_prefix, msg
                        );
                        continue;
                    }
                    Err(e) => return Err(ProxyError::Credential(e.to_string())),
                };

                let effective_format = crate::config::resolved_credential_format(
                    route.inject_header.as_str(),
                    route.credential_format.as_deref(),
                );

                if matches!(route.inject_mode, InjectMode::UrlPath) {
                    validate_substituted_url_path(
                        &normalized_prefix,
                        route
                            .path_replacement
                            .as_deref()
                            .or(route.path_pattern.as_deref()),
                        &secret,
                    )?;
                }

                let header_value = match route.inject_mode {
                    InjectMode::Header => build_header_value(&effective_format, &secret)?,
                    InjectMode::BasicAuth => build_basic_auth_value(&secret)?,
                    // For url_path and query_param, header_value is not used
                    InjectMode::UrlPath | InjectMode::QueryParam => Zeroizing::new(String::new()),
                };

                credentials.insert(
                    normalized_prefix.clone(),
                    LoadedCredential {
                        inject_mode: route.inject_mode.clone(),
                        raw_credential: secret,
                        header_name: route.inject_header.clone(),
                        header_value,
                        path_pattern: route.path_pattern.clone(),
                        path_replacement: route.path_replacement.clone(),
                        query_param_name: route.query_param_name.clone(),
                    },
                );
                continue;
            } else if route.aws_auth.is_some() {
                // AWS SigV4 path — no credentials to load yet. Register the
                // prefix so get_aws() returns true and the proxy can return
                // 501 Not Implemented. The () value is a placeholder; the
                // real AwsRoute struct will replace it when SigV4 signing is
                // implemented.
                aws_routes.insert(normalized_prefix.clone(), ());
            } else if let Some(ref oauth2) = route.oauth2 {
                // SPIFFE OAuth2 jwt-bearer client_assertion path (RFC 7523,
                // NET-02/OD-1). Plain client_credentials (`oauth2.client_id`/
                // `client_secret`, no `client_assertion`) is intentionally
                // left untouched here — that flow's general route-wiring
                // layer (a parallel map/struct/accessor for non-SPIFFE
                // exchange) traces to unabsorbed b1ecbc02 and is declined
                // per OD-1; see SpiffeAssertionRoute's doc comment.
                if let Some(ClientAssertionConfig::SpiffeJwt {
                    workload_api_socket,
                    audience,
                    svid_hint,
                }) = &oauth2.client_assertion
                {
                    debug!(
                        "Loading SPIFFE OAuth2 jwt-bearer assertion route for prefix: {}",
                        normalized_prefix
                    );

                    // A single connect/exchange failure must skip only THIS
                    // route, not abort the whole CredentialStore::load — the
                    // fork's existing per-route-skip idiom (see the
                    // credential_key branch above), not upstream's
                    // whole-proxy-abort for this specific sub-case.
                    let jwt_source = match crate::spiffe::SpiffeJwtSource::connect(
                        workload_api_socket,
                        audience.clone(),
                        "Authorization".to_string(),
                        None,
                        svid_hint.as_deref(),
                    )
                    .await
                    {
                        Ok(source) => source,
                        Err(e) => {
                            warn!(
                                "SPIFFE Workload API unreachable for OAuth2 jwt-bearer route '{}': {}. \
                                 Requests on this route will be denied until the SPIRE agent is reachable.",
                                normalized_prefix, e
                            );
                            continue;
                        }
                    };

                    let connector = match &assertion_tls_connector {
                        Some(c) => c.clone(),
                        None => {
                            let c = build_default_tls_connector()?;
                            assertion_tls_connector = Some(c.clone());
                            c
                        }
                    };

                    let extra_params: Vec<(String, String)> = oauth2
                        .extra_params
                        .iter()
                        .map(|(k, v)| (k.clone(), v.clone()))
                        .collect();

                    match crate::oauth2::SpiffeAssertionTokenCache::new(
                        oauth2.token_url.clone(),
                        Arc::new(jwt_source),
                        audience.clone(),
                        extra_params,
                        connector,
                    )
                    .await
                    {
                        Ok(cache) => {
                            spiffe_assertion_routes.insert(
                                normalized_prefix.clone(),
                                SpiffeAssertionRoute {
                                    cache,
                                    upstream: route.upstream.clone(),
                                    inject_header: route.inject_header.clone(),
                                },
                            );
                        }
                        Err(e) => {
                            warn!(
                                "SPIFFE OAuth2 jwt-bearer initial token exchange failed for route '{}': {}. \
                                 Requests on this route will be denied until the IdP is reachable.",
                                normalized_prefix, e
                            );
                            continue;
                        }
                    }
                }
            }
        }

        Ok(Self {
            credentials,
            aws_routes,
            spiffe_assertion_routes,
            declared_spiffe_routes,
            session_credentials: HashMap::new(),
            #[cfg(test)]
            test_clock: None,
        })
    }

    /// Create an empty credential store (no credential injection).
    #[must_use]
    pub fn empty() -> Self {
        Self {
            credentials: HashMap::new(),
            aws_routes: HashMap::new(),
            spiffe_assertion_routes: HashMap::new(),
            declared_spiffe_routes: HashSet::new(),
            session_credentials: HashMap::new(),
            #[cfg(test)]
            test_clock: None,
        }
    }

    fn now_unix(&self) -> u64 {
        #[cfg(test)]
        if let Some(clock) = &self.test_clock {
            return clock.load(std::sync::atomic::Ordering::SeqCst);
        }
        system_now_unix()
    }

    /// Register a session-scoped credential valid until `expires_at_unix`.
    ///
    /// The value is re-validated here (printable ASCII, no CR/LF/space,
    /// bounded) because this is the point the header value is built.
    pub(crate) fn insert_session(
        &mut self,
        route_key: &str,
        key: &crate::agent_key::KeyMaterial,
        header_name: &str,
        expires_at_unix: u64,
    ) -> Result<()> {
        crate::agent_key::validate_secret(key.expose())
            .map_err(|_| ProxyError::Credential("session key failed validation".to_string()))?;
        let cred = LoadedCredential {
            inject_mode: InjectMode::Header,
            raw_credential: copy_secret_exact(key.expose())?,
            header_name: header_name.to_string(),
            header_value: build_bearer_value(key.expose())?,
            path_pattern: None,
            path_replacement: None,
            query_param_name: None,
        };
        self.session_credentials.insert(
            route_key.to_string(),
            SessionCredential {
                cred,
                expires_at_unix,
            },
        );
        Ok(())
    }

    /// Whether any credential loaded from a credential source (the static
    /// map; never the session-key map) has a raw value whose SHA-256 equals
    /// `digest`. Used to refuse an agent session whose profile routes carry
    /// the user key under another reference (R2-B-CR-03). Nothing is
    /// returned about WHICH credential matched.
    #[must_use]
    pub(crate) fn any_loaded_credential_has_digest(&self, digest: &[u8; 32]) -> bool {
        use sha2::{Digest, Sha256};
        self.credentials.values().any(|c| {
            let d = Zeroizing::new(<[u8; 32]>::from(Sha256::digest(
                c.raw_credential.as_bytes(),
            )));
            // Constant time: the digest is derived from a user key.
            crate::token::constant_time_eq(&d[..], &digest[..])
        })
    }

    /// Tri-state credential lookup covering static AND session credentials.
    ///
    /// A session credential whose deadline has passed (`now >= expires_at`)
    /// yields [`CredentialLookup::Expired`], never `None`.
    #[must_use]
    pub fn lookup(&self, prefix: &str) -> CredentialLookup<'_> {
        if let Some(entry) = self.session_credentials.get(prefix) {
            return if self.deadline_passed(entry.expires_at_unix) {
                CredentialLookup::Expired
            } else {
                CredentialLookup::Active {
                    cred: &entry.cred,
                    deadline_unix: Some(entry.expires_at_unix),
                }
            };
        }
        match self.credentials.get(prefix) {
            Some(cred) => CredentialLookup::Active {
                cred,
                deadline_unix: None,
            },
            None => CredentialLookup::None,
        }
    }

    /// Whether a session deadline has passed (`now >= deadline_unix`), on the
    /// same clock [`CredentialStore::lookup`] uses (the test clock when set).
    #[must_use]
    pub(crate) fn deadline_passed(&self, deadline_unix: u64) -> bool {
        self.now_unix() >= deadline_unix
    }

    /// Whole seconds left before `deadline_unix` (saturating at 0), on the
    /// same clock as [`CredentialStore::deadline_passed`].
    #[must_use]
    pub(crate) fn seconds_until(&self, deadline_unix: u64) -> u64 {
        deadline_unix.saturating_sub(self.now_unix())
    }

    /// Test-only: pin the store's clock.
    #[cfg(test)]
    pub(crate) fn set_test_clock(&mut self, clock: Arc<std::sync::atomic::AtomicU64>) {
        self.test_clock = Some(clock);
    }

    /// Get a credential for a route prefix, if configured.
    ///
    /// Returns `None` for a no-match lookup; callers MUST treat that as
    /// **passthrough with no credentials injected** (per the D-20 replay
    /// of upstream f77e0e3 "no match = passthrough w no creds"). This
    /// fail-secure default applies uniformly across Linux / macOS /
    /// Windows — the fork has no Windows-specific credential fallback
    /// path that could silently inject a credential on a no-prefix-match
    /// (Windows credential injection is a transitive property of
    /// `nono::keystore::load_secret_by_ref` invoked from
    /// [`CredentialStore::load`], not a separate "if Windows, try
    /// Credential Manager again" branch). See the `CredentialStore`
    /// struct-level doc for the full policy analysis.
    #[must_use]
    pub fn get(&self, prefix: &str) -> Option<&LoadedCredential> {
        self.credentials.get(prefix)
    }

    /// Returns `Some(())` if an AWS SigV4 route is configured for the given
    /// prefix, `None` otherwise. The `Option<&()>` return mirrors `get_oauth2`
    /// so call sites can use `.is_some()` uniformly. The value will become
    /// `Option<&AwsRoute>` when SigV4 signing is implemented.
    #[must_use]
    pub fn get_aws(&self, prefix: &str) -> Option<&()> {
        self.aws_routes.get(prefix)
    }

    /// Returns the SPIFFE OAuth2 jwt-bearer assertion route configured for
    /// the given prefix, if any (RFC 7523, NET-02/OD-1).
    ///
    /// OD-1 scope note: there is deliberately no `get_oauth2()` accessor for
    /// the general (non-SPIFFE) `client_credentials` case — see
    /// [`SpiffeAssertionRoute`]'s doc comment.
    #[must_use]
    pub fn get_spiffe_assertion(&self, prefix: &str) -> Option<&SpiffeAssertionRoute> {
        self.spiffe_assertion_routes.get(prefix)
    }

    /// Check if any credentials (static, AWS, SPIFFE OAuth2 assertion, or
    /// declared direct-SPIFFE) are loaded.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.credentials.is_empty()
            && self.session_credentials.is_empty()
            && self.aws_routes.is_empty()
            && self.spiffe_assertion_routes.is_empty()
            && self.declared_spiffe_routes.is_empty()
    }

    /// Number of loaded credentials (static + AWS + SPIFFE OAuth2 assertion +
    /// declared direct-SPIFFE).
    #[must_use]
    pub fn len(&self) -> usize {
        self.credentials.len()
            + self.session_credentials.len()
            + self.aws_routes.len()
            + self.spiffe_assertion_routes.len()
            + self.declared_spiffe_routes.len()
    }

    /// Returns the set of route prefixes that have loaded credentials
    /// (static keystore, AWS routes, SPIFFE OAuth2 assertion routes, and
    /// routes that declare a direct `route.spiffe` auth source — WR-01).
    #[must_use]
    pub fn loaded_prefixes(&self) -> std::collections::HashSet<String> {
        self.credentials
            .keys()
            .chain(self.aws_routes.keys())
            .chain(self.spiffe_assertion_routes.keys())
            .chain(self.declared_spiffe_routes.iter())
            .cloned()
            .collect()
    }

    /// Returns the set of route prefixes that declare a direct
    /// `route.spiffe` (JWT-SVID bearer) auth source (WR-01). See
    /// `declared_spiffe_routes`'s doc comment for why this is a distinct,
    /// non-connecting subset of `loaded_prefixes()`.
    #[must_use]
    pub fn declared_spiffe_prefixes(&self) -> &HashSet<String> {
        &self.declared_spiffe_routes
    }

    /// Insert a pre-built credential directly into the store for testing.
    ///
    /// Not available in production builds. Use this in tests to set up
    /// credential stores without going through the keystore loading path.
    #[cfg(test)]
    pub fn insert_for_test(&mut self, prefix: String, cred: LoadedCredential) {
        self.credentials.insert(prefix, cred);
    }
}

/// The keyring service name used by nono for all credentials.
/// Uses the same constant as `nono::keystore::DEFAULT_SERVICE` to ensure consistency.
const KEYRING_SERVICE: &str = nono::keystore::DEFAULT_SERVICE;

/// Load-time check that splicing `secret` into a `url_path` replacement cannot
/// shape the upstream path (WR-03, D-22, CR-01).
///
/// The forward gate cannot see the credential splice in `url_path` mode: the
/// endpoint policy evaluates the pre-transform path (phantom token in place),
/// while the gate compares the wire path with the post-transform string that
/// the upstream URL is built from. This load-time rejection is therefore the
/// control that makes the spliced path structurally equal to the evaluated
/// one: the credential must stay inside the single segment the phantom token
/// occupied, so any agent-supplied `..` pops the same segment in both.
///
/// Rejected (fail closed):
/// - any `/` in the credential, unconditionally. A `/` adds segments, so an
///   agent `..` that pops the whole phantom segment in the evaluated path pops
///   only the credential's last segment on the wire. Standard-base64 tokens
///   that contain `/` are refused; use a base64url-encoded credential or the
///   `header` inject mode instead.
/// - `?` in the credential, and `@` (an authority delimiter; WR-01). `:` is
///   NOT rejected: Telegram-style `id:token` bot credentials, the canonical
///   url_path use, contain it, and the template's required leading `/`
///   (`validate_url_path_templates`) keeps the credential out of the
///   authority, where `:` would matter.
/// - a substituted path that is ambiguous under [`path_is_ambiguous`] (same
///   atom source as the matcher), contains a `.` / `..` segment, or has more
///   empty segments than the placeholder form.
///
/// The error names the route and the class only, never the secret.
fn validate_substituted_url_path(
    route_label: &str,
    replacement: Option<&str>,
    secret: &str,
) -> Result<()> {
    if secret.contains('/') {
        return Err(ProxyError::Credential(format!(
            "route '{route_label}': credential contains '/', which is not allowed in \
             url_path inject mode (path-shaping: it adds path segments around the \
             token); use a base64url-encoded credential or inject_mode 'header'; \
             refusing to load"
        )));
    }
    let Some(replacement) = replacement else {
        return Ok(());
    };
    // Exact-size in-place builders: `str::replace` would grow its result and
    // leave freed, unzeroed copies of the credential (R3-A-WR-04).
    let baseline = build_header_value(replacement, "x")?;
    let probe = build_header_value(replacement, secret)?;
    let shaped = secret.contains('?')
        || secret.contains('@')
        || path_is_ambiguous(&probe)
        || url_path_has_dot_segment(&probe)
        || url_path_empty_segments(&probe) > url_path_empty_segments(&baseline);
    if shaped {
        return Err(ProxyError::Credential(format!(
            "route '{route_label}': credential would introduce path-shaping content \
             (traversal, encoded separator, or empty segment) into the url_path \
             replacement; refusing to load"
        )));
    }
    Ok(())
}

/// Build a default TLS connector (webpki roots + OS trust store) for the
/// RFC 7523 jwt-bearer token exchange against a route's `oauth2.token_url`.
///
/// Reuses [`crate::route::build_base_root_store`] — the same root store
/// construction `server.rs`'s shared connector and `route.rs`'s per-route
/// custom-CA connector both use — rather than inventing a second root-store
/// idiom in this file.
fn build_default_tls_connector() -> Result<TlsConnector> {
    let root_store = crate::route::build_base_root_store();
    let tls_config = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .map_err(|e| ProxyError::Config(format!("TLS config error: {}", e)))?
    .with_root_certificates(root_store)
    .with_no_client_auth();
    Ok(TlsConnector::from(Arc::new(tls_config)))
}

/// Redact a credential reference for safe display in warnings.
///
/// Delegates to the appropriate URI-specific redaction helper so that
/// secrets (account names, file paths, field names) are never echoed raw.
fn redact_credential_ref(key: &str) -> String {
    if nono::keystore::is_op_uri(key) {
        nono::keystore::redact_op_uri(key)
    } else if nono::keystore::is_apple_password_uri(key) {
        nono::keystore::redact_apple_password_uri(key)
    } else if nono::keystore::is_keyring_uri(key) {
        nono::keystore::redact_keyring_uri(key)
    } else if nono::keystore::is_bw_uri(key) {
        nono::keystore::redact_bw_uri(key)
    } else if nono::keystore::is_file_uri(key) {
        nono::keystore::redact_file_uri(key)
    } else {
        key.to_string()
    }
}

/// Build a hint for the credential-not-found warning that probes other
/// credential sources for the same name.
///
/// Targets the most common confusion pattern in the wild: a route shipped
/// with `credential_key: env://X` while the user stored their secret in
/// the system keyring (or vice versa). When we detect the secret in a
/// *different* source, we name it explicitly so the user can fix the
/// route's URI in one edit.
///
/// The probe is deliberately scoped: we only check the obvious "you put
/// it in the wrong place" cases (env↔keyring), not URI-managed sources
/// like `op://` or `apple-password://` whose lookups have side effects.
fn build_credential_miss_hint(key: &str) -> String {
    // Case 1: `env://X` failed → the env var isn't set. Check whether a
    // bare-name keyring entry exists; if so, suggest dropping the prefix.
    if let Some(var) = key.strip_prefix("env://") {
        if nono::keystore::load_secret_by_ref(KEYRING_SERVICE, var).is_ok() {
            return format!(
                " Tip: a keyring entry exists for '{}'. Change credential_key to bare \
                 '{}' (no env:// prefix) to use the keyring, or set the env var.",
                var, var
            );
        }
        return format!(
            " Looked for env var '{}' (not set). To add to the macOS keychain: \
             security add-generic-password -s \"nono\" -a \"{}\" -w  — and set credential_key \
             to bare '{}' (no env:// prefix).",
            var, var, var
        );
    }

    // Case 2: bare key (default keyring) failed → check whether the env
    // var of the same name is set; if so, suggest the env:// URI.
    if !key.contains("://") {
        if std::env::var_os(key).is_some() {
            return format!(
                " Tip: env var '{}' is set on the host. Change credential_key to \
                 'env://{}' to use it, or add a keyring entry for '{}'.",
                key, key, key
            );
        }
        if cfg!(target_os = "macos") {
            return format!(
                " To add it to the macOS keychain: security add-generic-password \
                 -s \"nono\" -a \"{}\" -w",
                key
            );
        }
    }

    // URI-managed sources (op://, apple-password://, file://, keyring://)
    // — no automatic cross-probe; the URI scheme is itself an explicit
    // statement of where to look, so we trust the user's intent.
    String::new()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
// The env-guard below mutates process env via set_var/remove_var with a symmetric
// Drop restore (the CLAUDE.md-endorsed save/restore test pattern); the
// disallowed_methods ban targets non-test misuse, so scope an allow to the tests.
#[allow(clippy::disallowed_methods)]
mod tests {
    use super::*;

    #[test]
    fn test_empty_credential_store() {
        let store = CredentialStore::empty();
        assert!(store.is_empty());
        assert_eq!(store.len(), 0);
        assert!(store.get("openai").is_none());
    }

    #[test]
    fn test_loaded_credential_debug_redacts_secrets() {
        // Security: Debug output must NEVER contain real secret values.
        // This prevents accidental leakage in logs, panic messages, or
        // tracing output at debug level.
        let cred = LoadedCredential {
            inject_mode: InjectMode::Header,
            raw_credential: Zeroizing::new("sk-secret-12345".to_string()),
            header_name: "Authorization".to_string(),
            header_value: Zeroizing::new("Bearer sk-secret-12345".to_string()),
            path_pattern: None,
            path_replacement: None,
            query_param_name: None,
        };

        let debug_output = format!("{:?}", cred);

        // Must contain REDACTED markers
        assert!(
            debug_output.contains("[REDACTED]"),
            "Debug output should contain [REDACTED], got: {}",
            debug_output
        );
        // Must NOT contain the actual secret
        assert!(
            !debug_output.contains("sk-secret-12345"),
            "Debug output must not contain the real secret"
        );
        assert!(
            !debug_output.contains("Bearer sk-secret"),
            "Debug output must not contain the formatted secret"
        );
        // Non-secret fields should still be visible
        assert!(debug_output.contains("Authorization"));
    }

    #[tokio::test]
    async fn test_load_no_credential_routes() {
        let routes = vec![RouteConfig {
            spiffe: None,
            prefix: "/test".to_string(),
            upstream: "https://example.com".to_string(),
            credential_key: None,
            inject_mode: InjectMode::Header,
            inject_header: "Authorization".to_string(),
            credential_format: Some("Bearer {}".to_string()),
            path_pattern: None,
            path_replacement: None,
            query_param_name: None,
            env_var: None,
            endpoint_rules: vec![],
            tls_ca: None,
            oauth2: None,
            aws_auth: None,
            capture: None,
            endpoint_policy: None,
        }];
        let store = CredentialStore::load(&routes).await;
        assert!(store.is_ok());
        let store = store.unwrap_or_else(|_| CredentialStore::empty());
        assert!(store.is_empty());
    }

    // Minimal env-var save/restore helper for tests in this module.
    // Fork: nono-proxy does not depend on nono-cli's test_env module.
    // CLAUDE.md: env vars modified in tests must be saved and restored;
    // tests are run in parallel within the same process.
    struct TestEnvGuard {
        key: &'static str,
        prior: Option<String>,
    }
    impl TestEnvGuard {
        fn set(key: &'static str, value: &str) -> Self {
            let prior = std::env::var(key).ok();
            // SAFETY: test-only; no threads spawned between set and restore.
            #[allow(unsafe_code)]
            unsafe {
                std::env::set_var(key, value);
            }
            Self { key, prior }
        }
    }
    impl Drop for TestEnvGuard {
        fn drop(&mut self) {
            // SAFETY: symmetric restore in Drop; matches the set_var above.
            #[allow(unsafe_code)]
            unsafe {
                match &self.prior {
                    Some(v) => std::env::set_var(self.key, v),
                    None => std::env::remove_var(self.key),
                }
            }
        }
    }

    #[tokio::test]
    async fn test_load_non_authorization_header_explicit_bearer_format() {
        // Test Case B: explicit 'Bearer {}' on custom inject header → honored exactly.
        // Fork adaptation: uses inline env guard (no nono-cli test_env dependency);
        // RouteConfig uses fork struct (no proxy/tls_client_cert/tls_client_key fields).
        let _guard = TestEnvGuard::set("NONO_PROXY_TEST_LITELLM_TOKEN", "sk-litellm-test");
        let routes = vec![RouteConfig {
            spiffe: None,
            prefix: "litellm".to_string(),
            upstream: "https://litellm".to_string(),
            credential_key: Some("env://NONO_PROXY_TEST_LITELLM_TOKEN".to_string()),
            inject_mode: InjectMode::Header,
            inject_header: "x-litellm-api-key".to_string(),
            credential_format: Some("Bearer {}".to_string()),
            path_pattern: None,
            path_replacement: None,
            query_param_name: None,
            env_var: None,
            endpoint_rules: vec![],
            tls_ca: None,
            oauth2: None,
            aws_auth: None,
            capture: None,
            endpoint_policy: None,
        }];
        // Fork: CredentialStore::load takes only routes (no TLS connector arg)
        let store = CredentialStore::load(&routes)
            .await
            .expect("credential load");
        let cred = store.get("litellm").expect("route should be loaded");
        assert_eq!(cred.header_name, "x-litellm-api-key");
        assert_eq!(cred.header_value.as_str(), "Bearer sk-litellm-test");
    }

    #[tokio::test]
    async fn test_load_non_authorization_header_omitted_format_injects_bare_secret() {
        // Test Case C: credential_format omitted on non-Authorization header → bare secret.
        // Fork adaptation: uses inline env guard; RouteConfig uses fork struct.
        let _guard = TestEnvGuard::set("NONO_PROXY_TEST_API_KEY", "secret-key");
        let routes = vec![RouteConfig {
            spiffe: None,
            prefix: "api".to_string(),
            upstream: "https://api.example.com".to_string(),
            credential_key: Some("env://NONO_PROXY_TEST_API_KEY".to_string()),
            inject_mode: InjectMode::Header,
            inject_header: "x-api-key".to_string(),
            credential_format: None,
            path_pattern: None,
            path_replacement: None,
            query_param_name: None,
            env_var: None,
            endpoint_rules: vec![],
            tls_ca: None,
            oauth2: None,
            aws_auth: None,
            capture: None,
            endpoint_policy: None,
        }];
        // Fork: CredentialStore::load takes only routes (no TLS connector arg)
        let store = CredentialStore::load(&routes)
            .await
            .expect("credential load");
        let cred = store.get("api").expect("route should be loaded");
        assert_eq!(cred.header_value.as_str(), "secret-key");
    }

    // ── SPIFFE OAuth2 jwt-bearer assertion routes (NET-02/OD-1) ────────────

    /// A route with `oauth2.client_assertion` pointing at an unreachable
    /// Workload API socket path is skipped (continue + warn), not a whole-
    /// startup abort — `CredentialStore::load` still returns `Ok` with any
    /// other routes loaded, and the failed route is absent from
    /// `get_spiffe_assertion()`.
    #[tokio::test]
    async fn test_load_spiffe_assertion_route_unreachable_socket_skips_route_not_startup() {
        let routes = vec![
            RouteConfig {
                spiffe: None,
                prefix: "inventory".to_string(),
                upstream: "https://inventory.internal.example".to_string(),
                credential_key: None,
                inject_mode: InjectMode::Header,
                inject_header: "Authorization".to_string(),
                credential_format: None,
                path_pattern: None,
                path_replacement: None,
                query_param_name: None,
                env_var: None,
                endpoint_rules: vec![],
                tls_ca: None,
                oauth2: Some(crate::config::OAuth2Config {
                    token_url: "https://idp.internal.example/oauth/token".to_string(),
                    client_id: String::new(),
                    client_secret: String::new(),
                    scope: String::new(),
                    client_assertion: Some(ClientAssertionConfig::SpiffeJwt {
                        workload_api_socket:
                            "/tmp/nono-test-nonexistent-spire-agent-credential.sock".to_string(),
                        audience: vec!["inventory.internal.example".to_string()],
                        svid_hint: None,
                    }),
                    extra_params: std::collections::HashMap::new(),
                }),
                aws_auth: None,
                capture: None,
                endpoint_policy: None,
            },
            // A second, unrelated route must still load successfully.
            RouteConfig {
                spiffe: None,
                prefix: "api".to_string(),
                upstream: "https://api.example.com".to_string(),
                credential_key: None,
                inject_mode: InjectMode::Header,
                inject_header: "Authorization".to_string(),
                credential_format: None,
                path_pattern: None,
                path_replacement: None,
                query_param_name: None,
                env_var: None,
                endpoint_rules: vec![],
                tls_ca: None,
                oauth2: None,
                aws_auth: None,
                capture: None,
                endpoint_policy: None,
            },
        ];

        let store = CredentialStore::load(&routes)
            .await
            .expect("load must return Ok even when one route's SPIFFE socket is unreachable");

        assert!(
            store.get_spiffe_assertion("inventory").is_none(),
            "the unreachable-socket route must not be registered"
        );
    }

    #[test]
    fn test_get_spiffe_assertion_none_when_unconfigured() {
        let store = CredentialStore::empty();
        assert!(store.get_spiffe_assertion("anything").is_none());
    }

    // ── WR-01: direct `route.spiffe` (JWT) routes must be visible to
    //    `CredentialStore::loaded_prefixes()` ─────────────────────────────

    /// A route configured with ONLY `route.spiffe` (no `credential_key`,
    /// `aws_auth`, or `oauth2`) — the direct JWT-SVID bearer flow dispatched
    /// via `RouteStore`/`LoadedRoute.managed_auth` (`route.rs`'s D-04
    /// branch) — must still register its prefix in `loaded_prefixes()` and
    /// `declared_spiffe_prefixes()`. Before the WR-01 fix, `CredentialStore
    /// ::load`'s per-route dispatch had no branch for `route.spiffe.is_some
    /// ()`, so this prefix was invisible to `loaded_prefixes()`, which made
    /// `server.rs::credential_env_vars()` skip the phantom API-key env var
    /// and `server.rs::route_diagnostics()` misreport `"cred: none"` for a
    /// route that actually has a live, working managed credential.
    ///
    /// `CredentialStore::load` only ever inspects `route.spiffe.is_some()`
    /// for this — it never connects to the SPIRE Workload API (that connect
    /// lives entirely in `RouteStore::load`, a separate call site), so this
    /// test needs no live SPIRE agent despite the socket path below being
    /// unreachable.
    #[tokio::test]
    async fn test_load_route_spiffe_only_is_visible_in_loaded_prefixes() {
        let routes = vec![RouteConfig {
            spiffe: Some(crate::config::SpiffeAuthConfig::Jwt {
                workload_api_socket: "/tmp/nono-test-nonexistent-spire-agent-wr01.sock".to_string(),
                audience: vec!["inventory.internal.example".to_string()],
                inject_header: "Authorization".to_string(),
                credential_format: None,
                svid_hint: None,
            }),
            prefix: "inventory".to_string(),
            upstream: "https://inventory.internal.example".to_string(),
            credential_key: None,
            inject_mode: InjectMode::Header,
            inject_header: "Authorization".to_string(),
            credential_format: None,
            path_pattern: None,
            path_replacement: None,
            query_param_name: None,
            env_var: None,
            endpoint_rules: vec![],
            tls_ca: None,
            oauth2: None,
            aws_auth: None,
            capture: None,
            endpoint_policy: None,
        }];

        let store = CredentialStore::load(&routes).await.expect(
            "declaring route.spiffe alone must not fail CredentialStore::load — \
             no live Workload API connect happens in this store for the direct \
             JWT bearer flow",
        );

        assert!(
            store.loaded_prefixes().contains("inventory"),
            "WR-01: a route.spiffe-only route must appear in loaded_prefixes()"
        );
        assert!(
            store.declared_spiffe_prefixes().contains("inventory"),
            "the prefix must also be visible via the dedicated declared_spiffe_prefixes() accessor"
        );
        assert!(!store.is_empty());
        assert_eq!(store.len(), 1);

        // Security: only the prefix string is ever recorded for this route —
        // no static credential, AWS route, or SPIFFE OAuth2 assertion route
        // is synthesized, and no real SVID/token is stored anywhere in this
        // struct.
        assert!(
            store.get("inventory").is_none(),
            "no static LoadedCredential must be synthesized for a route.spiffe route"
        );
        assert!(store.get_aws("inventory").is_none());
        assert!(
            store.get_spiffe_assertion("inventory").is_none(),
            "route.spiffe is the direct JWT bearer flow, not the RFC 7523 \
             oauth2.client_assertion flow — the two must not be conflated"
        );
    }

    /// A route with no `spiffe`, `credential_key`, `aws_auth`, or `oauth2`
    /// field must NOT appear in `declared_spiffe_prefixes()` — the new
    /// WR-01 branch must not accidentally widen to match unrelated routes.
    #[tokio::test]
    async fn test_load_route_without_spiffe_absent_from_declared_spiffe_prefixes() {
        let routes = vec![RouteConfig {
            spiffe: None,
            prefix: "plain".to_string(),
            upstream: "https://plain.example.com".to_string(),
            credential_key: None,
            inject_mode: InjectMode::Header,
            inject_header: "Authorization".to_string(),
            credential_format: None,
            path_pattern: None,
            path_replacement: None,
            query_param_name: None,
            env_var: None,
            endpoint_rules: vec![],
            tls_ca: None,
            oauth2: None,
            aws_auth: None,
            capture: None,
            endpoint_policy: None,
        }];

        let store = CredentialStore::load(&routes)
            .await
            .expect("credential load");

        assert!(!store.declared_spiffe_prefixes().contains("plain"));
        assert!(!store.loaded_prefixes().contains("plain"));
        assert!(store.is_empty());
    }

    // ── WR-03 (D-22): substituted url_path validation ──────────────────────

    fn wr03_route(env: &str, replacement: &str) -> RouteConfig {
        RouteConfig {
            spiffe: None,
            prefix: "tg".to_string(),
            upstream: "https://api.telegram.org".to_string(),
            credential_key: Some(format!("env://{env}")),
            inject_mode: InjectMode::UrlPath,
            inject_header: "Authorization".to_string(),
            credential_format: None,
            path_pattern: Some("/bot{}/".to_string()),
            path_replacement: Some(replacement.to_string()),
            query_param_name: None,
            env_var: None,
            endpoint_rules: vec![],
            tls_ca: None,
            oauth2: None,
            aws_auth: None,
            capture: None,
            endpoint_policy: None,
        }
    }

    #[tokio::test]
    async fn wr03_benign_and_base64url_credentials_load() {
        // Telegram-style `id:token` and base64url (`-`, `_`, `=`) carry no `/`.
        for (i, cred) in ["abc123", "123456:abc_def-ghi=="].iter().enumerate() {
            let env: &'static str = ["NONO_WR03_OK_0", "NONO_WR03_OK_1"][i];
            let _g = TestEnvGuard::set(env, cred);
            let routes = vec![wr03_route(env, "/bot{}/getMe")];
            let store = CredentialStore::load(&routes)
                .await
                .unwrap_or_else(|e| panic!("{cred} must load: {e}"));
            assert!(store.get("tg").is_some());
        }
    }

    /// CR-01 regression. Route `inject_mode: url_path`, `path_pattern:
    /// "/bot{}/"`, allow rule `GET /bot*/getMe`, credential `abc/def`. The
    /// agent request `/bot<phantom>/../botZ/getMe` is evaluated as
    /// `/botZ/getMe` (the `..` pops the whole phantom segment), but after the
    /// splice the wire path is `/botabc/def/../botZ/getMe` -> `/botabc/botZ/getMe`
    /// (the `..` pops only the credential's last segment). The forward gate
    /// cannot see the splice, so the only control is refusing a `/` in a
    /// url_path credential at load. Standard-base64 tokens containing `/` are
    /// refused too; the error points at base64url or header mode.
    #[tokio::test]
    async fn cr01_slash_in_url_path_credential_refused_at_load() {
        let rows: [(&'static str, &str, &str); 4] = [
            ("NONO_CR01_0", "abc/def", "/bot{}/"),
            ("NONO_CR01_1", "abc/def+ghi==", "/bot{}/getMe"),
            ("NONO_CR01_2", "abc/def", "/bot{}/getMe"),
            ("NONO_CR01_3", "SECRET-CR01/x", "/bot{}/"),
        ];
        for (env, cred, replacement) in rows {
            let _g = TestEnvGuard::set(env, cred);
            let mut route = wr03_route(env, replacement);
            route.path_pattern = Some("/bot{}/".to_string());
            let err = CredentialStore::load(&[route])
                .await
                .expect_err("a '/' in a url_path credential must be refused at load");
            let display = err.to_string();
            let debug = format!("{err:?}");
            assert!(
                !display.contains(cred) && !debug.contains(cred),
                "error must never contain the credential"
            );
            assert!(!display.contains("SECRET-CR01") && !debug.contains("SECRET-CR01"));
            assert!(display.contains("route 'tg'"), "error names the route");
            assert!(display.contains("'/'"), "error names the class");
            assert!(display.contains("base64url"), "error names the remedy");
        }
        // Also refused when the route has no path_replacement and no
        // path_pattern (the check is on the credential, not the template).
        let _g = TestEnvGuard::set("NONO_CR01_NOPAT", "abc/def");
        let mut route = wr03_route("NONO_CR01_NOPAT", "/bot{}/");
        route.path_pattern = None;
        route.path_replacement = None;
        assert!(CredentialStore::load(&[route]).await.is_err());
    }

    #[tokio::test]
    async fn wr03_path_shaping_credentials_fail_closed() {
        let rows: [(&'static str, &str); 12] = [
            ("NONO_WR03_BAD_0", ".."),
            ("NONO_WR03_BAD_1", "a/../b"),
            ("NONO_WR03_BAD_2", "a//b"),
            ("NONO_WR03_BAD_3", "%2e%2e"),
            ("NONO_WR03_BAD_4", "a%2fb"),
            ("NONO_WR03_BAD_5", "a;b"),
            ("NONO_WR03_BAD_6", "a#b"),
            ("NONO_WR03_BAD_7", "a\\b"),
            ("NONO_WR03_BAD_8", "/abc"),
            ("NONO_WR03_BAD_9", "abc/"),
            ("NONO_WR03_BAD_10", "a?b"),
            // WR-01: authority delimiter, refused in any url_path credential.
            ("NONO_WR03_BAD_11", "u@evil.example"),
        ];
        for (env, cred) in rows {
            let _g = TestEnvGuard::set(env, cred);
            // `{}` is a whole segment here so `..` forms a real dot segment.
            let routes = vec![wr03_route(env, "/{}/getMe")];
            let res = CredentialStore::load(&routes).await;
            assert!(res.is_err(), "credential {cred:?} must be rejected");
        }
        // `..` glued to a literal prefix (`/bot..`) is not a dot segment.
        let _g = TestEnvGuard::set("NONO_WR03_GLUED", "..");
        let routes = vec![wr03_route("NONO_WR03_GLUED", "/bot{}/getMe")];
        assert!(CredentialStore::load(&routes).await.is_ok());
    }

    #[tokio::test]
    async fn wr03_load_error_never_contains_credential() {
        let sentinel = "SECRET-CRED/../x";
        let _g = TestEnvGuard::set("NONO_WR03_SENTINEL", sentinel);
        let routes = vec![wr03_route("NONO_WR03_SENTINEL", "/bot{}/getMe")];
        let err = CredentialStore::load(&routes)
            .await
            .expect_err("must be rejected");
        let display = err.to_string();
        let debug = format!("{err:?}");
        assert!(!display.contains("SECRET-CRED") && !debug.contains("SECRET-CRED"));
        assert!(display.contains("route 'tg'") && display.contains("path-shaping"));
    }

    // ------------------------------------------------------------------
    // R2-A-WR-03: header values are built in place at exact capacity
    // ------------------------------------------------------------------

    #[test]
    fn session_key_zeroize_bearer_in_place() {
        let key = crate::agent_key::KeyMaterial::new(Zeroizing::new(
            "agentkey-AAAA-1111-secret".to_string(),
        ))
        .unwrap();
        let mut store = CredentialStore::empty();
        store
            .insert_session("svc/hometown", &key, "Authorization", 4_000_000_000)
            .unwrap();
        let entry = store.session_credentials.get("svc/hometown").unwrap();
        let value = &entry.cred.header_value;
        assert_eq!(value.as_str(), "Bearer agentkey-AAAA-1111-secret");
        assert_eq!(value.capacity(), 7 + key.expose().len());
        assert_eq!(value.len(), value.capacity());
        let raw = &entry.cred.raw_credential;
        assert_eq!(raw.as_str(), key.expose());
        assert_eq!(raw.capacity(), key.expose().len());
    }

    #[test]
    fn session_key_zeroize_header_value_builders_match_previous_output() {
        let secret = "s3cr3t/with space+chars";
        for format in [
            "Bearer {}",
            "{}",
            "Token token={}",
            "{} and {}",
            "no placeholder",
        ] {
            let got = build_header_value(format, secret).unwrap();
            assert_eq!(got.as_str(), format.replace("{}", secret), "{format}");
            assert_eq!(got.capacity(), got.len(), "{format} reallocated");
        }
        for plain in ["", "a", "user:pass", "user:paéss", "abcd", "abcde"] {
            let got = build_basic_auth_value(plain).unwrap();
            let want = format!(
                "Basic {}",
                base64::engine::general_purpose::STANDARD.encode(plain.as_bytes())
            );
            assert_eq!(got.as_str(), want, "{plain:?}");
            assert_eq!(got.capacity(), got.len(), "{plain:?} reallocated");
        }
        let bearer = build_bearer_value(secret).unwrap();
        assert_eq!(bearer.as_str(), format!("Bearer {secret}"));
        assert_eq!(bearer.capacity(), 7 + secret.len());
    }

    // ------------------------------------------------------------------
    // R3-A-WR-05: behavioural capacity guards on `CredentialStore::load`
    // ------------------------------------------------------------------

    fn load_route(env: &str, mode: InjectMode, prefix: &str) -> RouteConfig {
        RouteConfig {
            spiffe: None,
            prefix: prefix.to_string(),
            upstream: "https://api.example.com".to_string(),
            credential_key: Some(format!("env://{env}")),
            inject_mode: mode,
            inject_header: "Authorization".to_string(),
            credential_format: None,
            path_pattern: None,
            path_replacement: None,
            query_param_name: None,
            env_var: None,
            endpoint_rules: vec![],
            tls_ca: None,
            oauth2: None,
            aws_auth: None,
            capture: None,
            endpoint_policy: None,
        }
    }

    const LOAD_LENGTHS: [usize; 5] = [1, 31, 32, 100, 1000];

    #[tokio::test]
    async fn credential_load_zeroize_header_capacity_exact() {
        // `str::replace` over a two-piece format happens to land on the exact
        // capacity, so a multi-piece format is what makes a revert visible.
        let formats: [Option<&str>; 2] = [None, Some("pre-{}-mid-{}-post")];
        for (f, format) in formats.iter().enumerate() {
            for (i, len) in LOAD_LENGTHS.iter().enumerate() {
                let env: &'static str = [
                    "NONO_R3_LOAD_HDR_0",
                    "NONO_R3_LOAD_HDR_1",
                    "NONO_R3_LOAD_HDR_2",
                    "NONO_R3_LOAD_HDR_3",
                    "NONO_R3_LOAD_HDR_4",
                ][i];
                let _g = TestEnvGuard::set(env, &"k".repeat(*len));
                let mut route = load_route(env, InjectMode::Header, "svc");
                route.credential_format = format.map(str::to_string);
                let store = CredentialStore::load(&[route])
                    .await
                    .unwrap_or_else(|e| panic!("len {len} must load: {e}"));
                let cred = store.get("svc").expect("loaded");
                let expected = if f == 0 { 7 + *len } else { 14 + 2 * *len };
                assert_eq!(cred.header_value.len(), expected, "len {len} format {f}");
                assert_eq!(
                    cred.header_value.capacity(),
                    cred.header_value.len(),
                    "header_value over-allocated at secret length {len}, format {f}"
                );
                assert_eq!(cred.raw_credential.len(), *len);
            }
        }
    }

    #[tokio::test]
    async fn credential_load_zeroize_basic_auth_capacity_exact() {
        for (i, len) in LOAD_LENGTHS.iter().enumerate() {
            let env: &'static str = [
                "NONO_R3_LOAD_BASIC_0",
                "NONO_R3_LOAD_BASIC_1",
                "NONO_R3_LOAD_BASIC_2",
                "NONO_R3_LOAD_BASIC_3",
                "NONO_R3_LOAD_BASIC_4",
            ][i];
            let _g = TestEnvGuard::set(env, &"k".repeat(*len));
            let store = CredentialStore::load(&[load_route(env, InjectMode::BasicAuth, "svc")])
                .await
                .unwrap_or_else(|e| panic!("len {len} must load: {e}"));
            let cred = store.get("svc").expect("loaded");
            assert!(cred.header_value.starts_with("Basic "), "len {len}");
            assert_eq!(
                cred.header_value.capacity(),
                cred.header_value.len(),
                "header_value over-allocated at secret length {len}"
            );
        }
    }

    #[test]
    fn credential_load_zeroize_url_path_probe_in_place() {
        // (replacement template, secret, loads?) - accept/refuse results are
        // those of the previous `str::replace` implementation.
        let table: [(&str, &str, bool); 18] = [
            ("/bot{}/getMe", "abc123", true),
            ("/bot{}/getMe", "123456:abc_def-ghi==", true),
            ("/bot{}/getMe", "abc/def", false),
            ("/bot{}/getMe", "abc?x", false),
            ("/bot{}/getMe", "abc@host", false),
            ("/{}/x", "..", false),
            ("/{}/x", ".", false),
            ("/bot{}", "%2e%2e", false),
            ("/bot{}", "a%2fb", false),
            ("/bot{}", "a%5cb", false),
            ("/bot{}", "a;b", false),
            ("/bot{}/", "x", true),
            ("/{}/x", "", false),
            ("/a/{}/b", "tok", true),
            ("/a/{}/{}/b", "tok", true),
            ("/a//{}", "tok", false),
            ("/a/{}", "t%25k", false),
            ("/no/placeholder", "tok", true),
        ];
        // Reference: the previous `str::replace` implementation.
        let reference = |template: &str, secret: &str| -> bool {
            if secret.contains('/') {
                return false;
            }
            let baseline = template.replace("{}", "x");
            let probe = template.replace("{}", secret);
            !(secret.contains('?')
                || secret.contains('@')
                || path_is_ambiguous(&probe)
                || url_path_has_dot_segment(&probe)
                || url_path_empty_segments(&probe) > url_path_empty_segments(&baseline))
        };
        let mut refusals = 0;
        for (template, secret, _) in table {
            let got = validate_substituted_url_path("r", Some(template), secret);
            assert_eq!(
                got.is_ok(),
                reference(template, secret),
                "{template:?} / {secret:?}"
            );
            if let Err(e) = got {
                refusals += 1;
                assert!(secret.is_empty() || !e.to_string().contains(secret));
            }
        }
        assert!(
            refusals >= 6,
            "table must exercise refusals, got {refusals}"
        );
        assert!(validate_substituted_url_path("r", None, "abc").is_ok());
    }

    #[test]
    fn user_key_digest_constant_time() {
        use sha2::{Digest, Sha256};
        let mut store = CredentialStore::empty();
        store.insert_for_test(
            "svc".to_string(),
            LoadedCredential {
                inject_mode: InjectMode::Header,
                raw_credential: Zeroizing::new("user-key-value".to_string()),
                header_name: "Authorization".to_string(),
                header_value: Zeroizing::new("Bearer user-key-value".to_string()),
                path_pattern: None,
                path_replacement: None,
                query_param_name: None,
            },
        );
        let matching = <[u8; 32]>::from(Sha256::digest(b"user-key-value"));
        let other = <[u8; 32]>::from(Sha256::digest(b"another"));
        let mut one_bit = matching;
        one_bit[31] ^= 1;
        assert!(store.any_loaded_credential_has_digest(&matching));
        assert!(!store.any_loaded_credential_has_digest(&other));
        assert!(!store.any_loaded_credential_has_digest(&one_bit));
    }

    /// Short-circuiting comparison forms found in `body` after every
    /// whitespace character is removed, so a respelling (`a==b`, `a ==b`,
    /// `.iter()` and `.zip(` on separate lines) is the same text as the
    /// canonical form. The forms are the property "a compare that can stop
    /// at the first differing byte": `==`, `!=`, `.eq(`, `.ne(`, `.cmp(`,
    /// `.partial_cmp(`, element-wise `.all(` / `.zip(` folds, the UFCS
    /// `PartialEq::eq(` (`::eq(`), `.starts_with(`, `matches!(`
    /// (R5-A-IN-03), the UFCS `Ord::cmp(` / `PartialOrd::partial_cmp(`
    /// (`::cmp(` / `::partial_cmp(`), `.ends_with(`, `.contains(` and
    /// `.position(` reached by any receiver (`.into_iter().position(` too;
    /// it subsumes the old `.iter().position(`) (R6-A-IN-03).
    ///
    /// Spelling-only, with a stated residual: the ordering operators `<`,
    /// `>`, `<=` and `>=` between two digests (arrays are `PartialOrd`) are
    /// NOT in the list, because a scanned body's legitimate loop and length
    /// comparisons cannot be told apart from them lexically. The behaviour
    /// tests (matching, other and one-bit digests) are the primary guard.
    fn short_circuit_compare_forms(body: &str) -> Vec<&'static str> {
        // The CLI's `user_key_digest_matches_constant_time` forbids the same
        // list; the cross-platform `tests/compare_forms_parity.rs` parses
        // both lists and asserts they are equal, so keep this one plain
        // string per line.
        const FORBIDDEN: &[&str] = &[
            "==",
            "!=",
            ".eq(",
            ".ne(",
            ".cmp(",
            ".partial_cmp(",
            ".all(",
            ".zip(",
            "::eq(",
            ".starts_with(",
            "matches!(",
            "::cmp(",
            "::partial_cmp(",
            ".ends_with(",
            ".contains(",
            ".position(",
        ];
        let collapsed: String = body.chars().filter(|c| !c.is_whitespace()).collect();
        FORBIDDEN
            .iter()
            .copied()
            .filter(|f| collapsed.contains(f))
            .collect()
    }

    /// Structural guard: the digest compare is `token::constant_time_eq`, not a
    /// short-circuiting compare in any spelling (R3-A-IN-05, R4-A-IN-07). A
    /// secondary guard: `any_loaded_credential_has_digest_*` behaviour tests
    /// are the primary ones, and the contract does not cite this as proof.
    #[test]
    fn user_key_digest_compare_is_constant_time_structurally() {
        let src = include_str!("credential.rs");
        let start = src
            .find(concat!("fn any_loaded_credential_has_", "digest("))
            .expect("fn present");
        let rest = &src[start..];
        let end = rest.find(concat!("\n    ", "\x7d", "\n")).expect("fn end");
        let body = &rest[..end];
        assert!(body.contains("constant_time_eq("), "{body}");
        let found = short_circuit_compare_forms(body);
        assert!(
            found.is_empty(),
            "short-circuit compare {found:?} in {body}"
        );

        // The matcher under test is the one above: every bad spelling, one
        // per line, is flagged; the constant-time call is not.
        let bad = [
            "a==b",
            "a ==b",
            "a.eq(&b)",
            "d[..].eq(&x[..])",
            "a.iter().zip(b).all(|(x, y)| x == y)",
            "a != b",
            "a.cmp(&b)",
            "a.ne(&b)",
            "PartialEq::eq(&d, digest)",
            "<[u8] as PartialEq>::eq(&d[..], &digest[..])",
            "d.starts_with(digest)",
            "d.iter().position(|b| b != x)",
            "d.iter()
    .position(f)",
            "matches!(d, x)",
            // R6-A-IN-03 forms.
            "a.ends_with(b)",
            "Ord::cmp(&a,&b)",
            "PartialOrd::partial_cmp(&a,&b)",
            "x.contains(&y)",
            "a.into_iter().position(|v| v != 0)",
        ];
        for probe in bad {
            assert!(
                !short_circuit_compare_forms(probe).is_empty(),
                "matcher missed {probe:?}"
            );
        }
        // Each R6-A-IN-03 form is caught by its OWN entry, not by an older
        // form that happens to share the text.
        for (probe, form) in [
            ("a.ends_with(b)", ".ends_with("),
            ("Ord::cmp(&a,&b)", "::cmp("),
            ("PartialOrd::partial_cmp(&a,&b)", "::partial_cmp("),
            ("x.contains(&y)", ".contains("),
            ("a.into_iter().position(|v| v != 0)", ".position("),
        ] {
            let found = short_circuit_compare_forms(probe);
            assert!(
                found.contains(&form),
                "{form:?} not found in {probe:?}: {found:?}"
            );
        }
        // Split across lines and spaces, still the same form.
        assert!(!short_circuit_compare_forms("d.iter()\n    .zip(x)").is_empty());
        assert!(!short_circuit_compare_forms("d\n    .eq (&x)").is_empty());
        assert!(
            short_circuit_compare_forms("crate::token::constant_time_eq(&d[..], &digest[..])")
                .is_empty()
        );
    }
}
