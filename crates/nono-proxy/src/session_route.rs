//! Session-scoped injecting reverse routes for agent sessions (Phase 126.1).
//!
//! An agent session mints one short-lived key. The proxy is the only
//! component that puts that key on the wire: for every `inject_on` service it
//! registers a reverse route at `ServiceId::route_path()` (`/svc/<service>`)
//! whose upstream is `https://<fqdn>`, and it refuses CONNECT and absolute-form
//! forward-HTTP to those FQDNs in any host spelling (D-02), so the injecting
//! route is the only way to reach them.
//!
//! Design notes:
//! - D-01: routes are synthesised as ordinary [`RouteConfig`] values (no new
//!   field); TLS interception is not involved.
//! - C3: route registration and the `NONO_SERVICE_<NAME>_URL` env values both
//!   derive their path from the single `ServiceId::route_path()`.
//! - D-12: the key lives in the [`crate::CredentialStore`] with an expiry
//!   deadline; an expired key yields 401, never a credential-less passthrough.
//! - The key is never part of [`ProxyConfig`] (which is `Clone`/`Serialize`);
//!   it travels only as the single [`KeyMaterial`] argument below.
//! - The caller must make sure each `fqdn` is acceptable to the configured
//!   host filter (an allowlist that excludes it denies the route's upstream
//!   leg); this module never widens the allowlist.

use std::collections::HashSet;

use nono::net_filter::{normalize_host, NormalizedHost};
use nono::ServiceId;

use zeroize::Zeroizing;

use crate::agent_key::KeyMaterial;
use crate::config::{InjectMode, ProxyConfig, RouteConfig};
use crate::credential::CredentialStore;
use crate::error::{ProxyError, Result};
use crate::route::RouteStore;
use crate::server::ProxyHandle;

/// Header the agent key is injected under.
const INJECT_HEADER: &str = "Authorization";

/// Digest used by hermetic tests that have no user key: it equals no real
/// SHA-256 output of a credential the tests load.
#[cfg(test)]
const TEST_UNRELATED_DIGEST: [u8; 32] = [0u8; 32];

/// One injected service: which service, and the FQDN its upstream lives at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionRouteSpec {
    /// The service the key is injected on.
    pub service: ServiceId,
    /// The service's fully qualified domain name (no scheme, port or path).
    pub fqdn: String,
}

/// Route key (prefix) for a service: `ServiceId::route_path()` without the
/// leading slash, e.g. `svc/hometown`. The ONE derivation used for route
/// registration (C3).
fn route_key(service: ServiceId) -> String {
    service.route_path().trim_start_matches('/').to_string()
}

/// Synthesise the internal route for one service (D-01).
fn session_route_config(service: ServiceId, upstream: String) -> RouteConfig {
    RouteConfig {
        prefix: route_key(service),
        upstream,
        credential_key: None,
        inject_mode: InjectMode::Header,
        inject_header: INJECT_HEADER.to_string(),
        credential_format: None,
        path_pattern: None,
        path_replacement: None,
        query_param_name: None,
        env_var: None,
        endpoint_rules: Vec::new(),
        tls_ca: None,
        oauth2: None,
        aws_auth: None,
        spiffe: None,
        capture: None,
        endpoint_policy: None,
    }
}

/// The `NONO_SERVICE_<NAME>_URL` variables for `services` (D-04): exactly one
/// pair per entry, in order, nothing else. The URL is
/// `http://127.0.0.1:<port>` + `ServiceId::route_path()` (C1: http scheme, IPv4
/// literal, no userinfo/query/fragment/trailing slash) - the same path the
/// route is registered under (C3).
#[must_use]
pub fn session_service_env_vars(port: u16, services: &[ServiceId]) -> Vec<(String, String)> {
    services
        .iter()
        .map(|service| {
            (
                format!("NONO_SERVICE_{}_URL", service.as_str().to_ascii_uppercase()),
                format!("http://127.0.0.1:{port}{}", service.route_path()),
            )
        })
        .collect()
}

/// Validated session inputs, consumed by `server::start_inner`.
pub(crate) struct SessionSetup {
    key: KeyMaterial,
    expires_at_unix: u64,
    /// SHA-256 of the user key the session was minted from. Every route
    /// credential the proxy loaded is compared against it and a match refuses
    /// the start (R2-B-CR-03, value half). Never logged.
    user_key_digest: Zeroizing<[u8; 32]>,
    /// `(service, normalised host, upstream URL)`
    routes: Vec<(ServiceId, String, String)>,
}

impl SessionSetup {
    fn from_specs(
        key: KeyMaterial,
        expires_at_unix: u64,
        user_key_digest: &[u8; 32],
        specs: &[SessionRouteSpec],
    ) -> Result<Self> {
        let mut routes = Vec::with_capacity(specs.len());
        let mut seen = HashSet::new();
        for spec in specs {
            if !seen.insert(spec.service) {
                return Err(ProxyError::Config(format!(
                    "duplicate session route for service '{}'",
                    spec.service.as_str()
                )));
            }
            let host = match normalize_host(&spec.fqdn) {
                Ok(NormalizedHost::Domain(d)) => d,
                _ => {
                    return Err(ProxyError::Config(format!(
                        "session route for service '{}': fqdn is not a valid domain name",
                        spec.service.as_str()
                    )))
                }
            };
            // `normalize_host` accepts only a bare host; reject anything that
            // would smuggle a port, path or userinfo into the upstream URL.
            if spec
                .fqdn
                .chars()
                .any(|c| matches!(c, '/' | ':' | '@' | '?' | '#' | '%' | '[' | ']' | '\\'))
            {
                return Err(ProxyError::Config(format!(
                    "session route for service '{}': fqdn must be a bare host name",
                    spec.service.as_str()
                )));
            }
            let upstream = format!("https://{host}");
            routes.push((spec.service, host, upstream));
        }
        Ok(Self {
            key,
            expires_at_unix,
            user_key_digest: Zeroizing::new(*user_key_digest),
            routes,
        })
    }

    /// Test constructor with explicit upstream URLs (hermetic TLS upstreams
    /// live on loopback, which `from_specs` deliberately cannot express).
    #[cfg(test)]
    fn for_test(
        key: KeyMaterial,
        expires_at_unix: u64,
        routes: Vec<(ServiceId, String, String)>,
    ) -> Self {
        Self {
            key,
            expires_at_unix,
            user_key_digest: Zeroizing::new(TEST_UNRELATED_DIGEST),
            routes,
        }
    }

    /// Refuse when any route credential the proxy loaded from a credential
    /// source carries the session's user key (the agent-key route is the only
    /// route allowed to send an agent key, and it is installed AFTER this
    /// check from the minted key, never from a source). Reports no value,
    /// hash or route name.
    pub(crate) fn refuse_user_key_credentials(&self, store: &CredentialStore) -> Result<()> {
        if store.any_loaded_credential_has_digest(&self.user_key_digest) {
            return Err(ProxyError::Config(
                "a route credential carries the agent session's user key; refusing to start the session proxy (the value is not shown)"
                    .to_string(),
            ));
        }
        Ok(())
    }

    pub(crate) fn services(&self) -> Vec<ServiceId> {
        self.routes.iter().map(|(s, _, _)| *s).collect()
    }

    /// Load the session routes and merge them into `store`, recording the
    /// injected FQDNs for the host-only refusal.
    pub(crate) async fn install_routes(&self, store: &mut RouteStore) -> Result<()> {
        let configs: Vec<RouteConfig> = self
            .routes
            .iter()
            .map(|(service, _, upstream)| session_route_config(*service, upstream.clone()))
            .collect();
        let loaded = RouteStore::load(&configs).await?;
        let hosts: HashSet<String> = self.routes.iter().map(|(_, h, _)| h.clone()).collect();
        store.merge_session_routes(loaded, hosts)
    }

    /// Insert one expiring credential per route (a per-route duplicate of the
    /// single key).
    pub(crate) fn install_credentials(&self, store: &mut CredentialStore) -> Result<()> {
        for (service, _, _) in &self.routes {
            let copy = self.key.duplicate_for_route();
            store.insert_session(
                &route_key(*service),
                &copy,
                INJECT_HEADER,
                self.expires_at_unix,
            )?;
        }
        Ok(())
    }
}

/// Refuse an agent-session allowlist that is empty or allow-all.
///
/// Classification is `nono::net_filter::allow_entry_is_allow_all` (over the
/// parsed pattern, not a string compare); a malformed entry is a refusal too
/// (fail closed). The CLI mirror is `validate_inject_allowlist`.
///
/// # Errors
///
/// `ProxyError::Config` on an empty list, any allow-all entry, or any
/// malformed entry.
pub fn validate_session_allowlist(allowed_hosts: &[String]) -> Result<()> {
    if allowed_hosts.is_empty() {
        return Err(ProxyError::Config(
            "agent sessions require a non-empty network allowlist".to_string(),
        ));
    }
    for entry in allowed_hosts {
        match nono::net_filter::allow_entry_is_allow_all(entry) {
            Ok(false) => {}
            Ok(true) => {
                return Err(ProxyError::Config(
                    "agent sessions refuse an allow-all allowlist entry ('*'); \
                     list the hosts the agent may reach"
                        .to_string(),
                ));
            }
            Err(e) => {
                return Err(ProxyError::Config(format!(
                    "agent session allowlist entry is invalid: {e}"
                )));
            }
        }
    }
    Ok(())
}

/// Start a proxy with session-scoped injecting routes.
///
/// `key` is validated agent-key material; it is duplicated internally per
/// route so the caller holds exactly one. `expires_at_unix` is the key's
/// deadline (seconds since the epoch); once reached, requests on the session
/// routes are answered 401 and never forwarded. `user_key_digest` is the
/// SHA-256 of the user key the session was minted from: the start is refused
/// when any route credential the proxy loads has that digest.
///
/// # Errors
///
/// Fails closed on an empty `cfg.allowed_hosts`, on any allow-all entry, on a
/// malformed entry, on an invalid or duplicate `fqdn`/service, and on any error
/// the underlying proxy start reports.
///
/// An agent session never runs on an allow-all filter (A-WR-01, R2-A-WR-01):
/// the filter is always strict here, whatever `cfg.strict_filter` says, and an
/// empty or allow-all allowlist is refused ([`validate_session_allowlist`]).
/// This mirrors the CLI rule in `nono-cli`
/// `profile::agent::validate_inject_allowlist` (two mirrors of one rule, both
/// driven by `nono::net_filter::allow_entry_is_allow_all`; an embedder that
/// bypasses the CLI still gets it).
pub async fn start_with_session_routes(
    mut cfg: ProxyConfig,
    key: KeyMaterial,
    expires_at_unix: u64,
    user_key_digest: &[u8; 32],
    routes: Vec<SessionRouteSpec>,
) -> Result<ProxyHandle> {
    validate_session_allowlist(&cfg.allowed_hosts)?;
    cfg.strict_filter = true;
    let setup = SessionSetup::from_specs(key, expires_at_unix, user_key_digest, &routes)?;
    crate::server::start_inner(cfg, Some(setup)).await
}

/// Test-only: route and credential stores for the single Hometown session
/// route whose upstream is the loopback `127.0.0.1:{port}` (R3-A-WR-03
/// lifetime proof in `server::tests`).
#[cfg(test)]
pub(crate) async fn session_stores_for_test(
    port: u16,
    expires_at_unix: u64,
) -> (RouteStore, CredentialStore) {
    let setup = SessionSetup::for_test(
        KeyMaterial::new(Zeroizing::new("agentkey-LIFETIME-secret".to_string()))
            .expect("test key material"),
        expires_at_unix,
        vec![(
            ServiceId::Hometown,
            "127.0.0.1".to_string(),
            format!("https://127.0.0.1:{port}"),
        )],
    );
    let mut routes = RouteStore::empty();
    setup
        .install_routes(&mut routes)
        .await
        .expect("install test session routes");
    let mut creds = CredentialStore::empty();
    setup
        .install_credentials(&mut creds)
        .expect("install test session credential");
    (routes, creds)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};
    use zeroize::Zeroizing;

    const AGENT_KEY: &str = "agentkey-AAAA-1111-secret";
    const FAR_FUTURE: u64 = 4_000_000_000;

    fn key() -> KeyMaterial {
        KeyMaterial::new(Zeroizing::new(AGENT_KEY.to_string())).unwrap()
    }

    // ------------------------------------------------------------------
    // C1 / C3 / D-04: env URLs
    // ------------------------------------------------------------------

    fn assert_c1_form(raw: &str, port: u16, service: ServiceId) {
        let u = url::Url::parse(raw).unwrap();
        assert_eq!(u.scheme(), "http", "{raw}");
        assert_eq!(
            u.host(),
            Some(url::Host::Ipv4(std::net::Ipv4Addr::new(127, 0, 0, 1))),
            "host must be the IPv4 literal 127.0.0.1: {raw}"
        );
        assert_eq!(u.port_or_known_default(), Some(port), "{raw}");
        assert_eq!(u.username(), "", "{raw}");
        assert!(u.password().is_none(), "{raw}");
        assert!(u.query().is_none(), "{raw}");
        assert!(u.fragment().is_none(), "{raw}");
        assert_eq!(u.path(), service.route_path(), "{raw}");
        assert!(!raw.ends_with('/'), "no trailing slash: {raw}");
        assert_eq!(
            raw,
            format!("http://127.0.0.1:{port}{}", service.route_path())
        );
    }

    #[test]
    fn session_route_env_urls_exact_form() {
        let vars = session_service_env_vars(40123, ServiceId::ALL);
        assert_eq!(vars.len(), ServiceId::ALL.len());
        for (service, (name, url)) in ServiceId::ALL.iter().zip(vars.iter()) {
            assert_eq!(
                name,
                &format!("NONO_SERVICE_{}_URL", service.as_str().to_ascii_uppercase())
            );
            assert_c1_form(url, 40123, *service);
        }
    }

    /// Perturbation: the same assertion helper must reject `localhost`.
    #[test]
    #[should_panic]
    fn session_route_env_url_localhost_is_rejected_by_c1_helper() {
        let bad = format!("http://localhost:40123{}", ServiceId::Hometown.route_path());
        assert_c1_form(&bad, 40123, ServiceId::Hometown);
    }

    #[test]
    #[should_panic]
    fn session_route_env_url_trailing_slash_is_rejected_by_c1_helper() {
        let bad = format!("http://127.0.0.1:40123{}/", ServiceId::Olive.route_path());
        assert_c1_form(&bad, 40123, ServiceId::Olive);
    }

    #[test]
    fn session_route_env_only_for_requested_services() {
        let vars = session_service_env_vars(1234, &[ServiceId::Olive, ServiceId::Gateway]);
        let names: Vec<&str> = vars.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(
            names,
            ["NONO_SERVICE_OLIVE_URL", "NONO_SERVICE_GATEWAY_URL"]
        );
        assert!(session_service_env_vars(1234, &[]).is_empty());
    }

    /// C3: the prefix a route is registered under equals the env URL's path.
    #[tokio::test]
    async fn session_route_registration_and_env_agree_for_every_service() {
        for service in ServiceId::ALL {
            let url = &session_service_env_vars(9, &[*service])[0].1;
            let path = url::Url::parse(url).unwrap().path().to_string();
            assert_eq!(path.trim_start_matches('/'), route_key(*service));

            let setup = SessionSetup::for_test(
                key(),
                FAR_FUTURE,
                vec![(
                    *service,
                    "h.example.com".to_string(),
                    "https://h.example.com".to_string(),
                )],
            );
            let mut store = RouteStore::empty();
            setup.install_routes(&mut store).await.unwrap();
            assert!(
                store.get(&route_key(*service)).is_some(),
                "route registered under the same key the env URL names"
            );
        }
    }

    // ------------------------------------------------------------------
    // start_with_session_routes: validation + handle env
    // ------------------------------------------------------------------

    /// A session proxy config: agent sessions require a non-empty, strict
    /// allowlist (A-WR-01). Covers the injected test FQDNs and the loopback
    /// echo upstream the non-injected-host tunnel test dials.
    fn session_cfg() -> ProxyConfig {
        ProxyConfig {
            enable_network_audit: true,
            allowed_hosts: vec![
                "hometown.example.com".to_string(),
                "olive.example.com".to_string(),
                "127.0.0.1".to_string(),
            ],
            ..ProxyConfig::default()
        }
    }

    fn spec(service: ServiceId, fqdn: &str) -> SessionRouteSpec {
        SessionRouteSpec {
            service,
            fqdn: fqdn.to_string(),
        }
    }

    #[tokio::test]
    async fn session_route_start_rejects_bad_fqdns() {
        for bad in [
            "",
            "a/b.example.com",
            "host.example.com:443",
            "user@host.example.com",
            "1.2.3.4",
            "[::1]",
            "host.example.com?x",
            "host .example.com",
            "host%2eexample.com",
        ] {
            let r = start_with_session_routes(
                session_cfg(),
                key(),
                FAR_FUTURE,
                &TEST_UNRELATED_DIGEST,
                vec![spec(ServiceId::Hometown, bad)],
            )
            .await;
            assert!(r.is_err(), "fqdn {bad:?} must be rejected");
        }
    }

    #[tokio::test]
    async fn session_route_start_rejects_duplicate_service() {
        let r = start_with_session_routes(
            session_cfg(),
            key(),
            FAR_FUTURE,
            &TEST_UNRELATED_DIGEST,
            vec![
                spec(ServiceId::Hometown, "a.example.com"),
                spec(ServiceId::Hometown, "b.example.com"),
            ],
        )
        .await;
        assert!(r.is_err());
    }

    #[tokio::test]
    async fn session_route_handle_env_has_only_d04_vars_no_base_url() {
        let handle = start_with_session_routes(
            session_cfg(),
            key(),
            FAR_FUTURE,
            &TEST_UNRELATED_DIGEST,
            vec![
                spec(ServiceId::Hometown, "hometown.example.com"),
                spec(ServiceId::Olive, "olive.example.com"),
            ],
        )
        .await
        .unwrap();
        let env = handle.env_vars();
        assert!(
            env.iter().all(|(k, v)| !k.ends_with("_BASE_URL")
                && !k.starts_with("NONO_SERVICE_")
                && !v.contains(AGENT_KEY)),
            "base proxy env must carry no session-route or key material: {env:?}"
        );
        let session = handle.session_env_vars();
        assert_eq!(session.len(), 2);
        // Phase 126.1 plan 20 (B-IN-06): the installed-route count the
        // supervisor's `AgentKeyInjection` evidence is derived from.
        assert_eq!(handle.session_route_count(), 2);
        assert_c1_form(&session[0].1, handle.port, ServiceId::Hometown);
        assert_c1_form(&session[1].1, handle.port, ServiceId::Olive);
        assert!(
            !session.iter().any(|(k, _)| k.contains("GATEWAY")),
            "no var for a service outside inject_on"
        );
        handle.shutdown();
    }

    #[test]
    fn session_route_credential_debug_is_redacted() {
        let mut store = CredentialStore::empty();
        store
            .insert_session("svc/hometown", &key(), INJECT_HEADER, FAR_FUTURE)
            .unwrap();
        let dbg = format!("{store:?}");
        assert!(!dbg.contains(AGENT_KEY), "{dbg}");
        assert!(!format!("{:?}", key()).contains(AGENT_KEY));
    }

    // ------------------------------------------------------------------
    // Tri-state lookup with an injected clock (no sleeping)
    // ------------------------------------------------------------------

    #[test]
    fn session_route_expiry_lookup_is_tri_state() {
        use crate::credential::CredentialLookup;
        let clock = Arc::new(AtomicU64::new(1_000));
        let mut store = CredentialStore::empty();
        store.set_test_clock(Arc::clone(&clock));
        store
            .insert_session("svc/hometown", &key(), INJECT_HEADER, 1_005)
            .unwrap();
        assert!(matches!(
            store.lookup("svc/hometown"),
            CredentialLookup::Active { .. }
        ));
        assert!(matches!(store.lookup("svc/olive"), CredentialLookup::None));
        clock.store(1_004, Ordering::SeqCst);
        assert!(matches!(
            store.lookup("svc/hometown"),
            CredentialLookup::Active { .. }
        ));
        clock.store(1_005, Ordering::SeqCst);
        assert!(
            matches!(store.lookup("svc/hometown"), CredentialLookup::Expired),
            "deadline reached => Expired (not None)"
        );
        clock.store(9_999, Ordering::SeqCst);
        assert!(matches!(
            store.lookup("svc/hometown"),
            CredentialLookup::Expired
        ));
    }

    // ------------------------------------------------------------------
    // Hermetic TLS upstream + reverse-proxy driver
    // ------------------------------------------------------------------

    struct Upstream {
        port: u16,
        cert: rustls::pki_types::CertificateDer<'static>,
        accepted: Arc<AtomicUsize>,
        requests: Arc<Mutex<Vec<String>>>,
        task: tokio::task::JoinHandle<()>,
    }

    impl Drop for Upstream {
        fn drop(&mut self) {
            self.task.abort();
        }
    }

    /// Loop-accepting TLS upstream on loopback whose certificate names
    /// `127.0.0.1` only. Counts TCP accepts and records every full request.
    async fn spawn_upstream() -> Upstream {
        spawn_upstream_with_body("ok").await
    }

    async fn spawn_upstream_with_body(resp_body: &'static str) -> Upstream {
        let key_pair = rcgen::KeyPair::generate().unwrap();
        let params = rcgen::CertificateParams::new(vec!["127.0.0.1".to_string()]).unwrap();
        let cert = params.self_signed(&key_pair).unwrap();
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
        .unwrap();
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(server_config));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let accepted = Arc::new(AtomicUsize::new(0));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let (acc, reqs) = (Arc::clone(&accepted), Arc::clone(&requests));
        let task = tokio::spawn(async move {
            loop {
                let Ok((tcp, _)) = listener.accept().await else {
                    return;
                };
                acc.fetch_add(1, Ordering::SeqCst);
                let acceptor = acceptor.clone();
                let reqs = Arc::clone(&reqs);
                let resp = format!(
                    "HTTP/1.1 200 OK
Content-Length: {}

{resp_body}",
                    resp_body.len()
                );
                tokio::spawn(async move {
                    let Ok(mut tls) = acceptor.accept(tcp).await else {
                        return;
                    };
                    let mut buf = Vec::new();
                    let mut tmp = [0u8; 4096];
                    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        match tls.read(&mut tmp).await {
                            Ok(0) | Err(_) => break,
                            Ok(n) => buf.extend_from_slice(&tmp[..n]),
                        }
                    }
                    reqs.lock()
                        .unwrap()
                        .push(String::from_utf8_lossy(&buf).into_owned());
                    let _ = tls.write_all(resp.as_bytes()).await;
                    let _ = tls.flush().await;
                    let _ = tls.shutdown().await;
                });
            }
        });
        Upstream {
            port,
            cert: cert_der,
            accepted,
            requests,
            task,
        }
    }

    struct Driven {
        result: Result<()>,
        response: String,
    }

    /// Drive one request through `handle_reverse_proxy` with a client TLS
    /// config that trusts `upstream_cert` only.
    async fn drive(
        route_store: &RouteStore,
        credential_store: &CredentialStore,
        upstream_cert: &rustls::pki_types::CertificateDer<'static>,
        audit_log: Option<&crate::audit::SharedAuditLog>,
        path: &str,
        session_token: &str,
    ) -> Driven {
        drive_with(
            route_store,
            credential_store,
            upstream_cert,
            audit_log,
            path,
            session_token,
            session_token,
        )
        .await
    }

    async fn drive_with(
        route_store: &RouteStore,
        credential_store: &CredentialStore,
        upstream_cert: &rustls::pki_types::CertificateDer<'static>,
        audit_log: Option<&crate::audit::SharedAuditLog>,
        path: &str,
        session_token: &str,
        header_token: &str,
    ) -> Driven {
        drive_full(
            route_store,
            credential_store,
            upstream_cert,
            audit_log,
            path,
            session_token,
            header_token,
            "",
            b"",
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn drive_full(
        route_store: &RouteStore,
        credential_store: &CredentialStore,
        upstream_cert: &rustls::pki_types::CertificateDer<'static>,
        audit_log: Option<&crate::audit::SharedAuditLog>,
        path: &str,
        session_token: &str,
        header_token: &str,
        extra_headers: &str,
        body: &[u8],
    ) -> Driven {
        drive_full_bounded(
            route_store,
            credential_store,
            upstream_cert,
            audit_log,
            path,
            session_token,
            header_token,
            extra_headers,
            body,
            crate::reverse::ReverseBounds::PRODUCTION,
        )
        .await
    }

    /// `drive_full` with caller-chosen reverse time bounds (R3-A-WR-03).
    #[allow(clippy::too_many_arguments)]
    async fn drive_full_bounded(
        route_store: &RouteStore,
        credential_store: &CredentialStore,
        upstream_cert: &rustls::pki_types::CertificateDer<'static>,
        audit_log: Option<&crate::audit::SharedAuditLog>,
        path: &str,
        session_token: &str,
        header_token: &str,
        extra_headers: &str,
        body: &[u8],
        bounds: crate::reverse::ReverseBounds,
    ) -> Driven {
        let mut roots = rustls::RootCertStore::empty();
        roots.add(upstream_cert.clone()).unwrap();
        let client_cfg = Arc::new(
            rustls::ClientConfig::builder_with_provider(Arc::new(
                rustls::crypto::ring::default_provider(),
            ))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth(),
        );
        let connector = tokio_rustls::TlsConnector::from(Arc::clone(&client_cfg));
        let pool = crate::pool::UpstreamPool::new(Arc::clone(&client_cfg), false);
        let token = Zeroizing::new(session_token.to_string());
        let filter = crate::filter::ProxyFilter::allow_all();
        let capture = crate::capture::CapturePhantomStore::new();
        let limiter = crate::rate_limit::RouteRateLimiter::default();
        let ctx = crate::reverse::ReverseProxyCtx {
            route_store,
            credential_store,
            session_token: &token,
            filter: &filter,
            tls_connector: &connector,
            default_tls_config: &client_cfg,
            upstream_pool: &pool,
            audit_log,
            capture_store: &capture,
            require_auth: true,
            rate_limiter: &limiter,
            bounds,
        };
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (c, a) = tokio::join!(TcpStream::connect(addr), listener.accept());
        let mut server_stream = a.unwrap().0;
        let mut client = c.unwrap();
        let method = if body.is_empty() { "GET" } else { "POST" };
        let first_line = format!("{method} {path} HTTP/1.1");
        let headers = format!(
            "Host: 127.0.0.1\r\nAuthorization: Bearer {header_token}\r\n{extra_headers}\r\n"
        );
        let result = crate::reverse::handle_reverse_proxy(
            &first_line,
            &mut server_stream,
            &crate::http_headers::parse_request_headers(headers.as_bytes()).unwrap(),
            &ctx,
            body,
        )
        .await;
        drop(server_stream);
        let mut buf = Vec::new();
        let _ = client.read_to_end(&mut buf).await;
        Driven {
            result,
            response: String::from_utf8_lossy(&buf).into_owned(),
        }
    }

    async fn stores_for(
        upstream_host: &str,
        upstream_port: u16,
        services: &[ServiceId],
        expires_at: u64,
        clock: Option<Arc<AtomicU64>>,
    ) -> (RouteStore, CredentialStore) {
        let setup = SessionSetup::for_test(
            key(),
            expires_at,
            services
                .iter()
                .map(|s| {
                    (
                        *s,
                        upstream_host.to_string(),
                        format!("https://{upstream_host}:{upstream_port}"),
                    )
                })
                .collect(),
        );
        let mut routes = RouteStore::empty();
        setup.install_routes(&mut routes).await.unwrap();
        let mut creds = CredentialStore::empty();
        setup.install_credentials(&mut creds).unwrap();
        if let Some(c) = clock {
            creds.set_test_clock(c);
        }
        (routes, creds)
    }

    const SESSION_TOKEN: &str = "sessiontoken-ZZZZ-9999";

    #[tokio::test]
    async fn session_route_injects_agent_key_on_hometown() {
        let up = spawn_upstream().await;
        let (routes, creds) = stores_for(
            "127.0.0.1",
            up.port,
            &[ServiceId::Hometown, ServiceId::Olive],
            FAR_FUTURE,
            None,
        )
        .await;
        let d = drive(
            &routes,
            &creds,
            &up.cert,
            None,
            "/svc/hometown/v1/x?q=1",
            SESSION_TOKEN,
        )
        .await;
        d.result.unwrap();
        assert!(d.response.starts_with("HTTP/1.1 200"), "{}", d.response);
        let reqs = up.requests.lock().unwrap().clone();
        assert_eq!(reqs.len(), 1);
        assert!(reqs[0].starts_with("GET /v1/x?q=1 HTTP/1.1"), "{}", reqs[0]);
        assert!(
            reqs[0].contains(&format!("Bearer {AGENT_KEY}")),
            "agent key injected: {}",
            reqs[0]
        );
        assert!(
            !reqs[0].contains(SESSION_TOKEN),
            "the child's session token must not reach the upstream"
        );
    }

    // ------------------------------------------------------------------
    // R3-A-WR-03: keep-alive / trickling upstreams on the agent key's route
    // ------------------------------------------------------------------

    /// What a held-open upstream does after reading the request head.
    #[derive(Clone, Copy)]
    enum Hold {
        /// Answer in full with a Content-Length body, then keep the socket open.
        Respond,
        /// Send headers promising 1 MB, then one byte every 100 ms forever.
        Trickle,
    }

    /// Like `spawn_upstream_with_body`, but never closes the TLS stream: the
    /// keep-alive upstream shape the original helper hides. Records every
    /// request head. The task ends when the returned `Upstream` is dropped.
    async fn spawn_keepalive_upstream(hold: Hold) -> Upstream {
        let key_pair = rcgen::KeyPair::generate().unwrap();
        let params = rcgen::CertificateParams::new(vec!["127.0.0.1".to_string()]).unwrap();
        let cert = params.self_signed(&key_pair).unwrap();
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
        .unwrap();
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(server_config));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let accepted = Arc::new(AtomicUsize::new(0));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let (acc, reqs) = (Arc::clone(&accepted), Arc::clone(&requests));
        let task = tokio::spawn(async move {
            loop {
                let Ok((tcp, _)) = listener.accept().await else {
                    return;
                };
                acc.fetch_add(1, Ordering::SeqCst);
                let acceptor = acceptor.clone();
                let reqs = Arc::clone(&reqs);
                tokio::spawn(async move {
                    let Ok(mut tls) = acceptor.accept(tcp).await else {
                        return;
                    };
                    let mut buf = Vec::new();
                    let mut tmp = [0u8; 4096];
                    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        match tls.read(&mut tmp).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => buf.extend_from_slice(&tmp[..n]),
                        }
                    }
                    reqs.lock()
                        .unwrap()
                        .push(String::from_utf8_lossy(&buf).into_owned());
                    match hold {
                        Hold::Respond => {
                            let _ = tls
                                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
                                .await;
                            let _ = tls.flush().await;
                            std::future::pending::<()>().await;
                        }
                        Hold::Trickle => {
                            let _ = tls
                                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1000000\r\n\r\n")
                                .await;
                            let _ = tls.flush().await;
                            loop {
                                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                                if tls.write_all(b"x").await.is_err() || tls.flush().await.is_err()
                                {
                                    return;
                                }
                            }
                        }
                    }
                });
            }
        });
        Upstream {
            port,
            cert: cert_der,
            accepted,
            requests,
            task,
        }
    }

    fn bounds_ms(idle_ms: u64, deadline_ms: u64) -> crate::reverse::ReverseBounds {
        crate::reverse::ReverseBounds {
            connect: std::time::Duration::from_secs(5),
            idle: std::time::Duration::from_millis(idle_ms),
            response_deadline: std::time::Duration::from_millis(deadline_ms),
        }
    }

    /// The upstream answers with Content-Length and never closes. The client
    /// still gets the full response and EOF, within the idle bound, and the
    /// upstream was asked to close.
    #[tokio::test]
    async fn session_route_keepalive_upstream_closes_at_idle() {
        let up = spawn_keepalive_upstream(Hold::Respond).await;
        let (routes, creds) = stores_for(
            "127.0.0.1",
            up.port,
            &[ServiceId::Hometown],
            FAR_FUTURE,
            None,
        )
        .await;
        let start = std::time::Instant::now();
        let d = tokio::time::timeout(
            std::time::Duration::from_secs(8),
            drive_full_bounded(
                &routes,
                &creds,
                &up.cert,
                None,
                "/svc/hometown/v1/x",
                SESSION_TOKEN,
                SESSION_TOKEN,
                "",
                b"",
                bounds_ms(500, 60_000),
            ),
        )
        .await
        .expect("session route hung against a keep-alive upstream: exchange is unbounded");
        let elapsed = start.elapsed();
        d.result.unwrap();
        assert!(d.response.starts_with("HTTP/1.1 200"), "{}", d.response);
        assert!(
            d.response.ends_with("ok"),
            "full body relayed: {}",
            d.response
        );
        assert!(
            elapsed < std::time::Duration::from_millis(500 + 2_000),
            "closed long after the idle bound: {elapsed:?}"
        );
        let reqs = up.requests.lock().unwrap().clone();
        assert_eq!(reqs.len(), 1);
        let closes = reqs[0]
            .split("\r\n")
            .filter(|l| l.eq_ignore_ascii_case("connection: close"))
            .count();
        assert_eq!(
            closes, 1,
            "upstream must see Connection: close: {}",
            reqs[0]
        );
    }

    /// A session credential that expires 2 s from now and an upstream that
    /// trickles: the relay ends at the key's TTL although the configured
    /// overall deadline and the idle bound are far longer.
    #[tokio::test]
    async fn session_route_deadline_capped_at_key_ttl() {
        let up = spawn_keepalive_upstream(Hold::Trickle).await;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let (routes, creds) =
            stores_for("127.0.0.1", up.port, &[ServiceId::Hometown], now + 2, None).await;
        let start = std::time::Instant::now();
        let d = tokio::time::timeout(
            std::time::Duration::from_secs(8),
            drive_full_bounded(
                &routes,
                &creds,
                &up.cert,
                None,
                "/svc/hometown/v1/x",
                SESSION_TOKEN,
                SESSION_TOKEN,
                "",
                b"",
                bounds_ms(60_000, 3_600_000),
            ),
        )
        .await
        .expect("relay outlived the agent key's TTL: deadline not capped");
        let elapsed = start.elapsed();
        d.result.unwrap();
        assert!(d.response.starts_with("HTTP/1.1 200"), "{}", d.response);
        assert!(
            elapsed < std::time::Duration::from_millis(2_000 + 2_000),
            "relay ran past the key TTL: {elapsed:?}"
        );
    }

    // ------------------------------------------------------------------
    // R2-A-WR-04: session routes forward an allowlist of client headers
    // ------------------------------------------------------------------

    /// Lowercase header names of the request head the upstream received.
    fn upstream_header_names(raw: &str) -> Vec<String> {
        let head = raw.split("\r\n\r\n").next().unwrap_or("");
        head.split("\r\n")
            .skip(1)
            .filter_map(|l| l.split_once(':').map(|(n, _)| n.to_ascii_lowercase()))
            .collect()
    }

    #[test]
    fn session_header_allowlist_drops_others() {
        // Runs under a scoped subscriber like the log-sentinel tests so the
        // tracing callsite interest is stable when tests run in parallel.
        let _ = capture_logs(async {
            let up = spawn_upstream().await;
            let (routes, creds) = stores_for(
                "127.0.0.1",
                up.port,
                &[ServiceId::Hometown],
                FAR_FUTURE,
                None,
            )
            .await;
            let body = b"{}";
            let extra = format!(
                "Cookie: s=1\r\nX-Api-Key: k\r\nForwarded: for=1.2.3.4\r\n\
    X-Forwarded-Host: other-tenant.example.com\r\nX-Forwarded-For: 1.2.3.4\r\n\
    X-Original-URL: /admin\r\nX-Rewrite-URL: /admin\r\nX-HTTP-Method-Override: DELETE\r\n\
    X-Foo: bar\r\nAccept: */*\r\nContent-Type: application/json\r\nContent-Length: {}\r\n",
                body.len()
            );
            let d = drive_full(
                &routes,
                &creds,
                &up.cert,
                None,
                "/svc/hometown/v1/x",
                SESSION_TOKEN,
                SESSION_TOKEN,
                &extra,
                body,
            )
            .await;
            d.result.unwrap();
            assert!(d.response.starts_with("HTTP/1.1 200"), "{}", d.response);
            let reqs = up.requests.lock().unwrap().clone();
            assert_eq!(reqs.len(), 1);
            let mut names = upstream_header_names(&reqs[0]);
            names.sort();
            assert_eq!(
                names,
                [
                    "accept",
                    "authorization",
                    "connection",
                    "content-length",
                    "content-type",
                    "host"
                ],
                "{}",
                reqs[0]
            );
            assert!(
                reqs[0].contains(&format!("Authorization: Bearer {AGENT_KEY}\r\n")),
                "{}",
                reqs[0]
            );
            assert!(!reqs[0].contains(SESSION_TOKEN));
            assert!(!reqs[0].to_ascii_lowercase().contains("other-tenant"));
        });
    }

    #[test]
    fn session_header_allowlist_every_allowed_name_passes() {
        // Runs under a scoped subscriber like the log-sentinel tests so the
        // tracing callsite interest is stable when tests run in parallel.
        let _ = capture_logs(async {
            let up = spawn_upstream().await;
            let (routes, creds) = stores_for(
                "127.0.0.1",
                up.port,
                &[ServiceId::Hometown],
                FAR_FUTURE,
                None,
            )
            .await;
            let extra =
                "aCcEpT: a\r\nACCEPT-Encoding: b\r\nAccept-LANGUAGE: c\r\nContent-TYPE: d\r\n\
    content-ENCODING: e\r\nUSER-agent: f\r\nX-Request-ID: g\r\nIdempotency-KEY: h\r\n";
            let d = drive_full(
                &routes,
                &creds,
                &up.cert,
                None,
                "/svc/hometown/v1/x",
                SESSION_TOKEN,
                SESSION_TOKEN,
                extra,
                b"",
            )
            .await;
            d.result.unwrap();
            let reqs = up.requests.lock().unwrap().clone();
            assert_eq!(reqs.len(), 1);
            for line in extra.split("\r\n").filter(|l| !l.is_empty()) {
                assert!(
                    reqs[0].contains(&format!("\r\n{line}\r\n")),
                    "{line:?} must pass with original casing: {}",
                    reqs[0]
                );
            }
        });
    }

    #[test]
    fn session_header_allowlist_no_values_logged() {
        let (_, log) = capture_logs(async {
            let up = spawn_upstream().await;
            let (routes, creds) = stores_for(
                "127.0.0.1",
                up.port,
                &[ServiceId::Hometown],
                FAR_FUTURE,
                None,
            )
            .await;
            let extra = format!("Cookie: {S_HEADER}\r\nX-Foo: {S_HEADER}\r\nAccept: */*\r\n");
            let d = drive_full(
                &routes,
                &creds,
                &up.cert,
                None,
                "/svc/hometown/v1/x",
                SESSION_TOKEN,
                SESSION_TOKEN,
                &extra,
                b"",
            )
            .await;
            d.result.unwrap();
            let reqs = up.requests.lock().unwrap().clone();
            assert!(!reqs[0].contains(S_HEADER), "{}", reqs[0]);
        });
        // Non-vacuous: the debug line exists and names the dropped headers.
        assert!(log.contains("dropped non-allowlisted"), "{log}");
        assert!(log.contains("Cookie") && log.contains("X-Foo"), "{log}");
        assert_eq!(
            leaked(&log, &LOG_SENTINELS),
            Vec::<&str>::new(),
            "header value leaked into a tracing event:\n{log}"
        );
    }
    #[tokio::test]
    async fn session_route_olive_carries_the_same_session_key() {
        let up = spawn_upstream().await;
        let (routes, creds) = stores_for(
            "127.0.0.1",
            up.port,
            &[ServiceId::Hometown, ServiceId::Olive],
            FAR_FUTURE,
            None,
        )
        .await;
        let d = drive(&routes, &creds, &up.cert, None, "/svc/olive", SESSION_TOKEN).await;
        d.result.unwrap();
        let reqs = up.requests.lock().unwrap().clone();
        assert_eq!(reqs.len(), 1);
        assert!(reqs[0].starts_with("GET / HTTP/1.1"), "{}", reqs[0]);
        assert!(reqs[0].contains(&format!("Bearer {AGENT_KEY}")));
    }

    #[tokio::test]
    async fn session_route_wrong_session_token_is_refused_and_not_forwarded() {
        let up = spawn_upstream().await;
        let (routes, creds) = stores_for(
            "127.0.0.1",
            up.port,
            &[ServiceId::Hometown],
            FAR_FUTURE,
            None,
        )
        .await;
        let d = drive_with(
            &routes,
            &creds,
            &up.cert,
            None,
            "/svc/hometown",
            SESSION_TOKEN,
            "not-the-session-token",
        )
        .await;
        d.result.unwrap();
        assert!(d.response.starts_with("HTTP/1.1 401"), "{}", d.response);
        assert_eq!(up.accepted.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn session_route_unconfigured_service_is_not_found_and_not_forwarded() {
        let up = spawn_upstream().await;
        let (routes, creds) = stores_for(
            "127.0.0.1",
            up.port,
            &[ServiceId::Hometown],
            FAR_FUTURE,
            None,
        )
        .await;
        let d = drive(
            &routes,
            &creds,
            &up.cert,
            None,
            "/svc/gateway/x",
            SESSION_TOKEN,
        )
        .await;
        assert!(d.result.is_err(), "unconfigured service => UnknownService");
        assert_eq!(up.accepted.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn session_route_hostile_paths_do_not_select_a_route() {
        let up = spawn_upstream().await;
        let (routes, creds) = stores_for(
            "127.0.0.1",
            up.port,
            &[ServiceId::Hometown],
            FAR_FUTURE,
            None,
        )
        .await;
        for path in [
            "/svc/hometown%2f../x",
            "/svc/hometown%2F",
            "/svc//hometown",
            "/SVC/hometown",
            "/Svc/hometown/x",
            "/svc/Hometown",
            "/svc/HOMETOWN/x",
            "/svc/hometown%00/x",
            "/svc/hometownx",
            "/svc/",
            "/svc",
            "//svc/hometown",
            "/./svc/hometown",
            "/svc/./hometown",
            "/svc/../svc/hometown",
        ] {
            let d = drive(&routes, &creds, &up.cert, None, path, SESSION_TOKEN).await;
            assert!(
                d.result.is_err() || !d.response.starts_with("HTTP/1.1 200"),
                "{path}: must not be served by the hometown route: {:?}",
                d.response
            );
        }
        assert_eq!(
            up.accepted.load(Ordering::SeqCst),
            0,
            "no hostile spelling may reach the upstream"
        );
        // Control: the exact spelling does reach it.
        let d = drive(
            &routes,
            &creds,
            &up.cert,
            None,
            "/svc/hometown",
            SESSION_TOKEN,
        )
        .await;
        d.result.unwrap();
        assert_eq!(up.accepted.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn session_route_expiry_denies_401_audits_and_never_forwards() {
        let up = spawn_upstream().await;
        let clock = Arc::new(AtomicU64::new(100));
        let (routes, creds) = stores_for(
            "127.0.0.1",
            up.port,
            &[ServiceId::Hometown],
            105,
            Some(Arc::clone(&clock)),
        )
        .await;
        let log = crate::audit::new_audit_log();

        // Active: forwards.
        let d = drive(
            &routes,
            &creds,
            &up.cert,
            Some(&log),
            "/svc/hometown",
            SESSION_TOKEN,
        )
        .await;
        d.result.unwrap();
        assert_eq!(up.accepted.load(Ordering::SeqCst), 1);

        // Deadline passes.
        clock.store(105, Ordering::SeqCst);
        let d = drive(
            &routes,
            &creds,
            &up.cert,
            Some(&log),
            "/svc/hometown",
            SESSION_TOKEN,
        )
        .await;
        d.result.unwrap();
        assert!(d.response.starts_with("HTTP/1.1 401"), "{}", d.response);
        assert!(
            d.response.contains("Content-Length: 0") && d.response.ends_with("\r\n\r\n"),
            "401 must have an empty body: {:?}",
            d.response
        );
        assert_eq!(
            up.accepted.load(Ordering::SeqCst),
            1,
            "an expired key must produce ZERO further upstream requests"
        );
        let events = crate::audit::drain_audit_events(&log);
        assert!(
            events
                .iter()
                .any(|e| e.decision == nono::undo::NetworkAuditDecision::Deny
                    && e.denial_category
                        == Some(
                            nono::undo::NetworkAuditDenialCategory::ManagedCredentialUnavailable
                        )),
            "expiry must be audited: {events:?}"
        );
    }

    /// Why Expired must not be None: a store with NO credential for the
    /// route (what the old `get()` returned for an expired key) forwards
    /// the request without injection - the fail-open this plan closes.
    #[tokio::test]
    async fn session_route_expiry_passthrough_control_would_forward() {
        let up = spawn_upstream().await;
        let (routes, _creds) =
            stores_for("127.0.0.1", up.port, &[ServiceId::Hometown], 1, None).await;
        let no_creds = CredentialStore::empty();
        let log = crate::audit::new_audit_log();
        // No credential configured => validate_proxy_auth path; send the
        // session token as Proxy-Authorization instead.
        let d = drive_no_cred(&routes, &no_creds, &up.cert, &log).await;
        d.result.unwrap();
        assert_eq!(
            up.accepted.load(Ordering::SeqCst),
            1,
            "treating Expired as None would have forwarded"
        );
    }

    async fn drive_no_cred(
        routes: &RouteStore,
        creds: &CredentialStore,
        cert: &rustls::pki_types::CertificateDer<'static>,
        log: &crate::audit::SharedAuditLog,
    ) -> Driven {
        let mut roots = rustls::RootCertStore::empty();
        roots.add(cert.clone()).unwrap();
        let client_cfg = Arc::new(
            rustls::ClientConfig::builder_with_provider(Arc::new(
                rustls::crypto::ring::default_provider(),
            ))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth(),
        );
        let connector = tokio_rustls::TlsConnector::from(Arc::clone(&client_cfg));
        let pool = crate::pool::UpstreamPool::new(Arc::clone(&client_cfg), false);
        let token = Zeroizing::new(SESSION_TOKEN.to_string());
        let filter = crate::filter::ProxyFilter::allow_all();
        let capture = crate::capture::CapturePhantomStore::new();
        let limiter = crate::rate_limit::RouteRateLimiter::default();
        let ctx = crate::reverse::ReverseProxyCtx {
            route_store: routes,
            credential_store: creds,
            session_token: &token,
            filter: &filter,
            tls_connector: &connector,
            default_tls_config: &client_cfg,
            upstream_pool: &pool,
            audit_log: Some(log),
            capture_store: &capture,
            require_auth: false,
            rate_limiter: &limiter,
            bounds: crate::reverse::ReverseBounds::PRODUCTION,
        };
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (c, a) = tokio::join!(TcpStream::connect(addr), listener.accept());
        let mut server_stream = a.unwrap().0;
        let mut client = c.unwrap();
        let result = crate::reverse::handle_reverse_proxy(
            "GET /svc/hometown HTTP/1.1",
            &mut server_stream,
            &crate::http_headers::parse_request_headers(b"Host: 127.0.0.1\r\n\r\n").unwrap(),
            &ctx,
            &[],
        )
        .await;
        drop(server_stream);
        let mut buf = Vec::new();
        let _ = client.read_to_end(&mut buf).await;
        Driven {
            result,
            response: String::from_utf8_lossy(&buf).into_owned(),
        }
    }

    /// D-03: the upstream leg verifies the server's hostname. The upstream's
    /// certificate names only `127.0.0.1`; reaching it as `localhost` must
    /// be refused even though the certificate itself is trusted. The
    /// control proves the same server is reachable when the name matches.
    #[tokio::test]
    async fn session_route_upstream_hostname_mismatch_is_refused() {
        let up = spawn_upstream().await;

        // Control: matching name succeeds.
        let (routes, creds) = stores_for(
            "127.0.0.1",
            up.port,
            &[ServiceId::Hometown],
            FAR_FUTURE,
            None,
        )
        .await;
        let d = drive(
            &routes,
            &creds,
            &up.cert,
            None,
            "/svc/hometown",
            SESSION_TOKEN,
        )
        .await;
        d.result.unwrap();
        assert!(d.response.starts_with("HTTP/1.1 200"), "{}", d.response);
        let before = up.requests.lock().unwrap().len();
        assert_eq!(before, 1);

        // Mismatch: same trusted cert, different hostname.
        let (routes, creds) = stores_for(
            "localhost",
            up.port,
            &[ServiceId::Hometown],
            FAR_FUTURE,
            None,
        )
        .await;
        let d = drive(
            &routes,
            &creds,
            &up.cert,
            None,
            "/svc/hometown",
            SESSION_TOKEN,
        )
        .await;
        assert!(
            d.result.is_err() || !d.response.starts_with("HTTP/1.1 200"),
            "hostname mismatch must not succeed: {:?}",
            d.response
        );
        assert_eq!(
            up.requests.lock().unwrap().len(),
            before,
            "no HTTP request may complete over a hostname-mismatched TLS session"
        );
        // The TCP connection DID reach the upstream (so the refusal is not a
        // connect failure) and the certificate is trusted, so the only thing
        // that can have failed the handshake is hostname verification.
        assert_eq!(
            up.accepted.load(Ordering::SeqCst),
            2,
            "mismatch attempt must reach TLS and be rejected there"
        );
    }

    // ------------------------------------------------------------------
    // Live server: expiry over a real socket
    // ------------------------------------------------------------------

    #[tokio::test]
    async fn session_route_live_server_expired_key_is_401() {
        let handle = start_with_session_routes(
            session_cfg(),
            key(),
            1, // long expired
            &TEST_UNRELATED_DIGEST,
            vec![spec(ServiceId::Hometown, "hometown.example.com")],
        )
        .await
        .unwrap();
        let mut s = TcpStream::connect(("127.0.0.1", handle.port))
            .await
            .unwrap();
        let req = format!(
            "GET /svc/hometown/x HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {}\r\n\r\n",
            *handle.token
        );
        s.write_all(req.as_bytes()).await.unwrap();
        let mut buf = Vec::new();
        s.read_to_end(&mut buf).await.unwrap();
        let resp = String::from_utf8_lossy(&buf);
        assert!(resp.starts_with("HTTP/1.1 401"), "{resp}");
        let events = handle.drain_audit_events();
        assert!(events.iter().any(|e| e.denial_category
            == Some(nono::undo::NetworkAuditDenialCategory::ManagedCredentialUnavailable)));
        handle.shutdown();
    }

    // ------------------------------------------------------------------
    // Task 2: host-only CONNECT / forward refusal
    // ------------------------------------------------------------------

    async fn raw(port: u16, request: &str) -> String {
        let mut s = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        s.write_all(request.as_bytes()).await.unwrap();
        let mut buf = Vec::new();
        let _ =
            tokio::time::timeout(std::time::Duration::from_secs(5), s.read_to_end(&mut buf)).await;
        String::from_utf8_lossy(&buf).into_owned()
    }

    /// Send `request`; report (response, whether the SESSION gate itself
    /// denied it). Asserting on the audit category, not only on 403, is what
    /// makes the tables fail under the old exact `host:port` predicate: an
    /// unresolvable name is otherwise refused by the allowlist anyway.
    async fn gate_verdict(handle: &ProxyHandle, request: &str) -> (String, bool) {
        let _ = handle.drain_audit_events();
        let resp = raw(handle.port, request).await;
        let hit = handle.drain_audit_events().iter().any(|e| {
            e.denial_category
                == Some(nono::undo::NetworkAuditDenialCategory::SessionInjectedHostBypass)
        });
        (resp, hit)
    }

    async fn session_proxy(fqdn: &str) -> ProxyHandle {
        start_with_session_routes(
            session_cfg(),
            key(),
            FAR_FUTURE,
            &TEST_UNRELATED_DIGEST,
            vec![spec(ServiceId::Hometown, fqdn)],
        )
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn session_route_connect_refusal_spelling_table() {
        let handle = session_proxy("hometown.example.com").await;
        let refused = [
            "hometown.example.com:443",
            "hometown.example.com:8443",
            "hometown.example.com:1",
            "hometown.example.com",
            "HOMETOWN.Example.COM:443",
            "hometown.example.com.:443",
            "Hometown.Example.Com.:8443",
            "hometown.example.com?:443",
            "hometown.example.com#:443",
            "hometown.example.com%00:443",
            "evil.example@hometown.example.com:443",
            "hometown.example.com\\:443",
        ];
        for authority in refused {
            let (resp, by_session_gate) = gate_verdict(
                &handle,
                &format!("CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n\r\n"),
            )
            .await;
            assert!(
                resp.starts_with("HTTP/1.1 403") && by_session_gate,
                "CONNECT {authority} must be refused BY THE SESSION GATE, got {resp:?}"
            );
        }
        handle.shutdown();
    }

    #[tokio::test]
    async fn session_route_connect_refusal_idn_spelling() {
        // bücher.example <-> xn--bcher-kva.example
        let handle = session_proxy("xn--bcher-kva.example").await;
        for authority in [
            "xn--bcher-kva.example:443",
            "b\u{fc}cher.example:443",
            "B\u{dc}CHER.example:8443",
        ] {
            let (resp, by_session_gate) = gate_verdict(
                &handle,
                &format!("CONNECT {authority} HTTP/1.1\r\nHost: x\r\n\r\n"),
            )
            .await;
            assert!(
                resp.starts_with("HTTP/1.1 403") && by_session_gate,
                "{authority}: {resp:?}"
            );
        }
        handle.shutdown();
    }

    #[tokio::test]
    async fn session_route_connect_refusal_forward_http_table() {
        let handle = session_proxy("hometown.example.com").await;
        let token = handle.token.to_string();
        let refused = [
            "http://hometown.example.com/x",
            "http://hometown.example.com:80/x",
            "http://hometown.example.com:8080/x",
            "http://Hometown.Example.Com.:8080/x",
            "http://evil.example@hometown.example.com/x",
            "http://hometown%2eexample.com/x",
            "HTTP://HOMETOWN.EXAMPLE.COM/x",
        ];
        for target in refused {
            let (resp, by_session_gate) = gate_verdict(
                &handle,
                &format!(
                    "GET {target} HTTP/1.1\r\nHost: x\r\nProxy-Authorization: Basic {}\r\n\r\n",
                    base64_basic(&token)
                ),
            )
            .await;
            assert!(
                resp.starts_with("HTTP/1.1 403") && by_session_gate,
                "forward {target} must be refused BY THE SESSION GATE, got {resp:?}"
            );
        }
        // Userinfo naming the session host does NOT make evil.invalid one.
        let _ = handle.drain_audit_events();
        let resp = raw(
            handle.port,
            &format!(
                "GET http://hometown.example.com@evil.invalid/x HTTP/1.1\r\nHost: x\r\nProxy-Authorization: Basic {}\r\n\r\n",
                base64_basic(&token)
            ),
        )
        .await;
        let events = handle.drain_audit_events();
        assert!(
            !events.iter().any(|e| e.denial_category
                == Some(nono::undo::NetworkAuditDenialCategory::SessionInjectedHostBypass)),
            "evil.invalid follows normal allowlist rules, not the session refusal: {resp:?} {events:?}"
        );
        // Absolute https forward stays 400 as before.
        let resp = raw(
            handle.port,
            &format!(
                "GET https://hometown.example.com/x HTTP/1.1\r\nHost: x\r\nProxy-Authorization: Basic {}\r\n\r\n",
                base64_basic(&token)
            ),
        )
        .await;
        assert!(resp.starts_with("HTTP/1.1 400"), "{resp:?}");
        handle.shutdown();
    }

    fn base64_basic(token: &str) -> String {
        use base64::Engine;
        base64::engine::general_purpose::STANDARD.encode(format!("nono:{token}"))
    }

    /// Class completeness (REQ-END-14): a host that is NOT an injected
    /// service still tunnels, and IP literals never match a session FQDN.
    #[tokio::test]
    async fn session_route_connect_refusal_non_injected_host_still_tunnels() {
        let echo = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let echo_port = echo.local_addr().unwrap().port();
        tokio::spawn(async move {
            if let Ok((mut s, _)) = echo.accept().await {
                let mut b = [0u8; 16];
                if let Ok(n) = s.read(&mut b).await {
                    let _ = s.write_all(&b[..n]).await;
                }
            }
        });
        let handle = session_proxy("hometown.example.com").await;
        let token = handle.token.to_string();
        let mut s = TcpStream::connect(("127.0.0.1", handle.port))
            .await
            .unwrap();
        s.write_all(
            format!(
                "CONNECT 127.0.0.1:{echo_port} HTTP/1.1\r\nHost: x\r\nProxy-Authorization: Basic {}\r\n\r\n",
                base64_basic(&token)
            )
            .as_bytes(),
        )
        .await
        .unwrap();
        let mut head = [0u8; 12];
        s.read_exact(&mut head).await.unwrap();
        assert!(
            String::from_utf8_lossy(&head).starts_with("HTTP/1.1 200"),
            "non-injected host must tunnel: {:?}",
            String::from_utf8_lossy(&head)
        );
        handle.shutdown();
    }

    #[test]
    fn session_route_connect_refusal_predicate_ip_literals_and_empty_session() {
        let mut store = RouteStore::empty();
        // Empty session: never refuses, whatever the input.
        for h in ["hometown.example.com", "", "[::1]", "a b"] {
            assert!(!store.session_host_match(h).denies());
        }
        let hosts: HashSet<String> = ["hometown.example.com".to_string()].into_iter().collect();
        store
            .merge_session_routes(RouteStore::empty(), hosts)
            .unwrap();
        for ip in ["127.0.0.1", "10.0.0.1", "[::1]", "[2001:db8::1]", "0x7f.1"] {
            assert!(
                !store.session_host_match(ip).denies(),
                "{ip} is an IP literal"
            );
        }
        assert!(store.session_host_match("hometown.example.com").denies());
        assert!(store.session_host_match("HOMETOWN.example.com.").denies());
        assert!(!store.session_host_match("other.example.com").denies());
        assert!(!store
            .session_host_match("hometown.example.com.evil.example")
            .denies());
        assert!(!store.session_host_match("xhometown.example.com").denies());
        // Un-normalisable input cannot be proven safe => refused.
        assert!(store.session_host_match("a b").denies());
    }

    // ------------------------------------------------------------------
    // C4: agent traffic content never reaches tracing output
    // ------------------------------------------------------------------

    const S_PATH: &str = "SENTINEL_PATH_SUFFIX_7f3a";
    const S_QUERY: &str = "SENTINEL_QUERY_7f3a";
    const S_BODY: &str = "SENTINEL_BODY_7f3a";
    const S_HEADER: &str = "SENTINEL_HEADER_7f3a";
    const S_RESP: &str = "SENTINEL_RESP_7f3a";

    /// Every string that must never appear in captured tracing output.
    const LOG_SENTINELS: [&str; 7] = [
        S_PATH,
        S_QUERY,
        S_BODY,
        S_HEADER,
        S_RESP,
        AGENT_KEY,
        SESSION_TOKEN,
    ];

    #[derive(Clone, Default)]
    struct LogCapture(Arc<Mutex<Vec<u8>>>);

    impl std::io::Write for LogCapture {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for LogCapture {
        type Writer = LogCapture;
        fn make_writer(&'a self) -> LogCapture {
            self.clone()
        }
    }

    /// Run `fut` on a current-thread runtime under a scoped TRACE-level
    /// capturing subscriber (no global subscriber is installed, so nothing
    /// leaks into sibling tests). Spawned tasks run on the same thread and
    /// therefore inherit the scoped dispatcher.
    fn capture_logs<F: std::future::Future>(fut: F) -> (F::Output, String) {
        let cap = LogCapture::default();
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .with_ansi(false)
            .with_writer(cap.clone())
            .finish();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let out = tracing::subscriber::with_default(subscriber, || rt.block_on(fut));
        let log = String::from_utf8_lossy(&cap.0.lock().unwrap()).into_owned();
        (out, log)
    }

    fn leaked<'a>(log: &str, sentinels: &[&'a str]) -> Vec<&'a str> {
        sentinels
            .iter()
            .copied()
            .filter(|s| log.contains(s))
            .collect()
    }

    /// Scanner perturbation: the same capture + scan used by the real tests
    /// must report EVERY sentinel class when a leaking call is emitted, so an
    /// all-clear from the real tests cannot be an artifact of a blind scanner
    /// or a dead capture.
    #[test]
    fn session_route_log_sentinel_scanner_detects_every_class() {
        let ((), log) = capture_logs(async {
            tracing::debug!(
                "leak path={} query={} body={} header={} resp={} key={} token={}",
                S_PATH,
                S_QUERY,
                S_BODY,
                S_HEADER,
                S_RESP,
                AGENT_KEY,
                SESSION_TOKEN
            );
        });
        assert_eq!(leaked(&log, &LOG_SENTINELS), LOG_SENTINELS.to_vec());
        // Each class alone is detected too.
        for s in LOG_SENTINELS {
            let ((), one) = capture_logs(async move { tracing::trace!("x {}", s) });
            assert_eq!(leaked(&one, &LOG_SENTINELS), vec![s], "{one}");
        }
    }

    /// Real reverse-route request carrying a sentinel in the path suffix,
    /// query, request body, an extra header and the upstream response body.
    #[test]
    fn session_route_log_sentinel_reverse_route_is_content_free() {
        let (outcome, log) = capture_logs(async {
            let up = spawn_upstream_with_body(S_RESP).await;
            let (routes, creds) = stores_for(
                "127.0.0.1",
                up.port,
                &[ServiceId::Hometown],
                FAR_FUTURE,
                None,
            )
            .await;
            let d = drive_full(
                &routes,
                &creds,
                &up.cert,
                None,
                &format!("/svc/hometown/v1/{S_PATH}?q={S_QUERY}"),
                SESSION_TOKEN,
                SESSION_TOKEN,
                &format!(
                    "X-Request-Id: {S_HEADER}\r\nContent-Length: {}\r\n",
                    S_BODY.len()
                ),
                S_BODY.as_bytes(),
            )
            .await;
            let seen = up.requests.lock().unwrap().clone();
            (d.result.is_ok(), d.response, seen)
        });
        let (ok, response, upstream_saw) = outcome;
        // The request really traversed the proxy and the sentinels really
        // exist on the wire - otherwise "absent from logs" proves nothing.
        assert!(ok, "request must succeed");
        assert!(response.contains(S_RESP), "response body must reach client");
        assert!(
            upstream_saw
                .iter()
                .any(|r| r.contains(S_PATH) && r.contains(S_QUERY) && r.contains(S_HEADER)),
            "sentinels must reach the upstream: {upstream_saw:?}"
        );
        // The capture is live: an empty capture can never pass.
        assert!(
            log.contains("Reverse proxy request"),
            "capture recorded nothing: {log:?}"
        );
        assert_eq!(
            leaked(&log, &LOG_SENTINELS),
            Vec::<&str>::new(),
            "tracing output leaked traffic content:\n{log}"
        );
    }

    /// Structural facts (method, service id, status) are still logged, so
    /// the log fix did not simply silence the reverse path.
    #[test]
    fn session_route_log_sentinel_structural_facts_remain() {
        let (_, log) = capture_logs(async {
            let up = spawn_upstream_with_body(S_RESP).await;
            let (routes, creds) = stores_for(
                "127.0.0.1",
                up.port,
                &[ServiceId::Hometown],
                FAR_FUTURE,
                None,
            )
            .await;
            let d = drive(
                &routes,
                &creds,
                &up.cert,
                None,
                &format!("/svc/hometown/{S_PATH}?q={S_QUERY}"),
                SESSION_TOKEN,
            )
            .await;
            d.result.unwrap();
        });
        assert!(log.contains("GET"), "{log}");
        assert!(log.contains("hometown"), "{log}");
        assert!(leaked(&log, &LOG_SENTINELS).is_empty(), "{log}");
    }

    /// Live server: forward-HTTP and CONNECT refusals of the session host,
    /// plus an expired-key reverse request, all carrying sentinels.
    #[test]
    fn session_route_log_sentinel_live_server_paths_are_content_free() {
        let (token, log) = {
            let token = Arc::new(Mutex::new(String::new()));
            let t2 = Arc::clone(&token);
            let ((), log) = capture_logs(async move {
                let handle = session_proxy("hometown.example.com").await;
                *t2.lock().unwrap() = handle.token.to_string();
                let b = base64_basic(&handle.token);
                let fwd = format!(
                    "GET http://hometown.example.com/{S_PATH}?q={S_QUERY} HTTP/1.1\r\nHost: x\r\nX-Test-Sentinel: {S_HEADER}\r\nProxy-Authorization: Basic {b}\r\n\r\n"
                );
                assert!(raw(handle.port, &fwd).await.starts_with("HTTP/1.1 403"));
                let conn = format!(
                    "CONNECT hometown.example.com:443 HTTP/1.1\r\nHost: x\r\nX-Test-Sentinel: {S_HEADER}\r\nProxy-Authorization: Basic {b}\r\n\r\n"
                );
                assert!(raw(handle.port, &conn).await.starts_with("HTTP/1.1 403"));
                let rev = format!(
                    "GET /svc/hometown/{S_PATH}?q={S_QUERY} HTTP/1.1\r\nHost: 127.0.0.1\r\nX-Test-Sentinel: {S_HEADER}\r\nAuthorization: Bearer {}\r\n\r\n",
                    *handle.token
                );
                let _ = raw(handle.port, &rev).await;
                handle.shutdown();
            });
            let t = token.lock().unwrap().clone();
            (t, log)
        };
        assert!(!token.is_empty());
        assert!(
            log.contains("nono_proxy"),
            "capture recorded nothing: {log:?}"
        );
        let mut sentinels = LOG_SENTINELS.to_vec();
        sentinels.push(token.as_str());
        assert_eq!(
            leaked(&log, &sentinels),
            Vec::<&str>::new(),
            "tracing output leaked traffic content:\n{log}"
        );
    }

    // ------------------------------------------------------------------
    // Plan 16 (A-WR-04): expiry re-check at injection, TTL-capped body read
    // ------------------------------------------------------------------

    struct Streamed {
        response: String,
        elapsed: std::time::Duration,
    }

    /// Drive one POST through `handle_reverse_proxy` whose declared body is
    /// NOT pre-buffered: `client` receives the client's write half and
    /// delivers (or withholds) the body while the handler is reading it.
    async fn drive_streamed<F, Fut>(
        route_store: &RouteStore,
        credential_store: &CredentialStore,
        upstream_cert: &rustls::pki_types::CertificateDer<'static>,
        audit_log: Option<&crate::audit::SharedAuditLog>,
        content_length: usize,
        client: F,
    ) -> Streamed
    where
        F: FnOnce(tokio::net::tcp::OwnedWriteHalf) -> Fut,
        Fut: std::future::Future<Output = ()> + Send + 'static,
    {
        let mut roots = rustls::RootCertStore::empty();
        roots.add(upstream_cert.clone()).unwrap();
        let client_cfg = Arc::new(
            rustls::ClientConfig::builder_with_provider(Arc::new(
                rustls::crypto::ring::default_provider(),
            ))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth(),
        );
        let connector = tokio_rustls::TlsConnector::from(Arc::clone(&client_cfg));
        let pool = crate::pool::UpstreamPool::new(Arc::clone(&client_cfg), false);
        let token = Zeroizing::new(SESSION_TOKEN.to_string());
        let filter = crate::filter::ProxyFilter::allow_all();
        let capture = crate::capture::CapturePhantomStore::new();
        let limiter = crate::rate_limit::RouteRateLimiter::default();
        let ctx = crate::reverse::ReverseProxyCtx {
            route_store,
            credential_store,
            session_token: &token,
            filter: &filter,
            tls_connector: &connector,
            default_tls_config: &client_cfg,
            upstream_pool: &pool,
            audit_log,
            capture_store: &capture,
            require_auth: true,
            rate_limiter: &limiter,
            bounds: crate::reverse::ReverseBounds::PRODUCTION,
        };
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (c, a) = tokio::join!(TcpStream::connect(addr), listener.accept());
        let mut server_stream = a.unwrap().0;
        let (mut client_read, client_write) = c.unwrap().into_split();
        let sender = tokio::spawn(client(client_write));
        let headers = format!(
            "Host: 127.0.0.1\r\nAuthorization: Bearer {SESSION_TOKEN}\r\nContent-Length: {content_length}\r\n\r\n"
        );
        let start = std::time::Instant::now();
        let result = crate::reverse::handle_reverse_proxy(
            "POST /svc/hometown/v1/x HTTP/1.1",
            &mut server_stream,
            &crate::http_headers::parse_request_headers(headers.as_bytes()).unwrap(),
            &ctx,
            b"",
        )
        .await;
        let elapsed = start.elapsed();
        result.unwrap();
        drop(server_stream);
        sender.abort();
        let mut buf = Vec::new();
        let _ = client_read.read_to_end(&mut buf).await;
        Streamed {
            response: String::from_utf8_lossy(&buf).into_owned(),
            elapsed,
        }
    }

    /// A-WR-04: the key is looked up while live (T-1 s), the clock passes
    /// the deadline while the body is still being read, and the
    /// injection-time re-check refuses: 401 + audit, the agent key never
    /// reaches the upstream and no request is written to it.
    #[tokio::test]
    async fn session_route_expiry_recheck_at_injection() {
        let up = spawn_upstream().await;
        let clock = Arc::new(AtomicU64::new(104));
        let (routes, creds) = stores_for(
            "127.0.0.1",
            up.port,
            &[ServiceId::Hometown],
            105,
            Some(Arc::clone(&clock)),
        )
        .await;
        let log = crate::audit::new_audit_log();
        let body = b"{\"q\":1}";
        let advance = Arc::clone(&clock);
        let d = drive_streamed(
            &routes,
            &creds,
            &up.cert,
            Some(&log),
            body.len(),
            move |mut w| async move {
                tokio::time::sleep(std::time::Duration::from_millis(150)).await;
                // The deadline passes between lookup and injection.
                advance.store(106, Ordering::SeqCst);
                let _ = w.write_all(body).await;
                let _ = w.flush().await;
                // Keep the write half open until the handler has answered.
                tokio::time::sleep(std::time::Duration::from_secs(10)).await;
            },
        )
        .await;
        assert!(d.response.starts_with("HTTP/1.1 401"), "{}", d.response);
        // The upstream connection may be opened (the connect precedes the
        // re-check), but no request bytes - and so no key - are written.
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        let reqs = up.requests.lock().unwrap().clone();
        assert!(
            reqs.iter().all(|r| r.is_empty()),
            "no request may reach the upstream after expiry: {reqs:?}"
        );
        assert!(
            !reqs.iter().any(|r| r.contains(AGENT_KEY)),
            "the expired agent key must never be injected"
        );
        let events = crate::audit::drain_audit_events(&log);
        assert!(
            events
                .iter()
                .any(|e| e.decision == nono::undo::NetworkAuditDecision::Deny
                    && e.denial_category
                        == Some(
                            nono::undo::NetworkAuditDenialCategory::ManagedCredentialUnavailable
                        )),
            "the re-check refusal must be audited like the lookup-time one: {events:?}"
        );
    }

    /// Control for the re-check test: the same streamed body delivered while
    /// the key is still live is forwarded with the key injected, so the
    /// harness can observe an injection when one happens.
    #[tokio::test]
    async fn session_route_expiry_recheck_control_live_key_is_injected() {
        let up = spawn_upstream().await;
        let clock = Arc::new(AtomicU64::new(104));
        let (routes, creds) = stores_for(
            "127.0.0.1",
            up.port,
            &[ServiceId::Hometown],
            105,
            Some(Arc::clone(&clock)),
        )
        .await;
        let body = b"{\"q\":1}";
        let d = drive_streamed(
            &routes,
            &creds,
            &up.cert,
            None,
            body.len(),
            move |mut w| async move {
                tokio::time::sleep(std::time::Duration::from_millis(150)).await;
                let _ = w.write_all(body).await;
                let _ = w.flush().await;
                tokio::time::sleep(std::time::Duration::from_secs(10)).await;
            },
        )
        .await;
        assert!(d.response.starts_with("HTTP/1.1 200"), "{}", d.response);
        let reqs = up.requests.lock().unwrap().clone();
        assert!(
            reqs.iter()
                .any(|r| r.contains(&format!("Bearer {AGENT_KEY}"))),
            "{reqs:?}"
        );
    }

    /// A-WR-04: with 1 s of TTL left, a client that declares a 1 MB body and
    /// trickles it is cut off at the TTL (not the 30 s request timeout) with
    /// 408, and nothing reaches the upstream.
    #[tokio::test]
    async fn session_route_expiry_read_deadline_caps_ttl() {
        let up = spawn_upstream().await;
        let clock = Arc::new(AtomicU64::new(104));
        let (routes, creds) = stores_for(
            "127.0.0.1",
            up.port,
            &[ServiceId::Hometown],
            105,
            Some(Arc::clone(&clock)),
        )
        .await;
        let d = drive_streamed(
            &routes,
            &creds,
            &up.cert,
            None,
            1_000_000,
            |mut w| async move {
                for _ in 0..200 {
                    if w.write_all(b"x").await.is_err() {
                        return;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                }
            },
        )
        .await;
        assert!(d.response.starts_with("HTTP/1.1 408"), "{}", d.response);
        assert!(
            d.elapsed <= std::time::Duration::from_secs(3),
            "the body deadline must be capped at the remaining TTL: {:?}",
            d.elapsed
        );
        assert!(
            d.elapsed >= std::time::Duration::from_millis(900),
            "the deadline must be the remaining TTL, not immediate: {:?}",
            d.elapsed
        );
        assert_eq!(up.accepted.load(Ordering::SeqCst), 0);
        assert!(up.requests.lock().unwrap().is_empty());
    }

    // ------------------------------------------------------------------
    // Plan 17 (A-WR-02 / A-WR-01): the injecting route is the only way in
    // ------------------------------------------------------------------

    fn plain_route(prefix: &str, upstream: &str) -> RouteConfig {
        RouteConfig {
            prefix: prefix.to_string(),
            ..session_route_config(ServiceId::Hometown, upstream.to_string())
        }
    }

    async fn install_next_to(existing: &[RouteConfig], fqdn: &str) -> Result<RouteStore> {
        let mut store = RouteStore::load(existing).await?;
        let setup = SessionSetup::from_specs(
            key(),
            FAR_FUTURE,
            &TEST_UNRELATED_DIGEST,
            &[spec(ServiceId::Gateway, fqdn)],
        )?;
        setup.install_routes(&mut store).await?;
        Ok(store)
    }

    /// A-WR-02: a profile route whose upstream is an injected FQDN, in any
    /// spelling (case, trailing dot, explicit port, path, wildcard zone),
    /// makes the session-route install fail closed, naming the route.
    #[tokio::test]
    async fn session_reach_profile_route_to_injected_host_refused() {
        for upstream in [
            "https://GATEWAY.example.com.:8443",
            "https://gateway.example.com",
            "https://Gateway.Example.Com:443/v1",
            "http://gateway.example.com:8080",
            "https://*.example.com",
        ] {
            let r = install_next_to(&[plain_route("gw", upstream)], "gateway.example.com").await;
            match r {
                Err(ProxyError::Config(msg)) => {
                    assert!(
                        msg.contains("'gw'") && msg.contains("session-injected"),
                        "{upstream}: {msg}"
                    );
                }
                other => panic!("{upstream}: expected Config refusal, got {:?}", other.err()),
            }
        }
    }

    /// A-WR-02 fail-closed half: an existing route whose upstream host cannot
    /// be normalised cannot be proven safe, so the install refuses.
    #[tokio::test]
    async fn session_reach_unparseable_route_upstream_refused() {
        for upstream in ["not a url", "https://a..example.com", "mailto:x"] {
            let loaded = crate::route::LoadedRoute {
                upstream: upstream.to_string(),
                upstream_host_port: None,
                endpoint_rules: crate::config::CompiledEndpointRules::compile(&[]).unwrap(),
                endpoint_policy: crate::config::CompiledEndpointPolicy::compile(None, &[]).unwrap(),
                tls_connector: None,
                tls_client_config: None,
                tls_config_key: None,
                managed_auth: None,
                declares_spiffe: false,
                declares_capture: false,
                capture: None,
            };
            let mut store =
                RouteStore::from_loaded_routes([("odd".to_string(), loaded)].into_iter().collect());
            let setup = SessionSetup::from_specs(
                key(),
                FAR_FUTURE,
                &TEST_UNRELATED_DIGEST,
                &[spec(ServiceId::Hometown, "hometown.example.com")],
            )
            .unwrap();
            let r = setup.install_routes(&mut store).await;
            assert!(
                matches!(r, Err(ProxyError::Config(_))),
                "{upstream:?} must refuse: {r:?}"
            );
            assert!(store.get("svc/hometown").is_none(), "{upstream:?}");
        }
    }

    /// Control: unrelated hosts, look-alikes, a wildcard zone that does not
    /// cover the injected host, and IP literals all install fine.
    #[tokio::test]
    async fn session_reach_unrelated_route_kept() {
        let existing = [
            plain_route("other", "https://other.example.com"),
            plain_route("look", "https://gateway.example.com.evil.example"),
            plain_route("pre", "https://xgateway.example.com"),
            plain_route("zone", "https://*.gateway.example.com"),
            plain_route("ip", "https://127.0.0.1:9443"),
            plain_route("ip6", "https://[::1]:9443"),
        ];
        let store = install_next_to(&existing, "gateway.example.com")
            .await
            .unwrap();
        assert!(store.get("other").is_some());
        assert!(store.get("svc/gateway").is_some());
        assert!(store.is_session_route("svc/gateway"));
        assert!(!store.is_session_route("other"));
        assert!(!store.is_session_route("svc/hometown"));
    }

    /// A-WR-01 proxy mirror: an empty allowlist refuses the session start,
    /// and a non-strict config still runs strict (a non-listed host is
    /// denied by the filter, a listed one is not).
    #[tokio::test]
    async fn session_reach_session_proxy_forces_strict() {
        let empty = start_with_session_routes(
            ProxyConfig {
                strict_filter: false,
                ..ProxyConfig::default()
            },
            key(),
            FAR_FUTURE,
            &TEST_UNRELATED_DIGEST,
            vec![spec(ServiceId::Hometown, "hometown.example.com")],
        )
        .await;
        match empty {
            Err(ProxyError::Config(msg)) => assert!(msg.contains("allowlist"), "{msg}"),
            other => panic!("empty allowlist must refuse, got {:?}", other.err()),
        }

        let echo = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let echo_port = echo.local_addr().unwrap().port();
        tokio::spawn(async move {
            if let Ok((mut s, _)) = echo.accept().await {
                let mut b = [0u8; 16];
                if let Ok(n) = s.read(&mut b).await {
                    let _ = s.write_all(&b[..n]).await;
                }
            }
        });
        let handle = start_with_session_routes(
            ProxyConfig {
                strict_filter: false,
                enable_network_audit: true,
                allowed_hosts: vec!["hometown.example.com".to_string(), "127.0.0.1".to_string()],
                ..ProxyConfig::default()
            },
            key(),
            FAR_FUTURE,
            &TEST_UNRELATED_DIGEST,
            vec![spec(ServiceId::Hometown, "hometown.example.com")],
        )
        .await
        .unwrap();
        let b = base64_basic(&handle.token);
        let _ = handle.drain_audit_events();
        let resp = raw(
            handle.port,
            &format!(
                "CONNECT other.example.com:443 HTTP/1.1\r\nHost: x\r\nProxy-Authorization: Basic {b}\r\n\r\n"
            ),
        )
        .await;
        assert!(resp.starts_with("HTTP/1.1 403"), "{resp:?}");
        let events = handle.drain_audit_events();
        assert!(
            events
                .iter()
                .any(|e| e.denial_category
                    == Some(nono::undo::NetworkAuditDenialCategory::HostDenied)),
            "{events:?}"
        );
        // Control: a listed host is not denied by the filter.
        let mut s = TcpStream::connect(("127.0.0.1", handle.port))
            .await
            .unwrap();
        s.write_all(
            format!(
                "CONNECT 127.0.0.1:{echo_port} HTTP/1.1\r\nHost: x\r\nProxy-Authorization: Basic {b}\r\n\r\n"
            )
            .as_bytes(),
        )
        .await
        .unwrap();
        let mut head = [0u8; 12];
        s.read_exact(&mut head).await.unwrap();
        assert!(
            String::from_utf8_lossy(&head).starts_with("HTTP/1.1 200"),
            "{:?}",
            String::from_utf8_lossy(&head)
        );
        handle.shutdown();
    }

    #[test]
    fn session_reach_allow_all_refused() {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<String>>();
        for bad in [
            s(&["*"]),
            s(&["api.example.com", "*"]),
            s(&[]),
            s(&["*evil.com"]),
        ] {
            assert!(
                matches!(validate_session_allowlist(&bad), Err(ProxyError::Config(_))),
                "{bad:?}"
            );
        }
        match validate_session_allowlist(&s(&["api.example.com", "*"])) {
            Err(ProxyError::Config(m)) => assert!(m.contains("allow-all"), "{m}"),
            other => panic!("expected allow-all refusal, got {other:?}"),
        }
        assert!(validate_session_allowlist(&s(&["api.example.com"])).is_ok());
    }

    #[tokio::test]
    async fn session_reach_start_refuses_allow_all_before_binding() {
        let r = start_with_session_routes(
            ProxyConfig {
                allowed_hosts: vec!["*".to_string()],
                ..ProxyConfig::default()
            },
            key(),
            FAR_FUTURE,
            &TEST_UNRELATED_DIGEST,
            vec![spec(ServiceId::Hometown, "hometown.example.com")],
        )
        .await;
        match r {
            Err(ProxyError::Config(m)) => assert!(m.contains("allow-all"), "{m}"),
            other => panic!("allow-all must refuse, got {:?}", other.err()),
        }
    }

    #[tokio::test]
    async fn session_reach_started_proxy_denies_unlisted() {
        let handle = start_with_session_routes(
            ProxyConfig {
                allowed_hosts: vec!["allowed.example".to_string()],
                ..ProxyConfig::default()
            },
            key(),
            FAR_FUTURE,
            &TEST_UNRELATED_DIGEST,
            vec![spec(ServiceId::Hometown, "allowed.example")],
        )
        .await
        .unwrap();
        let b = base64_basic(&handle.token);
        let resp = raw(
            handle.port,
            &format!(
                "CONNECT unlisted.example:443 HTTP/1.1\r\nHost: x\r\nProxy-Authorization: Basic {b}\r\n\r\n"
            ),
        )
        .await;
        assert!(resp.starts_with("HTTP/1.1 403"), "{resp:?}");
        handle.shutdown();
    }

    // ------------------------------------------------------------------
    // Plan 17 (A-IN-03): three-state session-host predicate
    // ------------------------------------------------------------------

    #[test]
    fn session_reach_three_state_predicate() {
        use crate::route::SessionHostMatch::{Injected, NotInjected, Unparseable};
        let mut store = RouteStore::empty();
        for h in ["hometown.example.com", "a b", "", "a%00b", "[::1]"] {
            assert_eq!(store.session_host_match(h), NotInjected, "{h:?}");
        }
        let hosts: HashSet<String> = ["hometown.example.com".to_string()].into_iter().collect();
        store
            .merge_session_routes(RouteStore::empty(), hosts)
            .unwrap();
        for h in [
            "hometown.example.com",
            "HOMETOWN.Example.com.",
            "hometown.example.com%00",
            "evil.example@hometown.example.com",
            "hometown.example.com\\",
        ] {
            assert_eq!(store.session_host_match(h), Injected, "{h:?}");
        }
        for h in ["a b", "a%00b", "bad..host", "", "x\u{1}y"] {
            assert_eq!(store.session_host_match(h), Unparseable, "{h:?}");
        }
        for h in [
            "other.example.com",
            "127.0.0.1",
            "[::1]",
            "[2001:db8::1]",
            "xhometown.example.com",
        ] {
            assert_eq!(store.session_host_match(h), NotInjected, "{h:?}");
        }
    }

    /// Send `request` and return the response plus the drained audit events.
    async fn verdict_events(
        handle: &ProxyHandle,
        request: &str,
    ) -> (String, Vec<nono::undo::NetworkAuditEvent>) {
        let _ = handle.drain_audit_events();
        let resp = raw(handle.port, request).await;
        (resp, handle.drain_audit_events())
    }

    /// A-IN-03: a malformed CONNECT authority that names no injected service
    /// is still refused by the session gate, but audited as HostDenied; an
    /// injected host keeps the SessionInjectedHostBypass category.
    #[tokio::test]
    async fn session_reach_unparseable_audited_as_host_denied() {
        let handle = session_proxy("hometown.example.com").await;
        let b = base64_basic(&handle.token);
        for authority in ["a%00b:443", "bad..host:443"] {
            let (resp, events) = verdict_events(
                &handle,
                &format!(
                    "CONNECT {authority} HTTP/1.1\r\nHost: x\r\nProxy-Authorization: Basic {b}\r\n\r\n"
                ),
            )
            .await;
            assert!(resp.starts_with("HTTP/1.1 403"), "{authority}: {resp:?}");
            assert!(
                events.iter().any(|e| e.denial_category
                    == Some(nono::undo::NetworkAuditDenialCategory::HostDenied)
                    && e.reason
                        .as_deref()
                        .is_some_and(|r| r.contains("agent session"))),
                "{authority}: denied by the session gate as HostDenied: {events:?}"
            );
            assert!(
                !events.iter().any(|e| e.denial_category
                    == Some(nono::undo::NetworkAuditDenialCategory::SessionInjectedHostBypass)),
                "{authority}: must not be audited as a session bypass: {events:?}"
            );
        }
        let (resp, events) = verdict_events(
            &handle,
            &format!(
                "CONNECT hometown.example.com:8443 HTTP/1.1\r\nHost: x\r\nProxy-Authorization: Basic {b}\r\n\r\n"
            ),
        )
        .await;
        assert!(resp.starts_with("HTTP/1.1 403"), "{resp:?}");
        assert!(
            events.iter().any(|e| e.denial_category
                == Some(nono::undo::NetworkAuditDenialCategory::SessionInjectedHostBypass)),
            "{events:?}"
        );
        handle.shutdown();
    }

    // ------------------------------------------------------------------
    // Plan 17 (A-WR-07): C4 extended to the structured audit events
    // ------------------------------------------------------------------

    fn audit_leaks(events: &[nono::undo::NetworkAuditEvent]) -> Vec<String> {
        let mut out = Vec::new();
        for e in events {
            for field in [
                e.path.as_deref(),
                e.reason.as_deref(),
                Some(e.target.as_str()),
            ]
            .into_iter()
            .flatten()
            {
                for s in [S_PATH, S_QUERY] {
                    if field.contains(s) {
                        out.push(format!("{s} in {field:?}"));
                    }
                }
            }
        }
        out
    }

    #[tokio::test]
    async fn session_route_c4_audit_events_path_free() {
        // Session route: a forwarded request whose path and query carry
        // sentinels pushes a response event with path == None.
        let up = spawn_upstream_with_body("ok").await;
        let (routes, creds) = stores_for(
            "127.0.0.1",
            up.port,
            &[ServiceId::Hometown],
            FAR_FUTURE,
            None,
        )
        .await;
        let log = crate::audit::new_audit_log();
        let d = drive(
            &routes,
            &creds,
            &up.cert,
            Some(&log),
            &format!("/svc/hometown/v1/{S_PATH}?q={S_QUERY}"),
            SESSION_TOKEN,
        )
        .await;
        assert!(d.result.is_ok(), "{}", d.response);
        assert!(
            up.requests
                .lock()
                .unwrap()
                .iter()
                .any(|r| r.contains(S_PATH) && r.contains(S_QUERY)),
            "sentinels must reach the upstream"
        );
        let events = crate::audit::drain_audit_events(&log);
        let session_events: Vec<_> = events
            .iter()
            .filter(|e| e.route_id.as_deref() == Some("svc/hometown"))
            .collect();
        assert!(
            session_events.iter().any(|e| e.status == Some(200)),
            "the session-route response event must exist: {events:?}"
        );
        assert!(
            session_events.iter().all(|e| e.path.is_none()),
            "session-route events must carry no path: {events:?}"
        );
        assert_eq!(audit_leaks(&events), Vec::<String>::new(), "{events:?}");

        // Live server: forward / CONNECT refusals and an expired-free reverse
        // request carrying sentinels; every drained event is clean.
        let handle = session_proxy("hometown.example.com").await;
        let b = base64_basic(&handle.token);
        let _ = handle.drain_audit_events();
        let _ = raw(
            handle.port,
            &format!(
                "GET http://hometown.example.com/{S_PATH}?q={S_QUERY} HTTP/1.1\r\nHost: x\r\nProxy-Authorization: Basic {b}\r\n\r\n"
            ),
        )
        .await;
        let _ = raw(
            handle.port,
            &format!(
                "GET /svc/hometown/{S_PATH}?q={S_QUERY} HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {}\r\n\r\n",
                *handle.token
            ),
        )
        .await;
        let live = handle.drain_audit_events();
        assert!(!live.is_empty(), "the live run audited nothing");
        assert_eq!(audit_leaks(&live), Vec::<String>::new(), "{live:?}");
        handle.shutdown();

        // Scanner non-vacuity: a NON-session route still records its
        // redacted path, and the same scan reports the sentinels in it.
        let plain_up = spawn_upstream_with_body("ok").await;
        let plain_routes = RouteStore::load(&[plain_route(
            "plain",
            &format!("https://127.0.0.1:{}", plain_up.port),
        )])
        .await
        .unwrap();
        let plain_log = crate::audit::new_audit_log();
        let d = drive_full(
            &plain_routes,
            &CredentialStore::empty(),
            &plain_up.cert,
            Some(&plain_log),
            &format!("/plain/v1/{S_PATH}?q={S_QUERY}"),
            SESSION_TOKEN,
            SESSION_TOKEN,
            &format!("Proxy-Authorization: Bearer {SESSION_TOKEN}\r\n"),
            b"",
        )
        .await;
        assert!(d.result.is_ok(), "{}", d.response);
        let plain_events = crate::audit::drain_audit_events(&plain_log);
        assert!(
            plain_events
                .iter()
                .any(|e| e.path.as_deref().is_some_and(|p| p.contains(S_PATH))),
            "non-session routes keep today's path field: {plain_events:?}"
        );
        assert!(!audit_leaks(&plain_events).is_empty());
    }

    // ------------------------------------------------------------------
    // R2-B-CR-03 (value half): a route credential equal to the user key
    // ------------------------------------------------------------------

    fn digest_of(v: &str) -> [u8; 32] {
        use sha2::{Digest, Sha256};
        <[u8; 32]>::from(Sha256::digest(v.as_bytes()))
    }

    /// A profile route whose credential is read from `env://<var>`.
    fn cred_route(var: &str) -> RouteConfig {
        RouteConfig {
            prefix: "cred".to_string(),
            credential_key: Some(format!("env://{var}")),
            ..session_route_config(ServiceId::Hometown, "https://cred.example.com".to_string())
        }
    }

    /// Env-var save/restore guard (CLAUDE.md pattern; nono-proxy cannot use
    /// nono-cli's `EnvVarGuard`). The variable names are unique to this
    /// module's tests, so parallel tests never read them.
    struct UkEnvGuard {
        key: &'static str,
        prior: Option<std::ffi::OsString>,
    }

    #[allow(clippy::disallowed_methods, unsafe_code)]
    impl UkEnvGuard {
        fn set(key: &'static str, value: &str) -> Self {
            let prior = std::env::var_os(key);
            // SAFETY: test-only; the name is unique to these tests and the
            // value is restored in Drop.
            unsafe { std::env::set_var(key, value) };
            Self { key, prior }
        }
    }

    #[allow(clippy::disallowed_methods, unsafe_code)]
    impl Drop for UkEnvGuard {
        fn drop(&mut self) {
            // SAFETY: symmetric restore of the set above.
            unsafe {
                match &self.prior {
                    Some(v) => std::env::set_var(self.key, v),
                    None => std::env::remove_var(self.key),
                }
            }
        }
    }

    const UK_VALUE: &str = "user-key-throwaway-0001";

    async fn start_with_cred_route(var: &str, digest: &[u8; 32]) -> Result<ProxyHandle> {
        let mut cfg = session_cfg();
        cfg.routes = vec![cred_route(var)];
        start_with_session_routes(
            cfg,
            key(),
            FAR_FUTURE,
            digest,
            vec![spec(ServiceId::Hometown, "hometown.example.com")],
        )
        .await
    }

    #[tokio::test]
    async fn session_user_key_value_route_credential_refused() {
        let var = "NONO_PROXY_TEST_UK_REFUSED";
        let _g = UkEnvGuard::set(var, UK_VALUE);
        let r = start_with_cred_route(var, &digest_of(UK_VALUE)).await;
        match r {
            Err(ProxyError::Config(m)) => {
                assert!(m.contains("user key"), "{m}");
                assert!(!m.contains(UK_VALUE), "value must not be shown: {m}");
                assert!(!m.contains(var), "variable name must not be shown: {m}");
            }
            other => panic!("expected refusal, got {:?}", other.err()),
        }
    }

    #[tokio::test]
    async fn session_user_key_value_unrelated_credential_ok() {
        let var = "NONO_PROXY_TEST_UK_UNRELATED";
        let _g = UkEnvGuard::set(var, "some-other-secret-0002");
        let r = start_with_cred_route(var, &digest_of(UK_VALUE)).await;
        let handle = r.expect("an unrelated credential must not refuse");
        assert_eq!(handle.session_route_count(), 1);
        handle.shutdown();
    }

    #[tokio::test]
    async fn session_user_key_value_no_routes_ok() {
        let handle = start_with_session_routes(
            session_cfg(),
            key(),
            FAR_FUTURE,
            &digest_of(UK_VALUE),
            vec![spec(ServiceId::Hometown, "hometown.example.com")],
        )
        .await
        .expect("no profile routes must not refuse");
        assert_eq!(handle.session_route_count(), 1);
        handle.shutdown();
    }
}
