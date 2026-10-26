//! Sandboxed OAuth token capture (SEC-02, D-01r/D-07/D-08).
//!
//! Real OAuth tokens observed in upstream responses on capture-declared
//! routes are held in-memory, session-scoped only — never written to disk
//! (D-08 deliberately does not adopt upstream's `oauth_capture/persist.rs`).
//! [`CapturePhantomStore`] mints an opaque or JWT-shaped phantom identifier
//! for each real token and later resolves a phantom back to its real value,
//! scoped to an explicit set of admitted consumers so a phantom minted for
//! one consumer cannot be resolved by a different one.
//!
//! Real token bytes are always held in [`zeroize::Zeroizing`] and are never
//! included in any `Debug`/`Display`/log/audit output — see
//! [`CapturePhantomStore`]'s manual `Debug` impl.
//!
//! On the way through the proxy (R4-A-WR-03) a real token is never copied
//! into a plain buffer by this crate's capture path:
//! - response side: `reverse.rs` parses the body straight from the zeroizing
//!   read buffer, or from the exact-size zeroizing chunked decode, into a
//!   [`ZeroizeOnDropJson`]; [`rewrite_response_fields`] MOVES each token out
//!   of its slot into the store (`std::mem::take`, no clone);
//! - request side: [`resolve_request_nonce_fields`] moves the resolved secret
//!   into the guarded value, and [`json_to_vec_zeroizing`] serializes it into
//!   an exact-size zeroizing buffer.
//!
//! The guard zeroizes every string and object key on drop. A token-bearing
//! body is parsed only through [`parse_json_zeroizing`] (R5-A-WR-01): its
//! zeroizing visitor clears every partial map or array that a mid-parse
//! error drops and every value a duplicate key replaces, and the guard owns
//! the parsed value BEFORE serde_json's trailing-data check runs, so a
//! trailing-data failure drops a guarded value. Residuals: serde_json's
//! internal scratch buffer for escaped strings while parsing (T-126.1-212),
//! and the re-serialized forwarded response (it holds phantoms only).
//!
//! See `crates/nono-proxy/src/config.rs`'s `CaptureConfig` for the
//! declarative per-route configuration surface this module serves, and
//! `proj/ADR-114-oauth-capture-disposition.md` for why this fork-native
//! module exists instead of adopting upstream's `oauth_capture/forward.rs`
//! MITM-based rewrite hook.

use crate::config::{CaptureResponseField, CaptureResponseFieldKind};
use crate::error::{ProxyError, Result};
use base64::Engine as _;
use serde::de::{DeserializeSeed, MapAccess, SeqAccess, Visitor};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use zeroize::{Zeroize, Zeroizing};

/// Number of random bytes used to mint a phantom identifier (256 bits of
/// entropy, mirroring `token.rs::TOKEN_BYTES`).
const PHANTOM_ID_BYTES: usize = 32;

/// A single entry in the phantom store: the real captured token plus the
/// set of consumers admitted to resolve it back.
///
/// Deliberately never `Debug`-derived — see [`CapturePhantomStore`]'s
/// manual `Debug` impl, which never inspects this type's fields.
struct StoredCapture {
    real: Zeroizing<Vec<u8>>,
    admitted_consumers: HashSet<String>,
}

/// In-memory, session-scoped store mapping minted phantom identifiers back
/// to the real captured token, admission-scoped per consumer (D-08).
///
/// Never persisted to disk. Every stored real-token value is zeroized on
/// drop via `Zeroizing<Vec<u8>>`, and the whole store is dropped (and thus
/// zeroized) when the owning proxy session ends — there is no cross-session
/// retention.
#[derive(Default)]
pub struct CapturePhantomStore {
    entries: Mutex<HashMap<String, StoredCapture>>,
}

impl std::fmt::Debug for CapturePhantomStore {
    /// Redacted: never prints entry contents (real tokens or admitted
    /// consumer names), only the count of currently-stored phantoms.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let count = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len();
        f.debug_struct("CapturePhantomStore")
            .field("entry_count", &count)
            .finish()
    }
}

impl CapturePhantomStore {
    /// Create an empty, session-scoped phantom store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Mint a fresh phantom identifier for `real`, admitting only
    /// `admitted_consumers` to resolve it back via [`Self::resolve`].
    ///
    /// Two calls never return the same phantom (256 bits of `getrandom`
    /// entropy per call). Returns the phantom string.
    ///
    /// # Errors
    /// Returns `ProxyError::Config` if the system RNG fails. Fails closed
    /// rather than falling back to a weaker source of randomness, since a
    /// predictable phantom would let a caller enumerate valid phantoms.
    pub fn mint(
        &self,
        real: Zeroizing<Vec<u8>>,
        admitted_consumers: HashSet<String>,
    ) -> Result<String> {
        let phantom = generate_phantom_id()?;
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        entries.insert(
            phantom.clone(),
            StoredCapture {
                real,
                admitted_consumers,
            },
        );
        Ok(phantom)
    }

    /// Resolve `phantom` back to its real token, only if `consumer` is in
    /// its admitted set.
    ///
    /// Returns `None` uniformly for both "no such phantom" and "phantom
    /// exists but `consumer` is not admitted" — deliberately, so the
    /// return value never lets a caller distinguish the two cases and
    /// enumerate valid phantoms (T-114-07).
    #[must_use]
    pub fn resolve(&self, phantom: &str, consumer: &str) -> Option<Zeroizing<Vec<u8>>> {
        let entries = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        entries.get(phantom).and_then(|entry| {
            if entry.admitted_consumers.contains(consumer) {
                Some(entry.real.clone())
            } else {
                None
            }
        })
    }
}

/// Generate a URL-safe, base64-encoded random phantom identifier.
fn generate_phantom_id() -> Result<String> {
    let mut bytes = [0u8; PHANTOM_ID_BYTES];
    getrandom::fill(&mut bytes)
        .map_err(|e| ProxyError::Config(format!("capture phantom RNG failure: {e}")))?;
    let phantom = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes);
    bytes.fill(0);
    Ok(phantom)
}

/// Traverse `root` along a dot-separated `path`, returning a mutable
/// reference to the value found there, or `None` if any segment is
/// missing, empty, or an intermediate segment is not a JSON object.
/// Never panics on malformed paths or malformed JSON shape.
fn value_at_path_mut<'a>(root: &'a mut Value, path: &str) -> Option<&'a mut Value> {
    let mut current = root;
    for part in path.split('.') {
        if part.is_empty() {
            return None;
        }
        current = current.as_object_mut()?.get_mut(part)?;
    }
    Some(current)
}

/// The upstream-provider field names treated as sensitive OAuth token
/// content by [`reject_unrewritten_token_fields`]. Matches upstream's own
/// `oauth_capture/rewrite.rs` field-name set (D-07, adapted). Returns the
/// fixed (`'static`) name, so an error can name the field without copying a
/// response-derived key.
fn sensitive_token_field_name(field: &str) -> Option<&'static str> {
    match field {
        "access_token" => Some("access_token"),
        "refresh_token" => Some("refresh_token"),
        "id_token" => Some("id_token"),
        _ => None,
    }
}

/// Rewrite each of `fields`' configured dot-paths in `body` in place,
/// replacing the real token value found there with a freshly minted
/// phantom (opaque or JWT-shaped per [`CaptureResponseFieldKind`]).
///
/// Each configured field gets its own phantom + real-token store entry,
/// scoped to `admitted_consumers` — phantoms are never reused across
/// response fields. A configured path that does not exist in `body`, or
/// whose value is not a JSON string, is silently skipped (not an error) —
/// providers do not always return every declared field on every response.
///
/// Returns the dot-paths actually rewritten, for the caller's audit
/// context (`CaptureAuditContext`, Plan 114-05).
///
/// # Errors
/// Returns `ProxyError::Config` if phantom minting fails (RNG failure), or
/// `ProxyError::HttpParse` if JWT-shaped phantom construction fails.
pub fn rewrite_response_fields(
    body: &mut Value,
    fields: &[CaptureResponseField],
    store: &CapturePhantomStore,
    admitted_consumers: HashSet<String>,
) -> Result<Vec<String>> {
    let mut rewritten = Vec::new();
    for field in fields {
        let Some(slot) = value_at_path_mut(body, &field.path) else {
            continue;
        };
        let Value::String(real_str) = slot else {
            continue;
        };
        // Move the real token out of its slot (no `.clone()`): the slot is
        // left an empty String and then receives the phantom (R4-A-WR-03).
        let real = Zeroizing::new(std::mem::take(real_str).into_bytes());
        let phantom = store.mint(real, admitted_consumers.clone())?;
        let phantom_value = match field.kind {
            CaptureResponseFieldKind::Opaque => phantom,
            CaptureResponseFieldKind::Jwt => jwt_shaped_phantom(&phantom)?,
        };
        *real_str = phantom_value;
        rewritten.push(field.path.clone());
    }
    Ok(rewritten)
}

/// Fail-closed backstop against provider-config drift (D-05/SC2): walks the
/// WHOLE JSON tree of `body` and errors if any field named
/// `access_token`/`refresh_token`/`id_token` still holds non-empty string
/// content at a dot-path that is NOT in `configured_paths` (i.e. was not
/// already handled by [`rewrite_response_fields`]). This is the last line
/// of defense against a token-shaped field the operator forgot to declare
/// in `capture.response_fields` being silently forwarded to the sandboxed
/// client.
///
/// # Errors
/// Returns `ProxyError::HttpParse` if an unrewritten token-shaped field is
/// found. Returns `Ok(())` if none exists, or every one that exists is in
/// `configured_paths`.
///
/// SECRET-HYGIENE INVARIANT (CR-01, 114-REVIEW.md): the returned error
/// names the matched field (always one of the fixed
/// [`sensitive_token_field_name`] names) and its nesting depth, and
/// DELIBERATELY REDACTS the enclosing JSON path. The enclosing path is
/// built from the response's own object KEYS, which a hostile or broken
/// upstream controls — `{"<REAL TOKEN>":{"access_token":"x"}}` would
/// otherwise put a real OAuth token into this error string, and from there
/// into the operator's log and the on-disk audit ledger via
/// `reverse.rs::relay_response_with_capture`'s deny path.
///
/// NO-COPY (R5-A-WR-02): the walk builds no path string. Response keys are
/// token-bearing in this crate's threat model (see [`zeroize_json_strings`]),
/// so each configured dot-path is compared, component by component, with a
/// stack of BORROWED keys. An array element pushes `None`, which no
/// configured component equals: a configured path never names an array
/// element (`value_at_path_mut` walks objects only). A configured path with
/// an empty component never matches, as `value_at_path_mut` never resolves
/// one. Comparing components also closes the string-path collisions the old
/// walk had: a key `a.b` (its string path equalled the configured
/// `a.b.access_token`), an array element (`list[0]...` equalled an object
/// key `list[0]`), and an empty key (its string path dropped the key, so
/// `{"":{"access_token":..}}` read as the top-level `access_token`).
pub fn reject_unrewritten_token_fields(body: &Value, configured_paths: &[String]) -> Result<()> {
    let mut stack: Vec<Option<&str>> = Vec::new();
    reject_inner(body, &mut stack, 0, configured_paths)
}

fn reject_inner<'a>(
    value: &'a Value,
    stack: &mut Vec<Option<&'a str>>,
    depth: usize,
    configured: &[String],
) -> Result<()> {
    match value {
        Value::Object(map) => {
            for (key, val) in map {
                stack.push(Some(key.as_str()));
                if let Some(field) = sensitive_token_field_name(key) {
                    let non_empty = matches!(val, Value::String(s) if !s.is_empty());
                    let is_configured = configured.iter().any(|p| {
                        !p.split('.').any(str::is_empty)
                            && p.split('.').map(Some).eq(stack.iter().copied())
                    });
                    if non_empty && !is_configured {
                        return Err(unrewritten_token_error(field, depth));
                    }
                }
                reject_inner(val, stack, depth.saturating_add(1), configured)?;
                stack.pop();
            }
            Ok(())
        }
        Value::Array(items) => {
            for item in items {
                stack.push(None);
                reject_inner(item, stack, depth.saturating_add(1), configured)?;
                stack.pop();
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

/// The backstop's error: the fixed field name and the depth only (CR-01).
fn unrewritten_token_error(field: &'static str, depth: usize) -> ProxyError {
    ProxyError::HttpParse(format!(
        "unrewritten token-shaped field '{field}' found at JSON nesting \
         depth {depth} in the response body (enclosing path redacted — \
         response-derived bytes must never reach a log or the audit \
         ledger); declare its path in this route's \
         capture.response_fields or remove it from the response"
    ))
}

/// Build a JWT-shaped phantom string: `header.payload.signature`, `alg:
/// none`, where `signature` is literally `phantom` — never a real
/// signature. Deliberately unverifiable; only shape-matched for SDKs that
/// parse-but-don't-verify JWTs (adapted from upstream's 19-line
/// `oauth_capture/jwt.rs`, D-07).
///
/// # Errors
/// Returns `ProxyError::HttpParse` if the JSON payload cannot be encoded
/// (unreachable in practice — the payload is a fixed, valid shape).
pub fn jwt_shaped_phantom(phantom: &str) -> Result<String> {
    let header =
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(br#"{"alg":"none","typ":"JWT"}"#);
    let payload_value = serde_json::json!({
        "iss": "nono",
        "sub": phantom,
        "aud": "nono",
        "iat": 0,
        "exp": 4_102_444_800_u64
    });
    let payload_bytes = serde_json::to_vec(&payload_value).map_err(|e| {
        ProxyError::HttpParse(format!("jwt_shaped_phantom payload encode failed: {e}"))
    })?;
    let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(payload_bytes);
    Ok(format!("{header}.{payload}.{phantom}"))
}

/// Request-side mirror of [`rewrite_response_fields`]: for each configured
/// dot-path in `fields`, if the value found in `body` is a string that
/// resolves via `store.resolve(value, consumer)`, replace it in place with
/// the resolved real value. A path that does not exist, or whose value is
/// not a known phantom admitted for `consumer`, is left UNCHANGED — this
/// function never errors; an unresolved nonce field is forwarded as-is and
/// will simply be rejected by the real upstream as an invalid token (a
/// functional no-op, not a security gap — the hard security property this
/// phase guarantees is response-side confinement, proven separately by
/// [`reject_unrewritten_token_fields`]).
///
/// Returns the count of fields actually resolved (0 if none). Its only
/// intended caller is `crate::reverse` (Plan 114-06 Task 3), which wires
/// this into a live outbound-dispatch path — this closes the
/// mint-to-resolve loop's store-level half. Visibility is `pub` rather
/// than the originally planned `pub(crate)`: with no production caller yet
/// in this plan, a `pub(crate)` (or private) function with only
/// `#[cfg(test)]` call sites is flagged `dead_code` by
/// `cargo clippy --lib` (which does not compile the `test` cfg), and
/// `#[allow(dead_code)]` is disallowed by policy. `pub` sidesteps this
/// exactly as Plan 114-03's `capture_declared_for_upstream` already did
/// for the same not-yet-wired-in reason.
pub fn resolve_request_nonce_fields(
    body: &mut Value,
    fields: &[String],
    store: &CapturePhantomStore,
    consumer: &str,
) -> usize {
    let mut resolved_count = 0usize;
    for path in fields {
        let Some(slot) = value_at_path_mut(body, path) else {
            continue;
        };
        let Value::String(current) = slot else {
            continue;
        };
        let Some(mut real) = store.resolve(current, consumer) else {
            continue;
        };
        // Move the resolved secret's buffer into the JSON value (no plain
        // copy, R4-A-WR-03). The value is held in a `ZeroizeOnDropJson` by
        // the caller. On invalid UTF-8 the bytes are zeroized.
        let real_str = match String::from_utf8(std::mem::take(&mut *real)) {
            Ok(s) => s,
            Err(e) => {
                let mut bytes = e.into_bytes();
                bytes.zeroize();
                continue;
            }
        };
        *current = real_str;
        resolved_count = resolved_count.saturating_add(1);
    }
    resolved_count
}

#[cfg(test)]
thread_local! {
    /// Test-only hook: how many times [`zeroize_json_strings`] has run on
    /// this thread, so a test can prove a [`ZeroizeOnDropJson`] guard ran on
    /// an early-return (deny) path.
    pub(crate) static JSON_ZEROIZE_WALKS: std::cell::Cell<usize> =
        const { std::cell::Cell::new(0) };
    /// Test-only hook: object keys zeroized by [`zeroize_json_strings`] on
    /// this thread (a freed key cannot be inspected afterwards).
    pub(crate) static JSON_ZEROIZED_KEYS: std::cell::Cell<usize> =
        const { std::cell::Cell::new(0) };
    /// Test-only hook: values replaced by a duplicate object key and
    /// zeroized by the [`parse_json_zeroizing`] visitor on this thread.
    pub(crate) static JSON_ZEROIZED_REPLACED: std::cell::Cell<usize> =
        const { std::cell::Cell::new(0) };
}

/// Zeroize every string value AND every object key in `v` (R4-A-WR-03).
///
/// Object keys are response-derived and a hostile upstream can put a real
/// token in one (`{"<REAL TOKEN>":1}`), so they are zeroized too. A
/// `serde_json::Map` key cannot be mutated in place, so every object is
/// DRAINED: each key is moved out, zeroized and freed. The value is
/// FLATTENED: afterwards `v` is one array holding every leaf, the string
/// leaves zeroized (empty) and the numbers, bools and nulls unchanged in
/// count. Flat, so dropping it never recurses.
///
/// The walk is iterative (an explicit stack of owned values), so hostile
/// deep nesting cannot overflow the call stack (T-126.1-213). The stacks
/// hold `Value` handles, never string bytes.
pub(crate) fn zeroize_json_strings(v: &mut Value) {
    #[cfg(test)]
    JSON_ZEROIZE_WALKS.with(|c| c.set(c.get().saturating_add(1)));
    let mut stack: Vec<Value> = vec![std::mem::take(v)];
    let mut leaves: Vec<Value> = Vec::new();
    while let Some(item) = stack.pop() {
        match item {
            Value::String(mut s) => {
                s.zeroize();
                leaves.push(Value::String(s));
            }
            Value::Array(items) => stack.extend(items),
            Value::Object(map) => {
                for (mut key, value) in map {
                    key.zeroize();
                    #[cfg(test)]
                    JSON_ZEROIZED_KEYS.with(|c| c.set(c.get().saturating_add(1)));
                    stack.push(value);
                }
            }
            scalar => leaves.push(scalar),
        }
    }
    *v = Value::Array(leaves);
}

/// A parsed JSON value that may hold real tokens: every string value and
/// object key is zeroized when the guard is dropped, on every exit path of
/// its owner (deny paths included). See [`zeroize_json_strings`].
pub(crate) struct ZeroizeOnDropJson(Value);

impl ZeroizeOnDropJson {
    /// Take ownership of `value`; it is zeroized when the guard drops.
    pub(crate) fn new(value: Value) -> Self {
        Self(value)
    }
}

impl std::ops::Deref for ZeroizeOnDropJson {
    type Target = Value;
    fn deref(&self) -> &Value {
        &self.0
    }
}

impl std::ops::DerefMut for ZeroizeOnDropJson {
    fn deref_mut(&mut self) -> &mut Value {
        &mut self.0
    }
}

impl Drop for ZeroizeOnDropJson {
    fn drop(&mut self) {
        zeroize_json_strings(&mut self.0);
    }
}

/// Parse a JSON body that may hold real tokens (R5-A-WR-01).
///
/// serde_json's `from_slice` runs the value deserializer and then the
/// trailing-data check (`Deserializer::end`) inside one call. When the check
/// fails it drops the fully built value, every token included, unzeroed.
/// Here the parse and the check are split: the value goes into a
/// [`ZeroizeOnDropJson`] FIRST, then `end()` runs, so a trailing-data
/// failure drops a guarded value. The value is built by
/// [`ZeroizingValueSeed`], which zeroizes what a mid-parse error or a
/// duplicate key would otherwise free unzeroed.
///
/// serde_json's recursion limit (128) still applies: it lives in the
/// `Deserializer`, not in the visitor.
///
/// # Errors
/// `Err(())` on any parse failure. The `serde_json::Error` is discarded at
/// once: its message can echo input bytes (CR-01).
pub(crate) fn parse_json_zeroizing(bytes: &[u8]) -> std::result::Result<ZeroizeOnDropJson, ()> {
    let mut de = serde_json::Deserializer::from_slice(bytes);
    let value = ZeroizingValueSeed.deserialize(&mut de).map_err(|_| ())?;
    let guard = ZeroizeOnDropJson::new(value);
    de.end().map_err(|_| ())?;
    Ok(guard)
}

/// Builds a [`Value`] exactly as `serde_json::Value`'s own deserializer does,
/// but never frees string bytes unzeroed (R5-A-WR-01):
/// - a map or array whose parse fails part-way is zeroized (with the
///   pending key) before the error is returned; every enclosing level does
///   the same, so the whole partial tree is cleared;
/// - a value replaced by a duplicate key is zeroized, and so is the
///   duplicate key (the first key is kept, as `Map::insert` keeps it).
///
/// Growing the `Vec`/`Map` reallocates handles (pointer, length, capacity),
/// never string bytes. Without serde_json's `arbitrary_precision` feature
/// (not enabled in this workspace, checked at plan 126.1-63) numbers arrive
/// through `visit_i64`/`visit_u64`/`visit_f64`; with it they would arrive as
/// a private one-entry map, which `parse_zeroizing_equivalent` would catch.
struct ZeroizingValueSeed;

impl<'de> DeserializeSeed<'de> for ZeroizingValueSeed {
    type Value = Value;

    fn deserialize<D>(self, deserializer: D) -> std::result::Result<Value, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        deserializer.deserialize_any(ZeroizingValueVisitor)
    }
}

struct ZeroizingValueVisitor;

/// Test hook: counts a duplicate-key value zeroized by the visitor. A whole
/// fn (not a `#[cfg(test)]` statement) so the payload-surface scan's
/// brace-depth tracking of `#[cfg(test)]` regions stays exact.
#[cfg(test)]
fn note_replaced_zeroized() {
    JSON_ZEROIZED_REPLACED.with(|c| c.set(c.get().saturating_add(1)));
}

#[cfg(not(test))]
fn note_replaced_zeroized() {}

impl<'de> Visitor<'de> for ZeroizingValueVisitor {
    type Value = Value;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("any valid JSON value")
    }

    fn visit_bool<E>(self, v: bool) -> std::result::Result<Value, E> {
        Ok(Value::Bool(v))
    }

    fn visit_i64<E>(self, v: i64) -> std::result::Result<Value, E> {
        Ok(Value::Number(v.into()))
    }

    fn visit_u64<E>(self, v: u64) -> std::result::Result<Value, E> {
        Ok(Value::Number(v.into()))
    }

    fn visit_f64<E>(self, v: f64) -> std::result::Result<Value, E> {
        Ok(serde_json::Number::from_f64(v).map_or(Value::Null, Value::Number))
    }

    fn visit_str<E>(self, v: &str) -> std::result::Result<Value, E> {
        // One allocation, owned by the value from here on.
        Ok(Value::String(String::from(v)))
    }

    fn visit_string<E>(self, v: String) -> std::result::Result<Value, E> {
        Ok(Value::String(v))
    }

    fn visit_none<E>(self) -> std::result::Result<Value, E> {
        Ok(Value::Null)
    }

    fn visit_unit<E>(self) -> std::result::Result<Value, E> {
        Ok(Value::Null)
    }

    fn visit_some<D>(self, deserializer: D) -> std::result::Result<Value, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        ZeroizingValueSeed.deserialize(deserializer)
    }

    fn visit_seq<A>(self, mut seq: A) -> std::result::Result<Value, A::Error>
    where
        A: SeqAccess<'de>,
    {
        let mut items: Vec<Value> = Vec::new();
        loop {
            match seq.next_element_seed(ZeroizingValueSeed) {
                Ok(Some(item)) => items.push(item),
                Ok(None) => return Ok(Value::Array(items)),
                Err(e) => {
                    zeroize_json_strings(&mut Value::Array(items));
                    return Err(e);
                }
            }
        }
    }

    fn visit_map<A>(self, mut access: A) -> std::result::Result<Value, A::Error>
    where
        A: MapAccess<'de>,
    {
        let mut map = serde_json::Map::new();
        loop {
            let mut key = match access.next_key::<String>() {
                Ok(Some(key)) => key,
                Ok(None) => return Ok(Value::Object(map)),
                Err(e) => {
                    zeroize_json_strings(&mut Value::Object(map));
                    return Err(e);
                }
            };
            let value = match access.next_value_seed(ZeroizingValueSeed) {
                Ok(value) => value,
                Err(e) => {
                    key.zeroize();
                    zeroize_json_strings(&mut Value::Object(map));
                    return Err(e);
                }
            };
            if let Some(slot) = map.get_mut(key.as_str()) {
                // Duplicate key: keep the first key and its position, take
                // the new value (as `Map::insert` does), and zeroize the
                // replaced value and the duplicate key.
                let mut replaced = std::mem::replace(slot, value);
                zeroize_json_strings(&mut replaced);
                key.zeroize();
                note_replaced_zeroized();
            } else {
                map.insert(key, value);
            }
        }
    }
}

/// A writer that only counts the bytes written to it (checked arithmetic).
struct CountingWriter(usize);

impl std::io::Write for CountingWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0 = self
            .0
            .checked_add(buf.len())
            .ok_or_else(|| std::io::Error::other("serialized JSON size overflow"))?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Serialize `v` into a `Zeroizing` buffer allocated at its exact final size
/// (R4-A-WR-03): a counting first pass sizes it, `try_reserve_exact`
/// reserves it, and `to_writer` fills it. serde_json's own `to_vec` grows its
/// buffer by reallocation, which frees unzeroed partial copies of a body
/// that may hold a real token.
///
/// # Errors
/// `ProxyError::HttpParse` if serialization fails, the size overflows, the
/// reservation fails, or the buffer grew (`capacity != len`) — never with
/// any byte of `v` in the message.
pub(crate) fn json_to_vec_zeroizing(v: &Value) -> Result<Zeroizing<Vec<u8>>> {
    let fail = |what: &str| ProxyError::HttpParse(format!("JSON serialization failed: {what}"));
    let mut counter = CountingWriter(0);
    write_json(&mut counter, v).map_err(|_| fail("size pass"))?;
    let mut out: Zeroizing<Vec<u8>> = Zeroizing::new(Vec::new());
    out.try_reserve_exact(counter.0)
        .map_err(|_| fail("reservation"))?;
    write_json(&mut *out, v).map_err(|_| fail("write pass"))?;
    if out.len() != counter.0 || out.capacity() != out.len() {
        return Err(fail("buffer was not exact-size"));
    }
    Ok(out)
}

/// The one serde_json write behind both passes of [`json_to_vec_zeroizing`]
/// (one call site, so the payload-surface scan pins one site). The
/// `serde_json::Error` is discarded by the caller: it can echo the value.
fn write_json<W: std::io::Write>(writer: W, v: &Value) -> serde_json::Result<()> {
    serde_json::to_writer(writer, v)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn capture_phantom_mint_returns_unique_nonempty_ids() {
        let store = CapturePhantomStore::new();
        let mut seen = HashSet::new();
        for i in 0..1000 {
            let phantom = store
                .mint(
                    Zeroizing::new(format!("real-token-{i}").into_bytes()),
                    HashSet::new(),
                )
                .unwrap();
            assert!(!phantom.is_empty());
            assert!(
                seen.insert(phantom),
                "phantom collided across 1000 mint() calls"
            );
        }
    }

    #[test]
    fn capture_phantom_resolve_returns_real_for_admitted_consumer() {
        let store = CapturePhantomStore::new();
        let mut admitted = HashSet::new();
        admitted.insert("consumer-a".to_string());
        let phantom = store
            .mint(Zeroizing::new(b"real-secret".to_vec()), admitted)
            .unwrap();
        let resolved = store.resolve(&phantom, "consumer-a");
        assert_eq!(resolved.map(|z| z.to_vec()), Some(b"real-secret".to_vec()));
    }

    #[test]
    fn capture_phantom_rejects_unadmitted_consumer() {
        let store = CapturePhantomStore::new();
        let mut admitted = HashSet::new();
        admitted.insert("consumer-a".to_string());
        let phantom = store
            .mint(Zeroizing::new(b"real-secret".to_vec()), admitted)
            .unwrap();
        assert!(store.resolve(&phantom, "not-admitted").is_none());
    }

    #[test]
    fn capture_phantom_resolve_unknown_phantom_returns_none() {
        let store = CapturePhantomStore::new();
        assert!(store
            .resolve("nonexistent-phantom", "any-consumer")
            .is_none());
    }

    #[test]
    fn capture_store_debug_output_never_contains_real_token() {
        let store = CapturePhantomStore::new();
        let mut admitted = HashSet::new();
        admitted.insert("consumer-a".to_string());
        let real_secret = "super-secret-real-token-value-xyz";
        let _phantom = store
            .mint(
                Zeroizing::new(real_secret.as_bytes().to_vec()),
                admitted.clone(),
            )
            .unwrap();
        let debug_output = format!("{store:?}");
        assert!(!debug_output.contains(real_secret));
        assert!(!debug_output.contains("consumer-a"));
    }

    /// Automated (not prose) structural assertion that the PRODUCTION code
    /// in this module never touches disk (D-08: real tokens are
    /// in-memory, session-scoped only). Scans the whole file's production
    /// text with every top-level `#[cfg(test)]` item removed (plan 126.1-69:
    /// the old cut at the first `#[cfg(test)]` substring stopped at a doc
    /// comment near line 365), so the banned-pattern string literals inside
    /// THIS test do not self-match.
    #[test]
    fn capture_store_holds_only_in_memory() {
        let production_source =
            crate::reverse::reverse_close_tests::production_text_of("capture.rs");
        // Anti-vacuity: the last production fns of the file are scanned, and
        // this test module is not.
        for late in [
            "pub(crate) fn json_to_vec_zeroizing(",
            "fn write_json<W: std::io::Write>(",
        ] {
            assert!(
                production_source.contains(late),
                "non-vacuity: capture.rs production text lacks {late}"
            );
        }
        assert!(
            !production_source.contains("fn capture_store_holds_only_in_memory"),
            "the test module must not be scanned"
        );
        for banned in ["std::fs::", "File::create", ".write("] {
            assert!(
                !production_source.contains(banned),
                "capture.rs production code must never touch disk (D-08); found banned pattern '{banned}'"
            );
        }
    }

    fn opaque_field(path: &str) -> CaptureResponseField {
        CaptureResponseField {
            path: path.to_string(),
            kind: CaptureResponseFieldKind::Opaque,
        }
    }

    #[test]
    fn capture_rewrites_configured_fields() {
        let store = CapturePhantomStore::new();
        let mut body = serde_json::json!({
            "access_token": "real-access-token-value",
            "unrelated": "leave-me-alone"
        });
        let fields = vec![opaque_field("access_token")];
        let mut admitted = HashSet::new();
        admitted.insert("consumer-a".to_string());
        let rewritten = rewrite_response_fields(&mut body, &fields, &store, admitted).unwrap();
        assert_eq!(rewritten, vec!["access_token".to_string()]);
        assert_ne!(
            body["access_token"],
            serde_json::json!("real-access-token-value")
        );
        assert_eq!(body["unrelated"], serde_json::json!("leave-me-alone"));
    }

    #[test]
    fn capture_rewrite_skips_missing_path_without_error() {
        let store = CapturePhantomStore::new();
        let mut body = serde_json::json!({ "other_field": "value" });
        let fields = vec![opaque_field("access_token")];
        let rewritten =
            rewrite_response_fields(&mut body, &fields, &store, HashSet::new()).unwrap();
        assert!(rewritten.is_empty());
        assert_eq!(body["other_field"], serde_json::json!("value"));
    }

    #[test]
    fn capture_rewrite_gives_each_field_its_own_phantom() {
        let store = CapturePhantomStore::new();
        let mut body = serde_json::json!({
            "access_token": "real-access",
            "refresh_token": "real-refresh"
        });
        let fields = vec![opaque_field("access_token"), opaque_field("refresh_token")];
        let rewritten =
            rewrite_response_fields(&mut body, &fields, &store, HashSet::new()).unwrap();
        assert_eq!(rewritten.len(), 2);
        assert_ne!(body["access_token"], body["refresh_token"]);
    }

    /// R4-A-WR-03: the real token is MOVED out of its JSON slot into the
    /// store: the stored buffer is the slot's own allocation (same pointer),
    /// so no plain copy was made and freed. The slot then holds the phantom.
    #[test]
    fn capture_rewrite_moves_token() {
        let store = CapturePhantomStore::new();
        let mut body = serde_json::json!({ "access_token": "real-access-token-value" });
        let slot_ptr = body["access_token"].as_str().unwrap().as_ptr();
        let rewritten = rewrite_response_fields(
            &mut body,
            &[opaque_field("access_token")],
            &store,
            HashSet::from(["consumer-a".to_string()]),
        )
        .unwrap();
        assert_eq!(rewritten, vec!["access_token".to_string()]);
        let phantom = body["access_token"].as_str().unwrap().to_string();
        assert_ne!(phantom, "real-access-token-value");
        let entries = store.entries.lock().unwrap();
        let entry = entries.get(&phantom).unwrap();
        assert_eq!(entry.real.as_slice(), b"real-access-token-value");
        assert_eq!(
            entry.real.as_ptr(),
            slot_ptr,
            "the stored token must be the slot's own buffer, not a copy"
        );
    }

    #[test]
    fn capture_fails_closed_on_unrewritten_token_field() {
        let body = serde_json::json!({
            "access_token": "leaked-real-token",
            "nested": { "refresh_token": "also-leaked" }
        });
        assert!(reject_unrewritten_token_fields(&body, &[]).is_err());
    }

    #[test]
    fn capture_reject_passes_when_field_is_configured() {
        let body = serde_json::json!({ "access_token": "phantom-value-already-rewritten" });
        assert!(reject_unrewritten_token_fields(&body, &["access_token".to_string()]).is_ok());
    }

    #[test]
    fn capture_reject_passes_when_no_token_fields_present() {
        let body = serde_json::json!({ "unrelated": "value" });
        assert!(reject_unrewritten_token_fields(&body, &[]).is_ok());
    }

    #[test]
    fn capture_reject_ignores_empty_string_token_field() {
        let body = serde_json::json!({ "access_token": "" });
        assert!(reject_unrewritten_token_fields(&body, &[]).is_ok());
    }

    #[test]
    fn jwt_shaped_phantom_has_three_dot_separated_parts_and_signature_is_the_phantom() {
        let phantom = "abc123-phantom-id";
        let jwt = jwt_shaped_phantom(phantom).unwrap();
        let parts: Vec<&str> = jwt.split('.').collect();
        assert_eq!(parts.len(), 3);
        assert_eq!(parts[2], phantom);
    }

    #[test]
    fn resolve_request_nonce_fields_resolves_admitted_phantom_in_place() {
        let store = CapturePhantomStore::new();
        let mut admitted = HashSet::new();
        admitted.insert("consumer-a".to_string());
        let phantom = store
            .mint(Zeroizing::new(b"real-nonce-value".to_vec()), admitted)
            .unwrap();
        let mut body = serde_json::json!({ "code_verifier": phantom });
        let count = resolve_request_nonce_fields(
            &mut body,
            &["code_verifier".to_string()],
            &store,
            "consumer-a",
        );
        assert_eq!(count, 1);
        assert_eq!(body["code_verifier"], serde_json::json!("real-nonce-value"));
    }

    #[test]
    fn resolve_request_nonce_fields_leaves_unadmitted_phantom_unchanged() {
        let store = CapturePhantomStore::new();
        let mut admitted = HashSet::new();
        admitted.insert("consumer-a".to_string());
        let phantom = store
            .mint(Zeroizing::new(b"real-nonce-value".to_vec()), admitted)
            .unwrap();
        let mut body = serde_json::json!({ "code_verifier": phantom.clone() });
        let count = resolve_request_nonce_fields(
            &mut body,
            &["code_verifier".to_string()],
            &store,
            "not-admitted",
        );
        assert_eq!(count, 0);
        assert_eq!(body["code_verifier"], serde_json::json!(phantom));
    }

    #[test]
    fn resolve_request_nonce_fields_leaves_unknown_value_unchanged() {
        let store = CapturePhantomStore::new();
        let mut body = serde_json::json!({ "code_verifier": "not-a-known-phantom" });
        let count = resolve_request_nonce_fields(
            &mut body,
            &["code_verifier".to_string()],
            &store,
            "any-consumer",
        );
        assert_eq!(count, 0);
        assert_eq!(
            body["code_verifier"],
            serde_json::json!("not-a-known-phantom")
        );
    }

    #[test]
    fn json_to_vec_zeroizing_exact() {
        let long = "x".repeat(1000);
        let values = vec![
            serde_json::json!({}),
            serde_json::json!([]),
            serde_json::json!(""),
            serde_json::json!("quote\" backslash\\ newline\n control\u{1} tab\t"),
            serde_json::json!("h\u{e9}llo \u{2713} \u{1f600}"),
            serde_json::json!(12345),
            serde_json::json!(-1.5e10),
            serde_json::json!({"a": {"b": [1, 2, {"c": "d"}]}, "e": null, "f": true}),
            serde_json::json!([1, "two", 3.0, false, null]),
            serde_json::json!({"access_token": long, "n": 7}),
        ];
        for v in &values {
            let got = json_to_vec_zeroizing(v).unwrap();
            assert_eq!(got.as_slice(), serde_json::to_vec(v).unwrap().as_slice());
            assert_eq!(got.capacity(), got.len(), "not exact-size for {v}");
        }
    }

    /// Counts of (strings, numbers, bools, nulls, objects) in `v`.
    fn leaf_counts(v: &Value) -> (usize, usize, usize, usize, usize) {
        let mut c = (0, 0, 0, 0, 0);
        let mut stack = vec![v];
        while let Some(x) = stack.pop() {
            match x {
                Value::String(_) => c.0 += 1,
                Value::Number(_) => c.1 += 1,
                Value::Bool(_) => c.2 += 1,
                Value::Null => c.3 += 1,
                Value::Array(a) => stack.extend(a.iter()),
                Value::Object(m) => {
                    c.4 += 1;
                    stack.extend(m.values());
                }
            }
        }
        c
    }

    #[test]
    fn zeroize_json_strings_clears_everything() {
        let mut v = serde_json::json!({
            "access_token": "real-access",
            "<REAL TOKEN AS KEY>": {"refresh_token": "real-refresh", "n": [1, 2.5, -3]},
            "list": ["a", {"k": "v"}, true, false, null],
            "e": null,
            "num": 42
        });
        let (strings, numbers, bools, nulls, objects) = leaf_counts(&v);
        assert_eq!(objects, 3);
        assert_eq!((strings, numbers, bools, nulls), (4, 4, 2, 2));
        let keys_before = JSON_ZEROIZED_KEYS.with(std::cell::Cell::get);
        zeroize_json_strings(&mut v);
        let keys = JSON_ZEROIZED_KEYS.with(std::cell::Cell::get) - keys_before;
        // 5 top-level keys + 2 in the token-keyed object + 1 in the list's.
        assert_eq!(keys, 8, "every object key must be zeroized");
        // Flattened: one array of leaves, no object remains.
        let Value::Array(leaves) = &v else {
            panic!("the walk must leave a flat array, got {v}");
        };
        assert!(leaves.iter().all(|l| !l.is_array() && !l.is_object()));
        assert_eq!(leaf_counts(&v), (strings, numbers, bools, nulls, 0));
        for leaf in leaves {
            if let Value::String(s) = leaf {
                assert!(s.is_empty(), "a string survived the walk");
            }
        }
    }

    /// Hostile nesting: the walk is iterative and leaves a flat value, so
    /// neither the walk nor the drop recurses.
    #[test]
    fn zeroize_json_strings_deep_nesting_is_iterative() {
        let mut v = Value::String("leaf".to_string());
        for _ in 0..200_000 {
            v = Value::Array(vec![v]);
        }
        zeroize_json_strings(&mut v);
        assert_eq!(v, serde_json::json!([""]));
    }

    fn deny_after_parse(v: Value) -> Result<()> {
        let guard = ZeroizeOnDropJson::new(v);
        if guard.get("access_token").is_some() {
            return Err(ProxyError::HttpParse("denied".to_string()));
        }
        Ok(())
    }

    #[test]
    fn zeroize_on_drop_json_runs_on_early_return() {
        let before = JSON_ZEROIZE_WALKS.with(std::cell::Cell::get);
        assert!(deny_after_parse(serde_json::json!({"access_token": "real"})).is_err());
        assert_eq!(JSON_ZEROIZE_WALKS.with(std::cell::Cell::get) - before, 1);
        assert!(deny_after_parse(serde_json::json!({"other": "x"})).is_ok());
        assert_eq!(JSON_ZEROIZE_WALKS.with(std::cell::Cell::get) - before, 2);
    }

    fn walks() -> usize {
        JSON_ZEROIZE_WALKS.with(std::cell::Cell::get)
    }

    /// R5-A-WR-01: a whole token body followed by a `\0` is parsed, then the
    /// trailing-data check fails. The guard already owns the value, so the
    /// error drops a zeroized value.
    #[test]
    fn parse_zeroizing_trailing_data() {
        let body = b"{\"access_token\":\"REAL\",\"expires_in\":3600}\0";
        let before = walks();
        assert!(parse_json_zeroizing(body).is_err());
        assert!(
            walks() - before >= 1,
            "the parsed value must be zeroized when end() fails"
        );
    }

    /// A truncated body: the visitor zeroizes the partial map (holding the
    /// access token already parsed) and the pending key.
    #[test]
    fn parse_zeroizing_mid_parse_error() {
        // Cut the complete body short after the second key (the literal
        // stays brace-balanced for the payload-surface scan).
        let full: &[u8] = b"{\"access_token\":\"REAL\",\"refresh_token\":\"R2\"}";
        // Drop the last 5 bytes: `"R2"` and the closing brace.
        let body = &full[..full.len() - 5];
        assert!(body.ends_with(b"\"refresh_token\":"));
        let before = walks();
        assert!(parse_json_zeroizing(body).is_err());
        assert!(
            walks() - before >= 1,
            "the partial map must be zeroized on a mid-parse error"
        );
    }

    /// A duplicate key: the replaced value (the first `REAL`) is zeroized on
    /// the success path; the kept value is the last one, as serde_json keeps.
    #[test]
    fn parse_zeroizing_duplicate_key() {
        let body = b"{\"access_token\":\"REAL\",\"access_token\":\"x\"}";
        let before = JSON_ZEROIZED_REPLACED.with(std::cell::Cell::get);
        let walks_before = walks();
        let parsed = parse_json_zeroizing(body).unwrap();
        // Measured while the guard is still alive: the only walk so far is
        // the visitor's zeroize of the replaced value.
        let walked = walks() - walks_before;
        let replaced = JSON_ZEROIZED_REPLACED.with(std::cell::Cell::get) - before;
        assert_eq!(parsed["access_token"], serde_json::json!("x"));
        assert_eq!(parsed.as_object().unwrap().len(), 1);
        assert_eq!(replaced, 1, "the replaced value must be counted");
        assert_eq!(walked, 1, "the replaced value must be zeroized (one walk)");
        assert_eq!(*parsed, serde_json::from_slice::<Value>(body).unwrap());
    }

    /// The visitor builds exactly the value serde_json's own deserializer
    /// builds, and serde_json's recursion limit still refuses deep nesting.
    #[test]
    fn parse_zeroizing_equivalent() {
        let bodies: &[&str] = &[
            "{}",
            "[]",
            "null",
            "true",
            "false",
            "0",
            "-1",
            "18446744073709551615",
            "-9223372036854775808",
            "1.5",
            "-2.5e-10",
            "1e300",
            "\"plain\"",
            r#""esc \" \\ \/ \n \t \u0001 \ud83d\ude00""#,
            "\"h\u{e9}llo \u{2713} \u{1f600}\"",
            "{\"a\":{\"b\":[1,2,{\"c\":\"d\"}]},\"e\":null,\"f\":true}",
            "[1,\"two\",3.0,false,null,[],{}]",
            "{\"z\":1,\"a\":2,\"m\":3}",
            "  {\"access_token\":\"tok\",\"expires_in\":3600,\"scope\":\"a b\"}  ",
            "{\"k\":{},\"l\":[],\"\":\"empty key\"}",
        ];
        assert_eq!(bodies.len(), 20);
        for body in bodies {
            let ours = parse_json_zeroizing(body.as_bytes()).unwrap();
            let theirs: Value = serde_json::from_slice(body.as_bytes()).unwrap();
            assert_eq!(*ours, theirs, "{body}");
            // Key order is kept too (preserve_order).
            assert_eq!(ours.to_string(), theirs.to_string(), "{body}");
        }
        let deep = format!("{}{}", "[".repeat(200), "]".repeat(200));
        assert!(parse_json_zeroizing(deep.as_bytes()).is_err());
        assert!(serde_json::from_slice::<Value>(deep.as_bytes()).is_err());
    }

    fn backstop(body: &str, configured: &[&str]) -> Result<()> {
        let body: Value = serde_json::from_str(body).unwrap();
        let configured: Vec<String> = configured.iter().map(|p| (*p).to_string()).collect();
        reject_unrewritten_token_fields(&body, &configured)
    }

    /// R5-A-WR-02: the backstop's accept/deny result, and the field name and
    /// depth its error reports, are pinned row by row. This table passed on
    /// the string-path implementation before the borrowed-key rewrite and
    /// passes on the rewrite (plan 126.1-63).
    #[test]
    fn backstop_behaviour_table() {
        // (body, configured paths, None = Ok / Some((field, depth)) = Err)
        type Row = (
            &'static str,
            &'static [&'static str],
            Option<(&'static str, usize)>,
        );
        let rows: &[Row] = &[
            (r#"{"access_token":"t"}"#, &[], Some(("access_token", 0))),
            (r#"{"access_token":"t"}"#, &["access_token"], None),
            (
                r#"{"refresh_token":"t"}"#,
                &["access_token"],
                Some(("refresh_token", 0)),
            ),
            (r#"{"id_token":"t"}"#, &["id_token"], None),
            (
                r#"{"access_token":"t","refresh_token":"r"}"#,
                &["access_token"],
                Some(("refresh_token", 0)),
            ),
            (
                r#"{"access_token":"t","refresh_token":"r"}"#,
                &["access_token", "refresh_token"],
                None,
            ),
            (
                r#"{"a":{"b":{"access_token":"t"}}}"#,
                &["a.b.access_token"],
                None,
            ),
            (
                r#"{"a":{"b":{"access_token":"t"}}}"#,
                &[],
                Some(("access_token", 2)),
            ),
            (
                r#"{"a":{"b":{"access_token":"t"}}}"#,
                &["a.access_token"],
                Some(("access_token", 2)),
            ),
            (
                r#"{"a":{"b":{"access_token":"t"}}}"#,
                &["b.access_token"],
                Some(("access_token", 2)),
            ),
            (
                r#"{"a":{"b":{"access_token":"t"}}}"#,
                &["access_token"],
                Some(("access_token", 2)),
            ),
            (
                r#"{"a":{"b":{"access_token":"t"}}}"#,
                &["a.b.access_token.x"],
                Some(("access_token", 2)),
            ),
            (
                r#"{"list":[{"access_token":"t"}]}"#,
                &[],
                Some(("access_token", 2)),
            ),
            (
                r#"{"list":[{"access_token":"t"}]}"#,
                &["access_token"],
                Some(("access_token", 2)),
            ),
            // The key-only path of an array element matches no configured
            // path: the rewrite never reaches into an array.
            (
                r#"{"list":[{"access_token":"t"}]}"#,
                &["list.access_token"],
                Some(("access_token", 2)),
            ),
            (r#"[{"id_token":"t"}]"#, &[], Some(("id_token", 1))),
            (r#"{"access_token":""}"#, &[], None),
            (r#"{"access_token":42}"#, &[], None),
            (r#"{"access_token":null,"id_token":{"x":1}}"#, &[], None),
            (r#"{"unrelated":"v","nested":{"k":[1,2,"s"]}}"#, &[], None),
            (
                r#"{"x":{"access_token":"t"},"access_token":"u"}"#,
                &["x.access_token", "access_token"],
                None,
            ),
            (
                r#"{"a":{"access_token":"t"},"b":{"access_token":"u"}}"#,
                &["a.access_token"],
                Some(("access_token", 1)),
            ),
            // Keys containing dots.
            (
                r#"{"a.b":{"access_token":"t"}}"#,
                &[],
                Some(("access_token", 1)),
            ),
            (r#"{"a.b":"x","access_token":"t"}"#, &["access_token"], None),
            // An empty path component never matches (as value_at_path_mut).
            (
                r#"{"":{"access_token":"t"}}"#,
                &[".access_token"],
                Some(("access_token", 1)),
            ),
        ];
        assert!(rows.len() >= 16);
        for (body, configured, expect) in rows {
            let got = backstop(body, configured);
            match expect {
                None => assert!(got.is_ok(), "{body} {configured:?}: {got:?}"),
                Some((field, depth)) => {
                    let msg = got.unwrap_err().to_string();
                    assert!(
                        msg.contains(&format!("field '{field}'")),
                        "{body} {configured:?}: {msg}"
                    );
                    assert!(
                        msg.contains(&format!("depth {depth} ")),
                        "{body} {configured:?}: {msg}"
                    );
                }
            }
        }
    }

    /// The latent bypass found while verifying R5-A-WR-02: the string-built
    /// path of key `a.b` is also `a.b.access_token`, so the old backstop
    /// accepted the `"a.b"` token as if it were the configured (and
    /// rewritten) `a -> b -> access_token` one, and forwarded it unrewritten.
    #[test]
    fn backstop_dotted_key_collision_denied() {
        let body = r#"{"a":{"b":{"access_token":"P"}},"a.b":{"access_token":"REAL"}}"#;
        assert!(backstop(body, &["a.b.access_token"]).is_err());
    }

    /// Same class: the old string path of an array element is `list[0]...`,
    /// which collides with an object key `list[0]` that the rewrite can
    /// address. A configured path never names an array element.
    #[test]
    fn backstop_array_index_collision_denied() {
        let body = r#"{"list[0]":{"access_token":"P"},"list":[{"access_token":"REAL"}]}"#;
        assert!(backstop(body, &["list[0].access_token"]).is_err());
    }

    /// Same class: the old string path below an empty key `""` dropped the
    /// key, so `{"":{"access_token":..}}` was the top-level `access_token`,
    /// the most common configured path.
    #[test]
    fn backstop_empty_key_collision_denied() {
        let body = r#"{"access_token":"P","":{"access_token":"REAL"}}"#;
        assert!(backstop(body, &["access_token"]).is_err());
    }

    /// The error names the fixed field and the depth, never a response key.
    #[test]
    fn backstop_error_redacts_path() {
        let msg = backstop(r#"{"<REAL TOKEN>":{"access_token":"t"}}"#, &[])
            .unwrap_err()
            .to_string();
        assert!(msg.contains("'access_token'"), "{msg}");
        assert!(msg.contains("depth 1 "), "{msg}");
        assert!(!msg.contains("REAL TOKEN"), "{msg}");
    }

    /// Structural secondary guard (R5-A-WR-02): the walk copies no response
    /// key. Its whitespace-collapsed body builds no string.
    #[test]
    fn backstop_builds_no_strings() {
        let source = include_str!("capture.rs");
        let start = source
            .find("\nfn reject_inner<'a>(")
            .expect("reject_inner not found");
        let len = source[start..]
            .find("\n\x7d\n")
            .expect("end of reject_inner not found");
        let body = source[start..start + len]
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        assert!(body.contains("stack.push(Some(key.as_str()))"), "{body}");
        assert!(body.contains(".split('.')"), "{body}");
        for banned in [
            ".clone()",
            "format!(",
            ".to_string()",
            ".to_owned()",
            "String::from(",
            "push_str(",
            ".collect::<String",
        ] {
            assert!(!body.contains(banned), "reject_inner builds {banned}");
        }
    }
}
