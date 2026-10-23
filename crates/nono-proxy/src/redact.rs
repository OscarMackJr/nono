//! Log/error redaction helpers shared across the proxy.

/// Strip URL userinfo and any query or fragment from a configured URL so the
/// result is safe to log.
///
/// The authority ends at the first `/`, `?`, `#` or `\` (the URL standard's
/// rule), so `https://user:pw@host/x?k=v` becomes `https://host/x?[redacted]`.
pub(crate) fn strip_userinfo(url: &str) -> String {
    if url.is_empty() {
        return String::new();
    }
    // Fail closed: only a well-formed `scheme://` prefix gives a trustworthy
    // authority. Anything else (scheme-less, malformed scheme, empty
    // authority) prints nothing from the input.
    let Some((scheme, rest)) = url.split_once("://") else {
        return INVALID_UPSTREAM.to_string();
    };
    if !is_valid_scheme(scheme) {
        return INVALID_UPSTREAM.to_string();
    }
    let authority_end = rest.find(['/', '?', '#', '\\']).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(authority_end);
    if authority.is_empty() {
        return INVALID_UPSTREAM.to_string();
    }
    let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let (path_part, marker) = split_query(tail);
    format!("{scheme}://{host}{path_part}{marker}")
}

/// Placeholder printed instead of an upstream that cannot be safely redacted.
const INVALID_UPSTREAM: &str = "[invalid upstream]";

/// `^[A-Za-z][A-Za-z0-9+.-]*$`
fn is_valid_scheme(s: &str) -> bool {
    let mut chars = s.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'))
}

/// Split `target` at the first `?` or `#`. The second element is the redaction
/// marker to print in place of the query or fragment (empty when absent).
pub(crate) fn split_query(target: &str) -> (&str, &'static str) {
    match target.find(['?', '#']) {
        Some(i) if target[i..].starts_with('?') => (&target[..i], "?[redacted]"),
        Some(i) => (&target[..i], "#[redacted]"),
        None => (target, ""),
    }
}

/// Display adapter that renders a request target without secret material.
///
/// Rule: the (optional) `upstream` is shown with userinfo, query and fragment
/// removed; in `path`, any segment whose raw or percent-decoded form contains
/// the session token (`phantom`, case-insensitive) becomes `[phantom]`, and any
/// query becomes `?[redacted]`. An empty `phantom` disables phantom matching
/// only. Percent-decoding is lossy and never fails.
///
/// Transformed paths and final upstream URLs (which carry the real credential)
/// must never be passed here or to any other log or error sink.
pub(crate) struct RedactedTarget<'a> {
    pub(crate) upstream: &'a str,
    pub(crate) path: &'a str,
    pub(crate) phantom: &'a str,
}

/// Path-only [`RedactedTarget`] (no upstream).
pub(crate) fn path_target<'a>(path: &'a str, phantom: &'a str) -> RedactedTarget<'a> {
    RedactedTarget {
        upstream: "",
        path,
        phantom,
    }
}

impl RedactedTarget<'_> {
    fn segment_has_phantom(&self, segment: &str) -> bool {
        if self.phantom.is_empty() {
            return false;
        }
        let needle = self.phantom.to_lowercase();
        if segment.to_lowercase().contains(&needle) {
            return true;
        }
        let decoded = urlencoding::decode_binary(segment.as_bytes());
        String::from_utf8_lossy(&decoded)
            .to_lowercase()
            .contains(&needle)
    }
}

impl std::fmt::Display for RedactedTarget<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&strip_userinfo(self.upstream))?;
        let (path_part, marker) = split_query(self.path);
        for (i, segment) in path_part.split('/').enumerate() {
            if i > 0 {
                f.write_str("/")?;
            }
            if self.segment_has_phantom(segment) {
                f.write_str("[phantom]")?;
            } else {
                f.write_str(segment)?;
            }
        }
        f.write_str(marker)
    }
}

/// Display/Debug adapter that renders a configured URL via [`strip_userinfo`]
/// (unquoted), so URL fields never leak userinfo, query or fragment.
pub(crate) struct RedactedUrl<'a>(pub &'a str);

impl std::fmt::Debug for RedactedUrl<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&strip_userinfo(self.0))
    }
}

impl std::fmt::Display for RedactedUrl<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&strip_userinfo(self.0))
    }
}

/// Redact a proxy `host:port` address (scheme optional).
///
/// Output is an optional well-formed `scheme://` plus the `host[:port]` after
/// the LAST `@`, cut at the first `/ ? # \`. Nothing after host:port is ever
/// printed. An empty host yields `[invalid upstream]`; empty input stays empty.
pub(crate) fn redact_proxy_address(addr: &str) -> String {
    if addr.is_empty() {
        return String::new();
    }
    let (scheme, rest) = match addr.split_once("://") {
        Some((s, r)) if is_valid_scheme(s) => (format!("{s}://"), r),
        _ => (String::new(), addr),
    };
    // A proxy address is `[userinfo@]host[:port]`. Userinfo can only precede
    // the first `/`, `?`, `#` or `\`. An `@` after that delimiter is either a
    // password containing the delimiter or a path/query containing `@`; the
    // two cannot be told apart, so refuse rather than print either side.
    let (authority, tail) = match rest.find(['/', '?', '#', '\\']) {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    if tail.contains('@') {
        return INVALID_UPSTREAM.to_string();
    }
    let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    if host.is_empty() {
        return INVALID_UPSTREAM.to_string();
    }
    format!("{scheme}{host}")
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod wr0ab_tests {
    use super::*;
    use std::fmt::Debug;

    const URL: &str = "https://u:SECRET@host.example/p?k=SECRET";

    /// Debug adapter around a formatting closure (for free fmt fns).
    struct Adapter<F: Fn(&mut std::fmt::Formatter<'_>) -> std::fmt::Result>(F);
    impl<F: Fn(&mut std::fmt::Formatter<'_>) -> std::fmt::Result> Debug for Adapter<F> {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            (self.0)(f)
        }
    }

    fn assert_safe(out: &str, host: &str) {
        assert!(!out.contains("SECRET"), "leaked: {out}");
        assert!(out.contains(host), "host missing: {out}");
    }

    fn route(upstream: &str) -> crate::config::RouteConfig {
        crate::config::RouteConfig {
            spiffe: None,
            prefix: "svc".to_string(),
            upstream: upstream.to_string(),
            credential_key: None,
            inject_mode: Default::default(),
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

    #[test]
    fn wr0ab_strip_userinfo_table() {
        let rows: &[(&str, &str)] = &[
            (
                "https://u:p@host/base?k=SECRET#f",
                "https://host/base?[redacted]",
            ),
            (
                "api.example.com/x?next=https://u:SECRET@h",
                "[invalid upstream]",
            ),
            (
                "api.example.com/x?token=SECRET&next=https://h",
                "[invalid upstream]",
            ),
            (
                "u:SECRET@api.example.com/x?next=https://h",
                "[invalid upstream]",
            ),
            ("1http://u:SECRET@h", "[invalid upstream]"),
            ("://u:SECRET@h", "[invalid upstream]"),
            ("https:///u:SECRET@h", "[invalid upstream]"),
            ("https:////u:SECRET@h", "[invalid upstream]"),
            ("HTTPS://u:S@h/p", "HTTPS://h/p"),
            ("custom+scheme://u:S@h", "custom+scheme://h"),
            ("", ""),
            ("https://[::1]:8080/p", "https://[::1]:8080/p"),
            ("https://h/a@b", "https://h/a@b"),
            ("https://h/p?", "https://h/p?[redacted]"),
            ("https://h/p#", "https://h/p#[redacted]"),
        ];
        for (input, want) in rows {
            let got = strip_userinfo(input);
            assert_eq!(&got, want, "input: {input}");
            assert!(!got.contains("SECRET"), "leaked for {input}: {got}");
        }
    }

    #[test]
    fn wr0ab_proxy_address_table() {
        let rows: &[(&str, &str)] = &[
            ("squid.corp:3128", "squid.corp:3128"),
            ("user:SECRET@corp:3128", "corp:3128"),
            ("http://u:SECRET@corp:3128", "http://corp:3128"),
            ("socks5h://u:SECRET@p:1080", "socks5h://p:1080"),
            ("u:p@SECRET@corp:3128", "corp:3128"),
            ("u:pa/SECRET@corp:3128", "[invalid upstream]"),
            ("[::1]:3128", "[::1]:3128"),
            ("u:SECRET@[::1]:3128", "[::1]:3128"),
            ("corp:3128/path?x=SECRET", "corp:3128"),
            ("@corp:3128", "corp:3128"),
            ("http:///u:SECRET@h", "[invalid upstream]"),
            ("///u:SECRET@h", "[invalid upstream]"),
            ("@", "[invalid upstream]"),
            ("", ""),
            // `@` after the first `/` or in the query is not userinfo.
            ("corp:3128/p?x=a@SECRET", "[invalid upstream]"),
            ("corp:3128/p#a@SECRET", "[invalid upstream]"),
            ("u:pa?SECRET@corp:3128", "[invalid upstream]"),
            ("u:pa#SECRET@corp:3128", "[invalid upstream]"),
            ("u:SECRET@corp:3128?x=1", "corp:3128"),
            ("corp:3128/a@SECRET", "[invalid upstream]"),
            ("http://u:SECRET@corp:3128/", "http://corp:3128"),
        ];
        for (input, want) in rows {
            let got = redact_proxy_address(input);
            assert_eq!(&got, want, "input: {input}");
            assert!(!got.contains("SECRET"), "leaked for {input}: {got}");
        }
    }

    #[test]
    fn wr0ab_debug_route_config() {
        assert_safe(&format!("{:?}", route(URL)), "host.example");
        let pretty = format!("{:#?}", route(URL));
        assert_safe(&pretty, "host.example");
    }

    #[test]
    fn wr0ab_debug_route_config_malformed_upstream() {
        let bad = format!("{:?}", route("host.example/p?next=https://u:SECRET@h"));
        assert!(!bad.contains("SECRET"), "leaked: {bad}");
    }

    #[tokio::test]
    async fn wr0ab_debug_loaded_route() {
        let store = crate::route::RouteStore::load(&[route(URL)]).await.unwrap();
        let loaded = store.get("svc").unwrap();
        assert_safe(&format!("{loaded:?}"), "host.example");
    }

    #[test]
    fn wr0ab_debug_oauth2_config() {
        let cfg = crate::config::OAuth2Config {
            token_url: URL.to_string(),
            client_id: "id".to_string(),
            client_secret: "s".to_string(),
            scope: String::new(),
            client_assertion: None,
            extra_params: Default::default(),
        };
        assert_safe(&format!("{cfg:?}"), "host.example");
    }

    #[test]
    fn wr0ab_debug_oauth2_exchange_config() {
        let cfg = crate::oauth2::OAuth2ExchangeConfig {
            token_url: URL.to_string(),
            client_id: zeroize::Zeroizing::new("id".to_string()),
            client_secret: zeroize::Zeroizing::new("s".to_string()),
            scope: String::new(),
        };
        assert_safe(&format!("{cfg:?}"), "host.example");
    }

    #[test]
    fn wr0ab_debug_external_proxy_config() {
        let cfg = crate::config::ExternalProxyConfig {
            address: "user:SECRET@squid.corp:3128".to_string(),
            auth: None,
            bypass_hosts: vec!["*.internal".to_string()],
        };
        let out = format!("{cfg:?}");
        assert_safe(&out, "squid.corp:3128");
        assert!(out.contains("*.internal"), "{out}");
        let proxy = crate::config::ProxyConfig {
            external_proxy: Some(cfg),
            ..Default::default()
        };
        assert_safe(&format!("{proxy:?}"), "squid.corp:3128");
    }

    #[test]
    fn wr0ab_debug_spiffe_route_and_cache() {
        let cache = Adapter(|f| crate::oauth2::fmt_spiffe_cache_debug(f, URL));
        assert_safe(&format!("{cache:?}"), "host.example");
        let route =
            Adapter(|f| crate::credential::fmt_spiffe_route_debug(f, &cache, URL, "Authorization"));
        assert_safe(&format!("{route:?}"), "host.example");
    }

    #[tokio::test]
    async fn wr0ab_external_connect_error() {
        use tokio::io::AsyncWriteExt;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (c, s) = tokio::join!(tokio::net::TcpStream::connect(addr), listener.accept());
        let mut server_stream = s.unwrap().0;
        let mut client = c.unwrap();
        let _ = client.flush().await;
        let token = zeroize::Zeroizing::new("tok".to_string());
        let filter = crate::filter::ProxyFilter::allow_all();
        let ctx = crate::external::ExternalProxyCtx {
            filter: &filter,
            session_token: &token,
            audit_log: None,
            require_auth: false,
        };
        let cfg = crate::config::ExternalProxyConfig {
            address: "user:SECRET@127.0.0.1:1".to_string(),
            auth: None,
            bypass_hosts: vec![],
        };
        let err = crate::external::handle_external_proxy(
            "CONNECT 8.8.8.8:443 HTTP/1.1",
            &mut server_stream,
            &crate::http_headers::parse_request_headers(b"\r\n").unwrap(),
            &ctx,
            &cfg,
        )
        .await
        .unwrap_err();
        let msg = err.to_string();
        assert!(!msg.contains("SECRET"), "leaked: {msg}");
        assert!(msg.contains("127.0.0.1:1"), "host missing: {msg}");
    }
}
