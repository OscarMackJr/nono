//! Strict request-header parsing for every client request the proxy handles.
//!
//! Why strict (A-CR-01, 126.1-REVIEW-part-A.md): the proxy used to read
//! client headers by raw-line prefix (a lowercased line tested for an
//! `authorization:` prefix)
//! in several independent places. A line the prefix test did not recognise
//! (a leading space or tab, a space before the colon) was ignored by the
//! authentication check, survived the strip, and was then re-emitted upstream
//! with its name trimmed, next to the credential the proxy injected. The same
//! trick produced duplicate `Host` / `Content-Length` headers and let
//! `Transfer-Encoding` through, which are request-smuggling shapes.
//!
//! The fix is one parser that refuses every ambiguous shape instead of
//! normalising it. `server::handle_connection` runs it once, before method
//! dispatch, so CONNECT, reverse, forward-HTTP and external-proxy requests
//! all go through it, and every consumer reads the parsed fields by exact
//! lowercase name.
//!
//! Rules (RFC 9112 section 5.1-5.2 field syntax, section 6.1-6.3 message
//! framing; RFC 9110 section 5.6.2 token characters):
//! - the block must be UTF-8 and contain no NUL byte;
//! - a line starting with SP or HTAB (obs-fold, RFC 9112 5.2) is refused;
//! - every line needs a colon; the name must be non-empty, all `tchar`, and
//!   must not end in whitespace (no whitespace between name and colon,
//!   RFC 9112 5.1);
//! - a bare CR or any other control byte except HTAB inside a line is
//!   refused;
//! - `host`, `content-length`, `authorization` and `proxy-authorization` may
//!   appear at most once (names compared case-insensitively), even when the
//!   copies carry identical values;
//! - `content-length` must be plain ASCII digits that fit in `usize`;
//! - any `transfer-encoding` is refused. No request path in this proxy
//!   implements chunked request bodies (every body read is Content-Length
//!   driven), so a request with TE would always be mis-framed.
//!
//! The response side (`reverse::filter_response_headers`) parses UPSTREAM
//! responses with its own lenient function on purpose; never weaken this
//! parser to serve it.

use std::fmt;
use zeroize::Zeroizing;

/// Header names the parser guarantees appear at most once.
const UNIQUE_NAMES: &[&str] = &[
    "host",
    "content-length",
    "authorization",
    "proxy-authorization",
];

/// One parsed request header field.
pub(crate) struct HeaderField {
    /// Field name with its original casing.
    name: String,
    /// ASCII-lowercased field name, used for every lookup.
    name_lower: String,
    /// Field value with leading and trailing OWS (SP / HTAB) removed. Held
    /// in `Zeroizing` because Authorization / Proxy-Authorization values
    /// carry the session token.
    value: Zeroizing<String>,
}

impl HeaderField {
    /// Field name with its original casing.
    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    /// ASCII-lowercased field name.
    pub(crate) fn name_lower(&self) -> &str {
        &self.name_lower
    }

    /// Field value, OWS-trimmed.
    pub(crate) fn value(&self) -> &str {
        &self.value
    }
}

/// A request header block that passed [`parse_request_headers`].
pub(crate) struct RequestHeaders {
    fields: Vec<HeaderField>,
    content_length: Option<usize>,
}

impl RequestHeaders {
    /// Value of the first field named `lower_name` (which must already be
    /// lowercase).
    ///
    /// Only unambiguous for names the parser keeps unique: `host`,
    /// `content-length`, `authorization` and `proxy-authorization` were
    /// rejected at parse time if duplicated. For any other name, check
    /// [`RequestHeaders::count`] first when uniqueness matters.
    pub(crate) fn get(&self, lower_name: &str) -> Option<&str> {
        self.fields
            .iter()
            .find(|f| f.name_lower == lower_name)
            .map(HeaderField::value)
    }

    /// Number of fields named `lower_name` (which must already be lowercase).
    pub(crate) fn count(&self, lower_name: &str) -> usize {
        self.fields
            .iter()
            .filter(|f| f.name_lower == lower_name)
            .count()
    }

    /// The validated `Content-Length`, if the request carried one.
    pub(crate) fn content_length(&self) -> Option<usize> {
        self.content_length
    }

    /// Every field, in the order the client sent them.
    pub(crate) fn iter(&self) -> impl Iterator<Item = &HeaderField> {
        self.fields.iter()
    }
}

/// The lowercase header names the client's `Connection` header(s) nominate
/// (RFC 9110 7.6.1): comma lists, optional whitespace, any case, empty items
/// ignored, every `Connection` line contributing.
///
/// This is the ONE shared nomination filter for the forward and reverse
/// paths (R3-A-IN-03). Callers only ever use it to DROP names from the
/// client's forwarded set. Headers the proxy writes itself (`Host`,
/// `Content-Length`, the injected credential header, `Connection`) are added
/// after that filtering, so a nomination can never remove them (R3-A-WR-01).
pub(crate) fn connection_nominated_names(headers: &RequestHeaders) -> Vec<String> {
    headers
        .iter()
        .filter(|f| f.name_lower() == "connection")
        .flat_map(|f| f.value().split(','))
        .map(|t| t.trim().to_ascii_lowercase())
        .filter(|t| !t.is_empty())
        .collect()
}

/// Why a request header block was refused. `Display` carries the reason and
/// at most a lowercased header NAME the parser itself recognised, never a
/// header value (values carry credentials).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum HeaderParseError {
    /// The block is not valid UTF-8.
    NonUtf8,
    /// A NUL byte appears in the block.
    NulByte,
    /// A line starts with SP or HTAB (obs-fold).
    ObsFold,
    /// A line has no colon.
    MissingColon,
    /// A line has an empty field name.
    EmptyName,
    /// Whitespace between the field name and the colon.
    WhitespaceBeforeColon,
    /// The field name contains a byte that is not a `tchar`.
    InvalidNameByte,
    /// A bare CR or another control byte inside a line.
    ControlByte,
    /// A field that must be unique appears more than once.
    Duplicate(&'static str),
    /// A `Transfer-Encoding` field is present.
    TransferEncoding,
    /// `Content-Length` is not plain ASCII digits that fit in `usize`.
    InvalidContentLength,
    /// Non-empty content follows the empty line that ends the block.
    DataAfterTerminator,
    /// The request line is not valid UTF-8.
    RequestLineNonUtf8,
    /// The request line has no line terminator (truncated).
    RequestLineUnterminated,
    /// The request line is not exactly three single-SP separated tokens.
    RequestLineShape,
    /// The method is empty or contains a byte that is not a `tchar`.
    RequestLineMethod,
    /// The request target is empty or contains a control byte, SP or DEL.
    RequestLineTarget,
    /// The version is not exactly `HTTP/1.0` or `HTTP/1.1`.
    RequestLineVersion,
}

impl fmt::Display for HeaderParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NonUtf8 => write!(f, "request headers are not valid UTF-8"),
            Self::NulByte => write!(f, "NUL byte in request headers"),
            Self::ObsFold => write!(f, "obs-fold (line starting with whitespace) rejected"),
            Self::MissingColon => write!(f, "request header line without a colon"),
            Self::EmptyName => write!(f, "empty request header name"),
            Self::WhitespaceBeforeColon => {
                write!(f, "whitespace between header name and colon rejected")
            }
            Self::InvalidNameByte => write!(f, "invalid byte in request header name"),
            Self::ControlByte => write!(f, "control byte in request header line"),
            Self::Duplicate(name) => write!(f, "duplicate {name} header rejected"),
            Self::TransferEncoding => {
                write!(f, "transfer-encoding on a request is not supported")
            }
            Self::InvalidContentLength => write!(f, "invalid content-length value"),
            Self::DataAfterTerminator => write!(f, "data after the end of the header block"),
            Self::RequestLineNonUtf8 => write!(f, "request line is not valid UTF-8"),
            Self::RequestLineUnterminated => write!(f, "request line is not terminated"),
            Self::RequestLineShape => write!(f, "malformed request line"),
            Self::RequestLineMethod => write!(f, "invalid method in request line"),
            Self::RequestLineTarget => write!(f, "invalid target in request line"),
            Self::RequestLineVersion => write!(f, "unsupported HTTP version in request line"),
        }
    }
}

impl std::error::Error for HeaderParseError {}

/// RFC 9110 section 5.6.2 `tchar`.
pub(crate) fn is_tchar(b: u8) -> bool {
    b.is_ascii_alphanumeric()
        || matches!(
            b,
            b'!' | b'#'
                | b'$'
                | b'%'
                | b'&'
                | b'\''
                | b'*'
                | b'+'
                | b'-'
                | b'.'
                | b'^'
                | b'_'
                | b'`'
                | b'|'
                | b'~'
        )
}

/// Control bytes allowed inside a field line: HTAB only.
fn is_forbidden_control(c: char) -> bool {
    (c.is_ascii_control() && c != '\t') || c == '\u{7f}'
}

fn is_ows(c: char) -> bool {
    c == ' ' || c == '\t'
}

/// A request line that passed [`parse_request_line_strict`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RequestLine {
    /// Method token (all `tchar`, case preserved).
    pub(crate) method: String,
    /// Request target (no control byte, SP or DEL).
    pub(crate) target: String,
    /// Exactly `HTTP/1.0` or `HTTP/1.1`.
    pub(crate) version: String,
}

/// Strictly parse a raw request line, including its single trailing CRLF or
/// LF terminator (RFC 9112 section 3).
///
/// The line must be valid UTF-8 and consist of exactly three tokens separated
/// by single SP: a non-empty `tchar` method, a non-empty target free of bytes
/// `<= 0x20` and DEL, and a version of exactly `HTTP/1.0` or `HTTP/1.1`.
/// Anything else is refused rather than normalised, so no control byte or
/// odd version token is ever re-emitted next to an injected credential.
/// Errors never carry token text (the target can embed secrets).
///
/// # Errors
///
/// Returns a request-line [`HeaderParseError`]; the caller must answer 400
/// and forward nothing.
pub(crate) fn parse_request_line_strict(raw: &[u8]) -> Result<RequestLine, HeaderParseError> {
    let body = raw
        .strip_suffix(b"\r\n")
        .or_else(|| raw.strip_suffix(b"\n"))
        .ok_or(HeaderParseError::RequestLineUnterminated)?;
    let text = std::str::from_utf8(body).map_err(|_| HeaderParseError::RequestLineNonUtf8)?;
    let mut parts = text.split(' ');
    let (Some(method), Some(target), Some(version), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(HeaderParseError::RequestLineShape);
    };
    if method.is_empty() || !method.bytes().all(is_tchar) {
        return Err(HeaderParseError::RequestLineMethod);
    }
    if target.is_empty() || target.bytes().any(|b| b <= 0x20 || b == 0x7f) {
        return Err(HeaderParseError::RequestLineTarget);
    }
    if version != "HTTP/1.0" && version != "HTTP/1.1" {
        return Err(HeaderParseError::RequestLineVersion);
    }
    Ok(RequestLine {
        method: method.to_string(),
        target: target.to_string(),
        version: version.to_string(),
    })
}

/// Parse a raw request header block (the lines after the request line, up to
/// but not necessarily including the terminating empty line).
///
/// Lines are split on `\n` with one trailing `\r` removed. An empty line ends
/// the block; anything non-empty after it is refused.
///
/// # Errors
///
/// Returns the first [`HeaderParseError`] the block violates. The caller must
/// refuse the request (400) and forward nothing.
pub(crate) fn parse_request_headers(raw: &[u8]) -> Result<RequestHeaders, HeaderParseError> {
    if raw.contains(&0) {
        return Err(HeaderParseError::NulByte);
    }
    let text = std::str::from_utf8(raw).map_err(|_| HeaderParseError::NonUtf8)?;

    let mut fields: Vec<HeaderField> = Vec::new();
    let mut content_length = None;
    let mut ended = false;

    for segment in text.split('\n') {
        let line = segment.strip_suffix('\r').unwrap_or(segment);
        if ended {
            if line.is_empty() {
                continue;
            }
            return Err(HeaderParseError::DataAfterTerminator);
        }
        if line.is_empty() {
            ended = true;
            continue;
        }
        if line.starts_with(is_ows) {
            return Err(HeaderParseError::ObsFold);
        }
        if line.chars().any(is_forbidden_control) {
            return Err(HeaderParseError::ControlByte);
        }
        let Some((name, value)) = line.split_once(':') else {
            return Err(HeaderParseError::MissingColon);
        };
        if name.is_empty() {
            return Err(HeaderParseError::EmptyName);
        }
        if name.ends_with(is_ows) {
            return Err(HeaderParseError::WhitespaceBeforeColon);
        }
        if !name.bytes().all(is_tchar) {
            return Err(HeaderParseError::InvalidNameByte);
        }
        let name_lower = name.to_ascii_lowercase();
        let value = value.trim_matches(is_ows);

        if name_lower == "transfer-encoding" {
            return Err(HeaderParseError::TransferEncoding);
        }
        if let Some(unique) = UNIQUE_NAMES.iter().find(|n| **n == name_lower) {
            if fields.iter().any(|f| f.name_lower == name_lower) {
                return Err(HeaderParseError::Duplicate(unique));
            }
        }
        if name_lower == "content-length" {
            if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
                return Err(HeaderParseError::InvalidContentLength);
            }
            let parsed = value
                .parse::<usize>()
                .map_err(|_| HeaderParseError::InvalidContentLength)?;
            content_length = Some(parsed);
        }

        fields.push(HeaderField {
            name: name.to_string(),
            name_lower,
            value: Zeroizing::new(value.to_string()),
        });
    }

    Ok(RequestHeaders {
        fields,
        content_length,
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn err(raw: &[u8]) -> HeaderParseError {
        match parse_request_headers(raw) {
            Ok(_) => panic!("expected rejection of {:?}", String::from_utf8_lossy(raw)),
            Err(e) => e,
        }
    }

    #[test]
    fn connection_nominated_names_unit() {
        let h = parse_request_headers(
            b"Host: a\r\nConnection:  Foo ,BAR,, \tbaz\r\nX: 1\r\nconnection: Host\r\nConnection: ,\r\n",
        )
        .unwrap();
        assert_eq!(
            connection_nominated_names(&h),
            vec!["foo", "bar", "baz", "host"]
        );
        let none = parse_request_headers(b"Host: a\r\n").unwrap();
        assert!(connection_nominated_names(&none).is_empty());
    }

    #[test]
    fn header_strict_accepts_plain_block() {
        let h = parse_request_headers(b"Host: a\r\nAuthorization: Bearer t\r\nX-Y:   z \t\r\n")
            .unwrap();
        let fields: Vec<_> = h.iter().collect();
        assert_eq!(fields.len(), 3);
        assert_eq!(fields[0].name(), "Host");
        assert_eq!(fields[0].name_lower(), "host");
        assert_eq!(fields[1].name_lower(), "authorization");
        assert_eq!(fields[2].name(), "X-Y");
        assert_eq!(fields[2].value(), "z");
        assert_eq!(h.get("host"), Some("a"));
        assert_eq!(h.get("authorization"), Some("Bearer t"));
        assert_eq!(h.count("x-y"), 1);
        assert_eq!(h.content_length(), None);
        // A terminating empty line (with or without CR) is accepted.
        assert_eq!(
            parse_request_headers(b"Host: a\r\n\r\n")
                .unwrap()
                .iter()
                .count(),
            1
        );
        assert_eq!(
            parse_request_headers(b"Host: a\n\n")
                .unwrap()
                .iter()
                .count(),
            1
        );
        assert_eq!(parse_request_headers(b"").unwrap().iter().count(), 0);
        // Display never carries a value.
        let e = err(b"Authorization: Bearer secret-value\r\nAuthorization: Bearer x\r\n");
        assert!(!e.to_string().contains("secret-value"), "{e}");
    }

    #[test]
    fn header_strict_rejects_obs_fold() {
        assert_eq!(
            err(b"Authorization: Bearer t\r\n Authorization: Bearer evil\r\n"),
            HeaderParseError::ObsFold
        );
        assert_eq!(
            err(b"Authorization: Bearer t\r\n\tAuthorization: Bearer evil\r\n"),
            HeaderParseError::ObsFold
        );
        assert_eq!(err(b" Host: a\r\n"), HeaderParseError::ObsFold);
        // A whitespace-only line is a fold, not a terminator.
        assert_eq!(err(b"Host: a\r\n \r\n"), HeaderParseError::ObsFold);
    }

    #[test]
    fn header_strict_rejects_space_before_colon() {
        assert_eq!(
            err(b"Authorization : x\r\n"),
            HeaderParseError::WhitespaceBeforeColon
        );
        assert_eq!(
            err(b"Authorization\t: x\r\n"),
            HeaderParseError::WhitespaceBeforeColon
        );
    }

    #[test]
    fn header_strict_rejects_bad_name() {
        assert_eq!(err(b": x\r\n"), HeaderParseError::EmptyName);
        for raw in [
            &b"Auth(x: v\r\n"[..],
            b"Auth@x: v\r\n",
            b"Auth/x: v\r\n",
            b"Auth x: v\r\n",
            "Authorizati\u{f6}n: v\r\n".as_bytes(),
        ] {
            assert_eq!(err(raw), HeaderParseError::InvalidNameByte, "{raw:?}");
        }
        assert_eq!(err(b"NoColonHere\r\n"), HeaderParseError::MissingColon);
        assert!(is_tchar(b'!') && is_tchar(b'~') && is_tchar(b'z'));
        assert!(!is_tchar(b':') && !is_tchar(b'"') && !is_tchar(b' '));
    }

    #[test]
    fn header_strict_rejects_control_bytes() {
        assert_eq!(err(b"X-A: a\rb\r\n"), HeaderParseError::ControlByte);
        assert_eq!(err(b"X-A: a\x01b\r\n"), HeaderParseError::ControlByte);
        assert_eq!(err(b"X-A: a\x7fb\r\n"), HeaderParseError::ControlByte);
        assert_eq!(err(b"X-A: a\0b\r\n"), HeaderParseError::NulByte);
        assert_eq!(err(b"X-\0A: ab\r\n"), HeaderParseError::NulByte);
        assert_eq!(err(b"X-A: a\xffb\r\n"), HeaderParseError::NonUtf8);
        // HTAB inside a value is allowed.
        assert_eq!(
            parse_request_headers(b"X-A: a\tb\r\n").unwrap().get("x-a"),
            Some("a\tb")
        );
        // Data after the terminator is refused.
        assert_eq!(
            err(b"Host: a\r\n\r\nX-Smuggled: y\r\n"),
            HeaderParseError::DataAfterTerminator
        );
    }

    #[test]
    fn header_strict_rejects_duplicate_framing() {
        assert_eq!(
            err(b"Host: a\r\nhost: a\r\n"),
            HeaderParseError::Duplicate("host")
        );
        assert_eq!(
            err(b"host: a\r\nHOST: b\r\n"),
            HeaderParseError::Duplicate("host")
        );
        assert_eq!(
            err(b"Content-Length: 5\r\nContent-Length: 5\r\n"),
            HeaderParseError::Duplicate("content-length")
        );
        assert_eq!(
            err(b"Authorization: Bearer a\r\nauthorization: Bearer a\r\n"),
            HeaderParseError::Duplicate("authorization")
        );
        assert_eq!(
            err(b"Proxy-Authorization: Bearer a\r\nPROXY-AUTHORIZATION: Bearer b\r\n"),
            HeaderParseError::Duplicate("proxy-authorization")
        );
        // Non-framing names may repeat.
        assert_eq!(
            parse_request_headers(b"Accept: a\r\nAccept: b\r\n")
                .unwrap()
                .count("accept"),
            2
        );
    }

    #[test]
    fn header_strict_rejects_transfer_encoding() {
        for raw in [
            &b"Transfer-Encoding: chunked\r\n"[..],
            b"transfer-encoding: identity\r\n",
            b"Transfer-Encoding:\r\n",
            b"Content-Length: 5\r\nTransfer-Encoding: chunked\r\n",
            b"Transfer-Encoding: chunked\r\nContent-Length: 5\r\n",
        ] {
            assert_eq!(err(raw), HeaderParseError::TransferEncoding, "{raw:?}");
        }
    }

    #[test]
    fn header_strict_content_length_digits_only() {
        for v in [
            "+5",
            "-1",
            "5,5",
            "5 5",
            "0x5",
            "",
            "99999999999999999999999999",
        ] {
            let raw = format!("Content-Length: {v}\r\n");
            assert_eq!(
                err(raw.as_bytes()),
                HeaderParseError::InvalidContentLength,
                "{v:?}"
            );
        }
        assert_eq!(
            parse_request_headers(b"Content-Length: 0\r\n")
                .unwrap()
                .content_length(),
            Some(0)
        );
        assert_eq!(
            parse_request_headers(b"content-length:42\r\n")
                .unwrap()
                .content_length(),
            Some(42)
        );
    }

    #[test]
    fn request_line_strict_table() {
        let ok = |l: &[u8]| parse_request_line_strict(l).expect("accepted");
        let r = ok(b"GET / HTTP/1.1\r\n");
        assert_eq!((r.method.as_str(), r.target.as_str()), ("GET", "/"));
        assert_eq!(ok(b"get / HTTP/1.1\n").method, "get");
        assert_eq!(ok(b"GET /a HTTP/1.0\r\n").version, "HTTP/1.0");
        assert_eq!(ok("GET /\u{e9} HTTP/1.1\r\n".as_bytes()).target, "/\u{e9}");
        let bad: &[(&[u8], HeaderParseError)] = &[
            (b"GET  / HTTP/1.1\r\n", HeaderParseError::RequestLineShape),
            (b"GET / HTTP/1.1 x\r\n", HeaderParseError::RequestLineShape),
            (b"GET /\r\n", HeaderParseError::RequestLineShape),
            (
                b"G\x00T / HTTP/1.1\r\n",
                HeaderParseError::RequestLineMethod,
            ),
            (b" / HTTP/1.1\r\n", HeaderParseError::RequestLineMethod),
            (
                b"GET /\x7f HTTP/1.1\r\n",
                HeaderParseError::RequestLineTarget,
            ),
            (b"GET / HTTP/2.0\r\n", HeaderParseError::RequestLineVersion),
            (b"GET / http/1.1\r\n", HeaderParseError::RequestLineVersion),
            (
                b"GET / HTTP/1.1\r",
                HeaderParseError::RequestLineUnterminated,
            ),
            (
                b"GET /a\rb HTTP/1.1\r\n",
                HeaderParseError::RequestLineTarget,
            ),
            (
                b"GET /\xff HTTP/1.1\r\n",
                HeaderParseError::RequestLineNonUtf8,
            ),
            (b"GET\t/ HTTP/1.1\r\n", HeaderParseError::RequestLineShape),
        ];
        for (raw, want) in bad {
            assert_eq!(
                parse_request_line_strict(raw).expect_err("refused"),
                *want,
                "{:?}",
                String::from_utf8_lossy(raw)
            );
        }
    }

    #[test]
    fn request_line_strict_error_has_no_token_text() {
        let e = parse_request_line_strict(b"SECRET-TOKEN /SECRET HTTP/9.9\r\n").expect_err("v");
        assert!(!e.to_string().contains("SECRET"), "{e}");
    }
}
