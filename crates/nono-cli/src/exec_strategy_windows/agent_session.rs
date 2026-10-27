//! Supervisor-side agent-key session gate (Phase 126.1 plan 09).
//!
//! This module owns everything between "the profile named an agent" and "a
//! process exists":
//!
//! - [`exchange_base_url`] (D-09): where the user key is sent;
//! - [`mint_agent_session`] / [`mint_with_client`] (D-07, D-08): the mint gate.
//!   The user key is loaded from the keystore into zeroizing memory, traded
//!   once for a short-lived agent key and every NONO v0.4.1 section 4.4
//!   refusal is applied. A refusal aborts the launch before any process
//!   exists. **There is no fallback to the user key anywhere in this module**:
//!   the user key is used for exactly two requests, the exchange and the
//!   revoke, both through [`AgentKeyClient`];
//! - [`AgentKeySession`] (D-10): at-most-once revocation from three triggers
//!   (explicit [`AgentKeySession::finish`], `Drop`, and a console control
//!   handler) with the outcome recorded in `<session_id>.end.json`;
//! - [`AgentSessionContext`]: the key-free carrier the later launch plans
//!   consume through `ExecConfig::agent_session`.
//!
//! A supervisor hard kill (TerminateProcess, power loss) runs none of the
//! three triggers and leaves only the popeye-side TTL expiry. That is
//! documented, not mitigated.
//!
//! Panics (Phase 126.1 plan 20, B-WR-07): release builds use
//! `panic = "abort"`, so `Drop` never runs on a panic. A chained panic hook,
//! installed together with the console handler, revokes the registered
//! session best-effort. Panic hooks run BEFORE the abort, so the revoke (and
//! the end record) happen first and then the previous hook prints the panic.
//! The hook never waits on a lock: it uses `try_lock` on the session slot and on
//! the revoke serializer and returns at once when the panicking thread (or
//! any other) holds either. It takes no `tracing` writer lock on any
//! thread it involves (plan 126.1-42, R3-B-WR-02): the whole hook body runs
//! under a no-op dispatcher, the revoke worker thread installs one inside its
//! closure, and the revoke's tokio runtime installs one on every thread it
//! starts (the blocking pool that DNS resolution uses included). This does
//! not depend on the global subscriber. Its waits are all bounded: the job
//! drain by [`TEARDOWN_DRAIN_BOUND`] (2 s), then the revoke worker by the
//! client's revoke timeout (4 s) plus [`REVOKE_JOIN_MARGIN`] (0.5 s) through
//! a channel `recv_timeout` (never a `join`), so the hook returns within
//! 6.5 s even when the worker is stuck; the abandoned worker is reported
//! only as `key_revoked: false` in `.end.json`. A double
//! panic, a stack overflow (which does not run hooks) or a hard kill still
//! leaves only the TTL expiry.
//!
//! Console close events (plan 126.1-42, R3-B-IN-03): the OS ends the process
//! about 5 s after a `CTRL_CLOSE_EVENT`, `CTRL_LOGOFF_EVENT` or
//! `CTRL_SHUTDOWN_EVENT` handler starts, so those events use
//! [`CLOSE_EVENT_DRAIN_BOUND`] (0.5 s) and cap the revoke timeout at
//! [`CLOSE_EVENT_REVOKE_CAP`] (3 s). Every wait on the close path is bounded,
//! in both orders in which the handler and another trigger can take
//! `run_lock` (plan 126.1-84, R6-C-WR-01):
//!
//! - the handler records the event time (`RevokeCtx::close_event_at`, first
//!   set wins) before it drains, and takes `run_lock` by polling
//!   ([`CLOSE_HANDLER_LOCK_POLL`]) up to [`CLOSE_HANDLER_LOCK_DEADLINE`]
//!   (4.5 s after the event), never by a plain `lock`. At that deadline it
//!   returns without revoking: whoever holds `run_lock` set `done` first and
//!   is already revoking;
//! - every revoke-worker wait (the main thread's Normal one included) runs in
//!   [`REVOKE_WAIT_SLICE`] slices and, once `close_event_at` is set, ends by
//!   `close_event_at` + [`CLOSE_EVENT_REVOKE_CAP`] + [`REVOKE_JOIN_MARGIN`];
//! - the stale-projection retry takes no further pause once `close_event_at`
//!   is set.
//!
//! HANDLER-FIRST: 0.5 + 3 + 0.5 + 0 = 4.0 s ([`CLOSE_HANDLER_FIRST_MILLIS`]).
//! MAIN-FIRST: 3 + 0.5 + 0.05 (one retry pause) + 0.01 (one lock poll) =
//! 3.56 s ([`CLOSE_MAIN_FIRST_MILLIS`]). Each stays under the OS's 5 s with a
//! stated slack of 0.5 s ([`CLOSE_PATH_MIN_SLACK_MILLIS`]), checked at compile
//! time. The slack is for the only unbounded steps, the refusal emitter's
//! file I/O and the `.end.json` write.
//!
//! The remaining plain `lock` waits on the close path are brief by
//! construction, because no holder sleeps, does I/O or waits on another lock
//! while holding them:
//!
//! - the registration slot (`lock(registered)`): every holder only clones,
//!   stores or takes the `Arc`. `register` and `AgentKeySession::drop` move
//!   the previous value out and drop it after the lock is released;
//! - `ctx.target` and `ctx.refusal_emitter`: outside the revoke body their
//!   only holder is `attach_session`, which stores a value and drops the old
//!   one after releasing. The revoke body holds them across the emitter's and
//!   `.end.json`'s I/O, but only under `run_lock`, which the handler already
//!   holds when it takes them, so that holder cannot be running concurrently;
//! - `ctx.refused_projection`: its holders store, clone or take a byte vector.
//!
//! `CTRL_C_EVENT` and `CTRL_BREAK_EVENT` keep the 2 s + 4 s bounds and the
//! plain `run_lock` wait (the process is not ended by the OS there), and
//! finish without a close event keeps the 4 s Normal revoke timeout. The
//! refusal emitter the console path runs also logs under the no-op
//! dispatcher.
//!
//! Job drain (plan 29, R2-B-CR-02): the console handler and the panic hook
//! first terminate the session's job through a duplicated job handle owned
//! by the revoke context and wait, bounded, for it to report zero active
//! processes, and only then revoke and write `.end.json`. Release builds
//! abort on panic (no `Drop`), so the hook must do this itself. Detached
//! agent sessions are refused (`resolve_run_agent_launch`, plan 18), so no
//! detached exit path exists for an agent session.
//!
//! Every refusal after the mint is recorded (plan 20, B-WR-05): when the
//! guard revokes and the session directory holds no `.receipt.json` yet, it
//! first writes the post-mint `Refused` receipt (chained record and
//! projection) through the refusal emitter the launch steps supplied.
//!
//! Nothing in this module logs key material, user-key URIs or response bodies.
//! A user-key load failure is reported by scheme only ("agent.user_key could
//! not be loaded from its env:// source", plan 21, B-IN-10): the keystore
//! error, which names the variable, account or path, is dropped.

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Once, OnceLock, TryLockError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use nono::{
    AgentId, KeyId, NonoError, PurposeId, Result, ServiceId, SessionEndRecord,
    END_RECORD_SCHEMA_VERSION,
};
use nono_proxy::agent_key::{AgentKeyClient, AgentKeyError, KeyMaterial, MintRequest, MintedKey};
use windows_sys::Win32::Foundation::{
    CloseHandle, DuplicateHandle, BOOL, DUPLICATE_HANDLE_OPTIONS, HANDLE,
};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

use super::launch::{drain_job, JobOps, Win32JobOps, STALE_PROJECTION_RETRY_GAP};
use super::{JOB_OBJECT_QUERY, JOB_OBJECT_TERMINATE};
use windows_sys::Win32::System::Console::{
    SetConsoleCtrlHandler, CTRL_BREAK_EVENT, CTRL_CLOSE_EVENT, CTRL_C_EVENT, CTRL_LOGOFF_EVENT,
    CTRL_SHUTDOWN_EVENT,
};

use crate::agent_session_files::{EndWriteError, RecordHold, SessionDir, SessionPaths};
use crate::profile::agent::{AgentLaunchRequest, ValidatedAgent};
use crate::proxy_runtime::ActiveProxyRuntime;
use nono_proxy::session_route::SessionRouteSpec;

/// Layer name carried in refusal errors.
const LAYER: &str = "AgentKeyInjection";

// The revoke timeout on teardown paths (T-126.1-44) is the nono-proxy client
// default (4 s, `nono_proxy::agent_key`); this module has no timeout constant
// of its own.

/// Bound on the job drain the console handler and the panic hook perform
/// before they revoke (plan 29). The panic hook therefore waits at most this
/// long, plus the revoke timeout, and never on a lock.
pub(crate) const TEARDOWN_DRAIN_BOUND: Duration = Duration::from_secs(2);

/// Drain bound for `CTRL_CLOSE_EVENT` / `CTRL_LOGOFF_EVENT` /
/// `CTRL_SHUTDOWN_EVENT` (plan 126.1-42, R3-B-IN-03): the OS ends the process
/// about 5 s after the handler starts.
pub(crate) const CLOSE_EVENT_DRAIN_BOUND: Duration = Duration::from_millis(500);

/// Cap on the revoke timeout for the close events (see
/// [`CLOSE_EVENT_DRAIN_BOUND`]).
pub(crate) const CLOSE_EVENT_REVOKE_CAP: Duration = Duration::from_secs(3);

/// The revoke timeout the nono-proxy client applies by default (4 s); the cap
/// for every teardown that is not a close event.
const FULL_REVOKE_CAP: Duration = Duration::from_secs(4);

/// Slack on top of the revoke timeout when waiting for the revoke worker.
pub(crate) const REVOKE_JOIN_MARGIN: Duration = Duration::from_millis(500);

/// The OS's deadline for a console close handler.
const OS_CLOSE_DEADLINE_MILLIS: u128 = 5_000;

/// The slack the close path must leave under the OS deadline for its only
/// unbounded steps: the refusal emitter's file I/O and the `.end.json` write
/// (plus thread start). See [`CLOSE_HANDLER_FIRST_MILLIS`].
const CLOSE_PATH_MIN_SLACK_MILLIS: u128 = 500;

/// Plan 126.1-84 (R6-C-WR-01): how long a close-event handler polls for
/// `run_lock`, measured from the event (`RevokeCtx::close_event_at`): the OS
/// deadline less the slack (4.5 s). At this deadline the handler returns
/// without revoking: the lock's holder has already set `done` and is
/// revoking under the close-shortened bounds counted in
/// [`CLOSE_MAIN_FIRST_MILLIS`].
const CLOSE_HANDLER_LOCK_DEADLINE: Duration =
    Duration::from_millis((OS_CLOSE_DEADLINE_MILLIS - CLOSE_PATH_MIN_SLACK_MILLIS) as u64);

/// The close handler's `run_lock` polling period.
const CLOSE_HANDLER_LOCK_POLL: Duration = Duration::from_millis(10);

/// The slice of every revoke-worker wait: between two slices the wait
/// re-reads `close_event_at` and lowers its deadline once it is set.
const REVOKE_WAIT_SLICE: Duration = Duration::from_millis(50);

/// Plan 126.1-84 (R6-C-WR-01): every wait on the console close path, counted
/// for both orders in which the handler and another trigger (the main
/// thread's `finish` / `Drop`, a Ctrl+C handler, the panic hook) can take
/// `run_lock`. Both are measured from the close event.
///
/// HANDLER-FIRST (the handler takes `run_lock` on its first poll):
/// job drain [`CLOSE_EVENT_DRAIN_BOUND`] (500) + revoke cap
/// [`CLOSE_EVENT_REVOKE_CAP`] (3000) + [`REVOKE_JOIN_MARGIN`] (500) + 0 for
/// the stale-projection retry (it takes no pause once `close_event_at` is
/// set) = 4000 ms. A late caller waiting on `run_lock` meanwhile (the main
/// thread) is not on the handler's clock.
const CLOSE_HANDLER_FIRST_MILLIS: u128 = CLOSE_EVENT_DRAIN_BOUND.as_millis()
    + CLOSE_EVENT_REVOKE_CAP.as_millis()
    + REVOKE_JOIN_MARGIN.as_millis();

/// MAIN-FIRST (another trigger holds `run_lock` when the handler polls): the
/// holder's revoke-worker wait re-reads `close_event_at` every
/// [`REVOKE_WAIT_SLICE`] and ends by `close_event_at` + revoke cap (3000) +
/// join margin (500); its stale retry spends at most the one
/// [`STALE_PROJECTION_RETRY_GAP`] (50) already in progress when the event
/// lands; the handler sees the release within one
/// [`CLOSE_HANDLER_LOCK_POLL`] (10) and returns at once, because the holder
/// set `done` first (`revoke_once_serialized`). 3560 ms. The slice is not
/// added: the deadline it re-reads lies 3.5 s after the event, so the slice
/// in progress when the event lands always ends before it.
const CLOSE_MAIN_FIRST_MILLIS: u128 = CLOSE_EVENT_REVOKE_CAP.as_millis()
    + REVOKE_JOIN_MARGIN.as_millis()
    + STALE_PROJECTION_RETRY_GAP.as_millis()
    + CLOSE_HANDLER_LOCK_POLL.as_millis();

const _: () = assert!(
    CLOSE_HANDLER_FIRST_MILLIS + CLOSE_PATH_MIN_SLACK_MILLIS < OS_CLOSE_DEADLINE_MILLIS,
    "HANDLER-FIRST: drain + close revoke cap + join margin + slack must fit the OS close deadline"
);

const _: () = assert!(
    CLOSE_MAIN_FIRST_MILLIS + CLOSE_PATH_MIN_SLACK_MILLIS < OS_CLOSE_DEADLINE_MILLIS,
    "MAIN-FIRST: close revoke cap + join margin + one retry gap + lock poll + slack must fit the OS close deadline"
);

/// How long a teardown path may wait: the job drain and the revoke timeout cap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct TeardownBudget {
    drain: Duration,
    revoke_cap: Duration,
    /// The OS ends the process about 5 s after the handler starts (close,
    /// logoff, shutdown): the handler records `close_event_at` and takes
    /// `run_lock` with a bound.
    os_deadline: bool,
}

/// The bounds of the panic hook and of `CTRL_C` / `CTRL_BREAK`.
const FULL_BUDGET: TeardownBudget = TeardownBudget {
    drain: TEARDOWN_DRAIN_BOUND,
    revoke_cap: FULL_REVOKE_CAP,
    os_deadline: false,
};

/// The bounds of the console close / logoff / shutdown events.
const CLOSE_BUDGET: TeardownBudget = TeardownBudget {
    drain: CLOSE_EVENT_DRAIN_BOUND,
    revoke_cap: CLOSE_EVENT_REVOKE_CAP,
    os_deadline: true,
};

/// The budget for a console control event; `None` for events that do not
/// tear the session down.
fn ctrl_budget(ctrl_type: u32) -> Option<TeardownBudget> {
    match ctrl_type {
        CTRL_C_EVENT | CTRL_BREAK_EVENT => Some(FULL_BUDGET),
        CTRL_CLOSE_EVENT | CTRL_LOGOFF_EVENT | CTRL_SHUTDOWN_EVENT => Some(CLOSE_BUDGET),
        _ => None,
    }
}

/// [ASSUMED A10] Slack allowed between the requested lifetime and the expiry
/// popeye reports (clock skew and rounding), in seconds.
const EXPIRY_SLACK_SECS: u64 = 60;

fn refuse(reason: impl Into<String>) -> NonoError {
    NonoError::LayerAttestationFailed {
        layer: LAYER.to_string(),
        reason: reason.into(),
    }
}

fn mint_failed(e: &AgentKeyError) -> NonoError {
    // `AgentKeyError` Display never carries a secret (plan 126.1-02).
    refuse(format!("agent key mint refused: {e}"))
}

// ---------------------------------------------------------------------------
// Threading helper
// ---------------------------------------------------------------------------

/// Run `f` on a fresh scoped OS thread so a nested tokio runtime can be built
/// whether or not the caller is itself on a runtime thread. `None` if the
/// worker panicked (treated as failure by every caller).
fn run_off_runtime<T: Send>(f: impl FnOnce() -> T + Send) -> Option<T> {
    std::thread::scope(|s| s.spawn(f).join().ok())
}

fn mint_blocking(
    client: &AgentKeyClient,
    req: &MintRequest,
) -> std::result::Result<MintedKey, AgentKeyError> {
    run_off_runtime(|| {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| AgentKeyError::Transport(e.to_string()))?;
        rt.block_on(client.mint(req))
    })
    .unwrap_or_else(|| Err(AgentKeyError::Transport("mint worker panicked".to_string())))
}

fn revoke_blocking(client: &AgentKeyClient, key_id: &str) -> bool {
    run_off_runtime(|| client.revoke_blocking(key_id).is_ok()).unwrap_or(false)
}

/// Run `f` with every `tracing` event on this thread dropped, whatever the
/// global subscriber is.
fn silenced<T>(f: impl FnOnce() -> T) -> T {
    tracing::dispatcher::with_default(&tracing::dispatcher::Dispatch::none(), f)
}

/// The deadline of a revoke-worker wait: `normal`, lowered to
/// `close_event_at` + [`CLOSE_EVENT_REVOKE_CAP`] + [`REVOKE_JOIN_MARGIN`]
/// once a console close event has been recorded (plan 126.1-84). Never
/// raised.
fn revoke_deadline(normal: Instant, close_event_at: &OnceLock<Instant>) -> Instant {
    let close = close_event_at.get().map(|at| {
        at.checked_add(CLOSE_EVENT_REVOKE_CAP.saturating_add(REVOKE_JOIN_MARGIN))
            .unwrap_or(*at)
    });
    match close {
        Some(close) => normal.min(close),
        None => normal,
    }
}

/// Run `f` on a plain (non-scoped) thread and wait for its result through a
/// channel, at most `bound` from now, or less once `close_event_at` is set
/// ([`revoke_deadline`], re-read every [`REVOKE_WAIT_SLICE`]). `None` when the
/// worker did not answer in time, panicked, or could not be started; a
/// timed-out worker is abandoned (the process is about to abort or exit),
/// never joined.
fn run_off_runtime_bounded<T: Send + 'static>(
    f: impl FnOnce() -> T + Send + 'static,
    bound: Duration,
    close_event_at: &OnceLock<Instant>,
) -> Option<T> {
    let start = Instant::now();
    let normal = start.checked_add(bound).unwrap_or(start);
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("nono-agent-revoke".to_string())
        .spawn(move || {
            let _ = tx.send(f());
        })
        .ok()?;
    loop {
        let deadline = revoke_deadline(normal, close_event_at);
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return rx.try_recv().ok();
        }
        match rx.recv_timeout(left.min(REVOKE_WAIT_SLICE)) {
            Ok(value) => return Some(value),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return None,
        }
    }
}

/// Revoke on a quiet teardown path: the worker thread runs under a no-op
/// dispatcher and the wait for it is bounded by `wait` (plan 126.1-42), and
/// shortened once a close event is recorded (plan 126.1-84). A stuck or
/// failed worker reads as "not revoked".
fn revoke_quiet_bounded(
    revoke: impl FnOnce() -> bool + Send + 'static,
    wait: Duration,
    close_event_at: &OnceLock<Instant>,
) -> bool {
    run_off_runtime_bounded(move || silenced(revoke), wait, close_event_at).unwrap_or(false)
}

fn revoke_blocking_quiet(
    client: &Arc<AgentKeyClient>,
    key_id: &str,
    cap: Duration,
    close_event_at: &OnceLock<Instant>,
) -> bool {
    let wait = client
        .revoke_timeout()
        .min(cap)
        .saturating_add(REVOKE_JOIN_MARGIN);
    let client = Arc::clone(client);
    let key_id = key_id.to_owned();
    revoke_quiet_bounded(
        move || client.revoke_blocking_quiet(&key_id, cap).is_ok(),
        wait,
        close_event_at,
    )
}

/// The guard's Normal revoke (`finish`, `Drop`; plan 126.1-84, R6-C-WR-01):
/// the client's own revoke timeout plus [`REVOKE_JOIN_MARGIN`] outside a
/// close event (unchanged, so a slow popeye does not lose an ordinary
/// teardown's revoke), lowered once `close_event_at` is set. An abandoned
/// worker reads as "not revoked", as on the quiet path.
fn revoke_blocking_bounded(
    client: &Arc<AgentKeyClient>,
    key_id: &str,
    close_event_at: &OnceLock<Instant>,
) -> bool {
    let wait = client.revoke_timeout().saturating_add(REVOKE_JOIN_MARGIN);
    let client = Arc::clone(client);
    let key_id = key_id.to_owned();
    run_off_runtime_bounded(
        move || client.revoke_blocking(&key_id).is_ok(),
        wait,
        close_event_at,
    )
    .unwrap_or(false)
}

// ---------------------------------------------------------------------------
// D-09: exchange base URL
// ---------------------------------------------------------------------------

/// The base URL the user key is sent to (D-09): `https://<gateway fqdn>`,
/// unless the HKLM machine policy supplied an override.
///
/// The override is re-validated here (https only, no userinfo/query/fragment,
/// non-empty host) even though the registry reader already did, so a caller
/// that obtains it elsewhere cannot bypass the check.
///
/// # Errors
///
/// `NonoError::PolicyLoadFailed` when the override is malformed.
pub(crate) fn exchange_base_url(
    agent: &ValidatedAgent,
    machine_override: Option<&str>,
) -> Result<String> {
    match machine_override {
        Some(raw) => {
            nono::validate_agent_key_exchange_url(raw)
                .map_err(|reason| NonoError::PolicyLoadFailed { reason })?;
            Ok(raw.trim().to_string())
        }
        None => Ok(format!("https://{}", agent.gateway_fqdn)),
    }
}

/// Environment variable names that must be stripped from the child because the
/// user-key URI reads them (`env://NAME`); empty for every other URI scheme.
pub(crate) fn denied_env_for(user_key_uri: &str) -> Vec<String> {
    if nono::keystore::is_env_uri(user_key_uri) {
        user_key_uri
            .strip_prefix("env://")
            .map(|name| vec![name.to_string()])
            .unwrap_or_default()
    } else {
        Vec::new()
    }
}

// ---------------------------------------------------------------------------
// User-key digest (R2-B-CR-03, value half)
// ---------------------------------------------------------------------------

/// SHA-256 of the user key, taken once at mint. The supervisor compares it
/// with every value it is about to give the child (environment) or the
/// session proxy (route credentials), so the user key cannot reach either
/// under another name or through another reference. Zeroizing, redacted
/// `Debug`, never logged or written. SHA-256 of a high-entropy key is not
/// invertible.
#[derive(Clone)]
pub(crate) struct UserKeyDigest(zeroize::Zeroizing<[u8; 32]>);

impl UserKeyDigest {
    /// Digest of a user key value.
    pub(crate) fn of(user_key: &str) -> Self {
        Self(zeroize::Zeroizing::new(digest_bytes(user_key)))
    }

    /// Whether `value` is the user key (by digest). Plan 126.1-52
    /// (R4-B-IN-01): the candidate digest is zeroized after use and compared
    /// in constant time, like the proxy's credential comparison.
    pub(crate) fn matches(&self, value: &str) -> bool {
        let candidate = zeroize::Zeroizing::new(digest_bytes(value));
        nono_proxy::token::constant_time_eq(&candidate[..], &self.0[..])
    }

    /// The raw digest, for the proxy's credential comparison.
    pub(crate) fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// A digest of a fixed throwaway value that equals no value the tests load.
    #[cfg(test)]
    pub(crate) fn for_test() -> Self {
        Self::of("agent-test-user-key-never-used-as-a-value")
    }
}

impl std::fmt::Debug for UserKeyDigest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("UserKeyDigest(<redacted>)")
    }
}

fn digest_bytes(value: &str) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    <[u8; 32]>::from(Sha256::digest(value.as_bytes()))
}

// ---------------------------------------------------------------------------
// Mint gate
// ---------------------------------------------------------------------------

/// A successfully minted, fully validated agent session key.
pub(crate) struct MintedSession {
    /// The agent key (zeroizing, redacting Debug).
    pub(crate) key: KeyMaterial,
    /// Strictly parsed popeye key id.
    pub(crate) key_id: KeyId,
    /// Expiry as unix seconds (parsed from the RFC 3339 response, bounds-checked).
    pub(crate) key_expires_at_unix: u64,
    /// Revocation guard; the user key lives only inside it.
    pub(crate) guard: AgentKeySession,
    /// Digest of the user key this session was minted from (redacted Debug).
    pub(crate) user_key_digest: UserKeyDigest,
}

impl std::fmt::Debug for MintedSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MintedSession")
            .field("key", &"[REDACTED]")
            .field("key_id", &self.key_id.to_string())
            .field("key_expires_at_unix", &self.key_expires_at_unix)
            .finish_non_exhaustive()
    }
}

fn system_now_unix() -> u64 {
    // A clock before the epoch yields `u64::MAX`, which makes every expiry look
    // "in the past" and so refuses the mint (fail closed).
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(u64::MAX)
}

/// NONO v0.4.1 section 4.4 checks on the identifiers/times of a minted key.
///
/// - `key_id` must strictly parse (lowercase canonical UUID);
/// - `expires_at` must be RFC 3339, converted with checked arithmetic;
/// - the expiry must be after `now` and no later than `now + ttl + 60 s`
///   [ASSUMED A10].
fn validate_minted(
    key_id: &str,
    expires_at: &str,
    now: u64,
    ttl_secs: u64,
) -> Result<(KeyId, u64)> {
    let key_id = KeyId::parse(key_id)
        .map_err(|_| refuse("popeye key_id is not a canonical lowercase UUID"))?;
    let parsed = chrono::DateTime::parse_from_rfc3339(expires_at)
        .map_err(|_| refuse("popeye expires_at is not an RFC 3339 timestamp"))?;
    let expires = u64::try_from(parsed.timestamp())
        .map_err(|_| refuse("popeye expires_at is before the unix epoch"))?;
    if expires <= now {
        return Err(refuse("popeye expires_at is not in the future"));
    }
    let max = now
        .checked_add(ttl_secs)
        .and_then(|v| v.checked_add(EXPIRY_SLACK_SECS))
        .ok_or_else(|| refuse("expiry bound overflow"))?;
    if expires > max {
        return Err(refuse(
            "popeye expires_at is beyond the requested lifetime (+60 s)",
        ));
    }
    Ok((key_id, expires))
}

/// Load the user key (D-08) from an allowed source, reporting failure by
/// scheme only (plan 21, B-IN-10).
///
/// A URI outside [`crate::profile::agent::AGENT_USER_KEY_SCHEMES`] is never
/// loaded at all. A load failure is the fixed text "agent.user_key could not
/// be loaded from its <scheme> source": the keystore error (which names the
/// variable, account or path) is dropped, never propagated or logged.
fn load_user_key(user_key_uri: &str) -> Result<zeroize::Zeroizing<String>> {
    let scheme = crate::profile::agent::user_key_scheme(user_key_uri).ok_or_else(|| {
        refuse("agent.user_key does not use an allowed credential scheme (the value is not shown)")
    })?;
    nono::keystore::load_secret_by_ref(nono::keystore::DEFAULT_SERVICE, user_key_uri).map_err(
        |_| {
            refuse(format!(
                "agent.user_key could not be loaded from its {scheme} source"
            ))
        },
    )
}

/// Production entry: load the user key (D-08), derive the exchange URL (D-09),
/// mint, validate, and install the console control handler.
///
/// `base_url_override` is the HKLM `AgentKeyExchangeUrl` value, read by the
/// caller through [`nono::read_agent_key_exchange_url`].
///
/// # Errors
///
/// A scheme-only `NonoError::LayerAttestationFailed` when the user key cannot
/// be loaded (never the keystore error, which names the source), a
/// `NonoError::PolicyLoadFailed` for a malformed override, otherwise a
/// `NonoError::LayerAttestationFailed` for every mint-time refusal. In all
/// cases no process exists yet and the launch must abort (D-07).
pub(crate) fn mint_agent_session(
    req: &AgentLaunchRequest,
    user_key_uri: &str,
    base_url_override: Option<String>,
) -> Result<MintedSession> {
    let user_key = load_user_key(user_key_uri)?;
    let user_key_digest = UserKeyDigest::of(&user_key);
    let base = exchange_base_url(&req.agent, base_url_override.as_deref())?;
    let client = AgentKeyClient::new(base, user_key).map_err(|e| mint_failed(&e))?;
    let minted = mint_with_client(&Arc::new(client), req, user_key_digest, system_now_unix)?;
    install_ctrl_handler();
    Ok(minted)
}

/// Test seam: `mint_with_client` with a throwaway unrelated user-key digest.
#[cfg(test)]
pub(crate) fn mint_for_test(
    client: &Arc<AgentKeyClient>,
    req: &AgentLaunchRequest,
    now_fn: impl Fn() -> u64,
) -> Result<MintedSession> {
    mint_with_client(client, req, UserKeyDigest::for_test(), now_fn)
}

/// All post-construction mint logic; the seam used by unit tests and the
/// plan 12 end-to-end tests (the stub client is built with `with_extra_root`).
///
/// `client` is shared (`Arc`) because the revoke guard keeps it, and the user
/// key inside it, alive until revocation; `now_fn` is the clock.
///
/// If popeye minted a key that this function then refuses (bad key id or
/// expiry), the key is revoked best-effort before returning the error so a
/// refused session leaves no live key behind.
///
/// # Errors
///
/// `NonoError::LayerAttestationFailed` for every refusal.
pub(crate) fn mint_with_client(
    client: &Arc<AgentKeyClient>,
    req: &AgentLaunchRequest,
    user_key_digest: UserKeyDigest,
    now_fn: impl Fn() -> u64,
) -> Result<MintedSession> {
    let ttl_secs = req.agent.ttl.as_secs();
    let mint_req = MintRequest {
        agent_id: req.agent.agent_id.as_str().to_string(),
        purpose: req.purpose.as_str().to_string(),
        ttl_seconds: ttl_secs,
        direct_gateway: req.agent.inject_on.contains(&ServiceId::Gateway),
    };
    let minted = mint_blocking(client, &mint_req).map_err(|e| mint_failed(&e))?;

    match validate_minted(&minted.key_id, &minted.expires_at, now_fn(), ttl_secs) {
        Ok((key_id, key_expires_at_unix)) => {
            let guard = AgentKeySession::register(Arc::clone(client), key_id);
            Ok(MintedSession {
                key: minted.key,
                key_id,
                key_expires_at_unix,
                guard,
                user_key_digest,
            })
        }
        Err(e) => {
            // Never leave a refused key live. `revoke` itself rejects an
            // unsafe id, so a hostile `key_id` cannot inject a path.
            if !revoke_blocking(client, &minted.key_id) {
                tracing::warn!("agent key refused after mint and best-effort revoke failed");
            }
            Err(e)
        }
    }
}

// ---------------------------------------------------------------------------
// Revoke guard (D-10)
// ---------------------------------------------------------------------------

struct EndTarget {
    session_id: String,
    dir: SessionDir,
}

/// Writes the post-mint `Refused` receipt (chained record and
/// `<sid>.receipt.json` projection) for a session that is ending without one
/// (plan 20, B-WR-05). Supplied by the launch steps so production writes to
/// the machine sink and the tests to their own sink.
///
/// The third argument is the pid of the process that existed when the session
/// was refused after `CreateProcess` (plan 41, R3-B-WR-01): `Some(pid)` makes
/// the record a post-spawn refusal naming that process, `None` is the
/// never-spawned record (`pid == 0`).
pub(crate) type RefusalEmitter = Box<dyn Fn(&str, &SessionDir, Option<u32>) + Send + Sync>;

/// State shared by `finish`, `Drop`, the console control handler and the
/// panic hook.
struct RevokeCtx {
    client: Arc<AgentKeyClient>,
    key_id: KeyId,
    target: Mutex<Option<EndTarget>>,
    /// Set together with `target` by [`AgentKeySession::attach_session`].
    refusal_emitter: Mutex<Option<RefusalEmitter>>,
    /// Set (through [`AgentSessionContext::mark_refused_chained`]) once a
    /// `Refused` record has been chained for this session. The guard emits
    /// its never-spawned refusal only while this is still `false` (plan 30,
    /// R2-B-IN-06). Shared with the session context.
    refused_chained: Arc<AtomicBool>,
    /// Plan 41 (R3-B-WR-01): the pid of the process created for this session
    /// when it was refused after `CreateProcess` (0 = none). Shared with the
    /// session context; the guard's fallback emits a post-spawn `Refused`
    /// record naming this pid instead of a pid-0 "never spawned" record.
    post_spawn_pid: Arc<AtomicU32>,
    /// Plan 126.1-52 (R4-B-WR-04): set by the reconcile when a stale receipt
    /// projection (a `Ran` file after a refusal) survived the bounded removal,
    /// for example because a scanner held it open. The guard then retries the
    /// removal at finish. Shared with the session context.
    projection_stale: Arc<AtomicBool>,
    /// Plan 126.1-66 (R5-C-IN-02): the `Refused` projection bytes the
    /// reconcile could not put in place (the stale receipt projection was
    /// still held, or the write after its removal failed). Set only by the
    /// reconcile, together with `projection_stale`; the guard writes them at
    /// finish once the name is free. Shared with the session context.
    refused_projection: Arc<Mutex<Option<Vec<u8>>>>,
    /// Serialises concurrent triggers so a late caller observes the outcome.
    run_lock: Mutex<()>,
    /// Plan 126.1-84 (R6-C-WR-01): when a console close / logoff / shutdown
    /// event reached the handler (first set wins). Once set, every
    /// revoke-worker wait ends by this + [`CLOSE_EVENT_REVOKE_CAP`] +
    /// [`REVOKE_JOIN_MARGIN`], and the stale-projection retry takes no
    /// further pause.
    close_event_at: OnceLock<Instant>,
    /// Set by the first trigger; later triggers never revoke again.
    done: AtomicBool,
    revoked: AtomicBool,
    /// A DUPLICATE of the session's job handle (JOB_OBJECT_TERMINATE |
    /// JOB_OBJECT_QUERY), stored as a raw value (0 = none) so the console
    /// handler and the panic hook read it without a lock. Owned by this
    /// context and closed exactly once in `Drop`, so a handler racing the
    /// main thread's containment drop never uses a closed or reused handle.
    ///
    /// Because this duplicate stays open, closing the containment's own
    /// handle is NOT the last close of the job object: `KILL_ON_JOB_CLOSE`
    /// fires only once both are closed. The terminate every drain path issues
    /// first is what ends the processes. The duplicate is deliberately not
    /// closed early (the handler reads it lock-free), plan 41 / R3-B-IN-02.
    job: AtomicUsize,
}

impl RevokeCtx {
    /// The duplicated job handle, if one is attached.
    fn job_handle(&self) -> Option<HANDLE> {
        match self.job.load(Ordering::SeqCst) {
            0 => None,
            raw => Some(raw as HANDLE),
        }
    }
}

impl Drop for RevokeCtx {
    fn drop(&mut self) {
        let raw = self.job.swap(0, Ordering::SeqCst);
        if raw != 0 {
            // SAFETY: `raw` is the handle `attach_job` duplicated into this
            // process and stored here; the swap above guarantees it is
            // closed exactly once.
            unsafe {
                CloseHandle(raw as HANDLE);
            }
        }
    }
}

/// Duplicate `job` into the registered session's revoke context (plan 29).
/// `key_id` must match the registered session: an unregistered or different
/// session is refused (fail closed) so a job is never attached to another
/// session's guard.
///
/// # Errors
///
/// `NonoError::LayerAttestationFailed` when no matching session is
/// registered or the duplication fails.
pub(crate) fn attach_job(key_id: KeyId, job: HANDLE) -> Result<()> {
    let ctx = lock(slot()).clone();
    match ctx {
        Some(ctx) if ctx.key_id == key_id => ctx.attach_job_handle(job),
        _ => Err(refuse(
            "no registered agent session to attach the job object to",
        )),
    }
}

impl RevokeCtx {
    fn attach_job_handle(&self, job: HANDLE) -> Result<()> {
        let mut dup: HANDLE = std::ptr::null_mut();
        // SAFETY: `job` is a live job handle owned by the caller's
        // containment; source and target process are this process; `dup` is
        // writable. The duplicate is a new handle owned by this context.
        let ok = unsafe {
            DuplicateHandle(
                GetCurrentProcess(),
                job,
                GetCurrentProcess(),
                &mut dup,
                JOB_OBJECT_TERMINATE | JOB_OBJECT_QUERY,
                0,
                0 as DUPLICATE_HANDLE_OPTIONS,
            )
        };
        if ok == 0 || dup.is_null() {
            return Err(refuse("could not duplicate the job object handle"));
        }
        let old = self.job.swap(dup as usize, Ordering::SeqCst);
        if old != 0 {
            // SAFETY: `old` was a duplicate stored by an earlier attach and
            // is closed exactly once here (the swap removed it).
            unsafe {
                CloseHandle(old as HANDLE);
            }
        }
        Ok(())
    }
}

/// Terminate the registered job and wait, bounded, for it to empty. A no-op
/// when no job is attached. Lock-free and log-free by construction.
fn drain_registered_job(ctx: &RevokeCtx, ops: &impl JobOps, bound: Duration) {
    if let Some(job) = ctx.job_handle() {
        let _ = drain_job(job, bound, ops);
    }
}

static REVOKE_CTX: OnceLock<Mutex<Option<Arc<RevokeCtx>>>> = OnceLock::new();
static HANDLER_INSTALLED: AtomicBool = AtomicBool::new(false);
static PANIC_HOOK: Once = Once::new();

fn slot() -> &'static Mutex<Option<Arc<RevokeCtx>>> {
    REVOKE_CTX.get_or_init(|| Mutex::new(None))
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Non-blocking acquire for the panic path: `None` when another thread (for
/// example the panicking one) holds the lock. A poisoned lock is still taken.
fn try_lock_now<T>(m: &Mutex<T>) -> Option<MutexGuard<'_, T>> {
    match m.try_lock() {
        Ok(guard) => Some(guard),
        Err(TryLockError::Poisoned(p)) => Some(p.into_inner()),
        Err(TryLockError::WouldBlock) => None,
    }
}

/// How the revoke body acquires the per-session locks.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Acquire {
    /// Normal triggers: wait.
    Wait,
    /// The panic hook: never wait; skip the step when the lock is held.
    NoWait,
}

fn acquire<T>(m: &Mutex<T>, how: Acquire) -> Option<MutexGuard<'_, T>> {
    match how {
        Acquire::Wait => Some(lock(m)),
        Acquire::NoWait => try_lock_now(m),
    }
}

/// Revoke at most once and record the outcome. Returns whether the key is
/// revoked (by this or an earlier trigger).
fn run_revoke_once(ctx: &RevokeCtx) -> bool {
    let _serial = lock(&ctx.run_lock);
    revoke_once_serialized(ctx, Acquire::Wait, Verbosity::Normal)
}

/// Whether the revoke body may write through `tracing`. The console handler
/// and the panic hook run when the tracing writer lock may be held by the
/// panicking thread, so they run `Quiet`: errors are recorded only in
/// `.end.json`'s `key_revoked` field.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Verbosity {
    Normal,
    /// No `tracing`; the revoke worker is bounded and its timeout capped.
    Quiet {
        revoke_cap: Duration,
    },
}

/// The body of [`run_revoke_once`]; the caller holds `ctx.run_lock`.
fn revoke_once_serialized(ctx: &RevokeCtx, how: Acquire, verbosity: Verbosity) -> bool {
    let quiet = matches!(verbosity, Verbosity::Quiet { .. });
    if ctx
        .done
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return ctx.revoked.load(Ordering::SeqCst);
    }
    let key_id = ctx.key_id.to_string();
    let revoked = match verbosity {
        Verbosity::Normal => revoke_blocking_bounded(&ctx.client, &key_id, &ctx.close_event_at),
        Verbosity::Quiet { revoke_cap } => {
            revoke_blocking_quiet(&ctx.client, &key_id, revoke_cap, &ctx.close_event_at)
        }
    };
    ctx.revoked.store(revoked, Ordering::SeqCst);
    if !quiet {
        if revoked {
            tracing::debug!("agent key revoked");
        } else {
            tracing::warn!("agent key revoke failed; the key stays valid until its TTL expires");
        }
    }
    let Some(target_guard) = acquire(&ctx.target, how) else {
        return revoked;
    };
    match target_guard.as_ref() {
        Some(target) => {
            // Plan 20 (B-WR-05): a session that ends without a receipt was
            // refused after the mint and before (or without) the gate. Write
            // its `Refused` receipt first. Existence is supervisor-authored:
            // the child cannot create files in the directory (measured, plan
            // 19). No record hold exists here: the hold opens the receipt, so
            // an absent receipt means nothing is held.
            // The panic hook (quiet and no-wait) skips the emitter: it logs
            // through `tracing` on failure, and the hook must not block on
            // the writer lock. The end record below is still written.
            let may_emit = !(quiet && how == Acquire::NoWait);
            let receipt = &target.dir.paths().receipt;
            // Plan 126.1-52 (R4-B-WR-04), plan 126.1-66 (R5-C-WR-01): the
            // reconcile could not remove a stale projection within its
            // bounded retries. Treat it like an absent receipt for the
            // decision, after one more bounded removal of each stale file
            // (the fallback below then writes its projection into the freed
            // name). Never logs on the quiet path.
            let stale = may_emit && ctx.projection_stale.load(Ordering::SeqCst);
            if stale {
                retry_stale_projections(ctx, target, how, quiet);
            }
            if may_emit && (receipt_absent(receipt) || stale) {
                // Plan 30 (R2-B-IN-06): a Refused record already chained for
                // this session (whose projection rewrite then failed) is the
                // record of what happened; a second one would be a duplicate
                // that also claims the process never existed.
                if ctx.refused_chained.load(Ordering::SeqCst) {
                    if !quiet && !stale {
                        tracing::warn!(
                            "a refused record is already chained for this session but its receipt projection is missing; not emitting a second record"
                        );
                    }
                } else if let Some(emitter) = acquire(&ctx.refusal_emitter, how) {
                    if let Some(emit) = emitter.as_ref() {
                        let pid = ctx.post_spawn_pid.load(Ordering::SeqCst);
                        emit(&target.session_id, &target.dir, (pid != 0).then_some(pid));
                    }
                }
            }
            let record = SessionEndRecord {
                schema_version: END_RECORD_SCHEMA_VERSION,
                session_id: target.session_id.clone(),
                key_id: ctx.key_id,
                key_revoked: revoked,
                ended_at_unix: system_now_unix_or_zero(),
            };
            write_end_record(&target.dir, &record, quiet);
        }
        None => {
            if !quiet {
                tracing::warn!("agent end record skipped: no session directory");
            }
        }
    }
    revoked
}

/// Fixed `nono_security` text when a stale projection is still present after
/// the guard's retry at session end (no contents, no path, no file name).
const STALE_AT_FINISH_WARNING: &str = "a stale projection (receipt or agent record) is still \
     present at session end; only a projection that hashes to the chain's last record is valid";

/// Plan 126.1-66 (R5-C-WR-01, R5-C-IN-02): the guard's retry for a session the
/// reconcile marked `projection_stale`.
///
/// * The agent record is always removed through the bounded removal (any
///   agent record after a refusal claims the session ran).
/// * The receipt projection is removed only when it is the stale one: when
///   the reconcile stored `Refused` bytes it could not put in place, or when
///   no `Refused` record is chained (every projection is then a `Ran` file).
///   A chained session with no stored bytes already has its `Refused`
///   projection, which must not be removed.
/// * Once the receipt name is free, the stored `Refused` bytes are written
///   (CREATE_NEW, final DACL) and hash to the chain's last record.
/// * If a stale file is still present, ONE fixed `nono_security` warning is
///   emitted on the normal path; the quiet (console handler) path logs
///   nothing. The panic-hook path never reaches this (`may_emit` is false).
fn retry_stale_projections(ctx: &RevokeCtx, target: &EndTarget, how: Acquire, quiet: bool) {
    let paths = target.dir.paths();
    let stored = acquire(&ctx.refused_projection, how).and_then(|mut cell| cell.take());
    let receipt_is_stale = stored.is_some() || !ctx.refused_chained.load(Ordering::SeqCst);
    // Plan 126.1-84 (R6-C-WR-01): no further pause once a close event runs
    // against the OS deadline, re-read before every pause.
    let abort_sleeps = || ctx.close_event_at.get().is_some();
    let agent_gone = super::launch::remove_stale_projection_bounded(&paths.agent, &abort_sleeps);
    let receipt_gone = !receipt_is_stale
        || super::launch::remove_stale_projection_bounded(&paths.receipt, &abort_sleeps);
    if receipt_is_stale && receipt_gone {
        if let Some(bytes) = stored {
            if target.dir.write_receipt_json(&bytes).is_err() && !quiet {
                tracing::warn!("refused receipt projection could not be written at session end");
            }
        }
    }
    if !(agent_gone && receipt_gone) && !quiet {
        tracing::warn!(target: "nono_security", "{STALE_AT_FINISH_WARNING}");
    }
}

/// Write `<sid>.end.json`. A file of that name that already exists is tamper
/// evidence (the supervisor writes the record exactly once, after the child
/// exits): it is logged on the `nono_security` target, moved aside to
/// `<sid>.end.json.foreign` (never replacing anything), and the genuine
/// record is written (Phase 126.1 plan 19, B-WR-02). Contents are never logged.
fn write_end_record(dir: &SessionDir, record: &SessionEndRecord, quiet: bool) {
    if quiet {
        // No `tracing` on this path (it may run inside the panic hook). A
        // pre-existing record is still moved aside (tamper evidence is the
        // `.foreign` file) and the genuine record written.
        match dir.write_end_json(record) {
            Ok(()) | Err(EndWriteError::Failed(_)) => {}
            Err(EndWriteError::AlreadyExists) => {
                if dir.quarantine_foreign_end().is_ok() {
                    let _ = dir.write_end_json(record);
                }
            }
        }
        return;
    }
    match dir.write_end_json(record) {
        Ok(()) => {}
        Err(EndWriteError::AlreadyExists) => match dir.quarantine_foreign_end() {
            Ok(_) => {
                tracing::error!(
                    target: "nono_security",
                    "agent end record pre-existed: moved aside as tamper evidence"
                );
                if let Err(e) = dir.write_end_json(record) {
                    tracing::error!(
                        target: "nono_security",
                        "genuine agent end record not written after moving a foreign one aside: {e}"
                    );
                }
            }
            Err(e) => {
                tracing::error!(
                    target: "nono_security",
                    "agent end record pre-existed and could not be moved aside; the genuine \
                     record was not written: {e}"
                );
            }
        },
        Err(EndWriteError::Failed(e)) => {
            tracing::warn!("agent end record not written: {e}");
        }
    }
}

/// `true` only when the receipt projection definitely does not exist. Any
/// other answer (it exists, or its state cannot be read) leaves it alone.
fn receipt_absent(path: &Path) -> bool {
    matches!(
        std::fs::symlink_metadata(path),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound
    )
}

fn system_now_unix_or_zero() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Revokes the session key at most once from `finish`, `Drop` or the console
/// control handler.
///
/// `finish` MUST be called before every `std::process::exit`: `Drop` does not
/// run there.
pub(crate) struct AgentKeySession {
    ctx: Arc<RevokeCtx>,
    finished: bool,
}

impl std::fmt::Debug for AgentKeySession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AgentKeySession")
            .field("key_id", &self.ctx.key_id.to_string())
            .field("finished", &self.finished)
            .finish_non_exhaustive()
    }
}

impl AgentKeySession {
    fn register(client: Arc<AgentKeyClient>, key_id: KeyId) -> Self {
        let ctx = Arc::new(RevokeCtx {
            client,
            key_id,
            target: Mutex::new(None),
            refusal_emitter: Mutex::new(None),
            refused_chained: Arc::new(AtomicBool::new(false)),
            post_spawn_pid: Arc::new(AtomicU32::new(0)),
            projection_stale: Arc::new(AtomicBool::new(false)),
            refused_projection: Arc::new(Mutex::new(None)),
            run_lock: Mutex::new(()),
            close_event_at: OnceLock::new(),
            done: AtomicBool::new(false),
            revoked: AtomicBool::new(false),
            job: AtomicUsize::new(0),
        });
        // The previous value (if any) is dropped after the slot lock is
        // released: slot holders never run a destructor under it.
        let previous = lock(slot()).replace(Arc::clone(&ctx));
        drop(previous);
        Self {
            ctx,
            finished: false,
        }
    }

    /// The flag the session context sets once a `Refused` record is chained
    /// (shared, so the guard's finish sees it).
    pub(crate) fn refused_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.ctx.refused_chained)
    }

    /// The cell the session context stores the post-spawn pid in (shared, so
    /// the guard's fallback emitter sees it).
    pub(crate) fn post_spawn_pid_cell(&self) -> Arc<AtomicU32> {
        Arc::clone(&self.ctx.post_spawn_pid)
    }

    /// The flag the session context sets when a stale receipt projection
    /// survived the reconcile (plan 126.1-52; shared, so the guard's finish
    /// sees it).
    pub(crate) fn projection_stale_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.ctx.projection_stale)
    }

    /// The cell the session context stores unwritten `Refused` projection
    /// bytes in (plan 126.1-66; shared, so the guard's finish writes them).
    pub(crate) fn refused_projection_cell(&self) -> Arc<Mutex<Option<Vec<u8>>>> {
        Arc::clone(&self.ctx.refused_projection)
    }

    /// Tell the guard where to write `.end.json`, and how to record a
    /// `Refused` receipt when the session ends without one (plan 20). Until
    /// this is called (a failure before the session directory exists) the
    /// revoke still runs and the end record is skipped with a warning.
    pub(crate) fn attach_session(
        &self,
        session_id: &str,
        dir: SessionDir,
        emitter: RefusalEmitter,
    ) {
        // Old values are dropped after each lock is released (plan 126.1-84:
        // these locks are brief by construction).
        let old_emitter = lock(&self.ctx.refusal_emitter).replace(emitter);
        let old_target = lock(&self.ctx.target).replace(EndTarget {
            session_id: session_id.to_string(),
            dir,
        });
        drop((old_emitter, old_target));
    }

    /// Revoke now (idempotent) and write the end record. Returns whether the
    /// key is revoked; a failed revoke is recorded (`key_revoked: false`) and
    /// never panics or hangs teardown beyond the revoke timeout.
    pub(crate) fn finish(mut self, exit_code: i32) -> bool {
        tracing::debug!(exit_code, "agent session finishing");
        let revoked = run_revoke_once(&self.ctx);
        self.finished = true;
        revoked
    }
}

/// One sample of a job's process list (plan 42 probe; plan 126.1-52,
/// R4-B-IN-04). `truncated` means the list is not complete: the buffer could
/// not hold it (`overflow`), or fewer ids were listed than the job counts as
/// assigned. `overflow` alone is "too many processes" (`ERROR_MORE_DATA`, or
/// more ids listed than the buffer holds), which the probe reads as "too
/// many", never as "none". A sample that is incomplete WITHOUT overflow is a
/// process entering or leaving the job while the kernel enumerated it
/// (measured on the live grandchild probe, plan 126.1-53): the probe skips
/// it rather than counting it either way.
#[cfg(test)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct JobProcessIds {
    pub(crate) ids: Vec<u32>,
    pub(crate) truncated: bool,
    pub(crate) overflow: bool,
}

/// Decode a `JOBOBJECT_BASIC_PROCESS_ID_LIST` the kernel wrote at the start of
/// `buf` (plan 126.1-52, R4-B-IN-04). Pure: no handle, testable over a fake
/// buffer. The id pointer is derived from `buf`'s own base pointer plus
/// `offset_of!(.., ProcessIdList)`, never from the struct's one-element
/// array, and every read is bounded by `buf`'s length. `more_data` is the
/// query's `ERROR_MORE_DATA` result.
#[cfg(test)]
pub(crate) fn job_ids_from_buffer(buf: &[u64], more_data: bool) -> Option<JobProcessIds> {
    use windows_sys::Win32::System::JobObjects::JOBOBJECT_BASIC_PROCESS_ID_LIST;
    let buf_len = std::mem::size_of_val(buf);
    if buf_len < std::mem::size_of::<JOBOBJECT_BASIC_PROCESS_ID_LIST>() {
        return None;
    }
    // SAFETY: `buf` holds at least one whole JOBOBJECT_BASIC_PROCESS_ID_LIST
    // (checked above) and its u64 elements are 8-aligned, which covers the
    // struct's alignment (u32 and usize fields); `read` copies it out, so no
    // reference into `buf` is created. Every bit pattern is a valid value.
    let header = unsafe { std::ptr::read(buf.as_ptr().cast::<JOBOBJECT_BASIC_PROCESS_ID_LIST>()) };
    let offset = std::mem::offset_of!(JOBOBJECT_BASIC_PROCESS_ID_LIST, ProcessIdList);
    let slot = std::mem::size_of::<usize>();
    let capacity = buf_len.checked_sub(offset)? / slot;
    let listed = usize::try_from(header.NumberOfProcessIdsInList).ok()?;
    let assigned = usize::try_from(header.NumberOfAssignedProcesses).ok()?;
    let n = listed.min(capacity);
    let base = buf.as_ptr().cast::<u8>();
    let mut ids = Vec::with_capacity(n);
    for i in 0..n {
        let at = offset.checked_add(i.checked_mul(slot)?)?;
        // SAFETY: `i < capacity`, so `at + slot <= buf_len`: the read stays
        // inside `buf`, through a pointer derived from `buf`'s own base (the
        // whole buffer's provenance). `read_unaligned` has no alignment
        // requirement and every bit pattern is a valid usize.
        let id = unsafe { std::ptr::read_unaligned(base.add(at).cast::<usize>()) };
        ids.push(u32::try_from(id).ok()?);
    }
    let overflow = more_data || listed > capacity;
    Some(JobProcessIds {
        ids,
        truncated: overflow || assigned > n,
        overflow,
    })
}

#[cfg(test)]
impl AgentKeySession {
    /// The ids of the processes currently in the session's job, read through
    /// the revoke context's duplicate handle (plan 42, R3-B-IN-04: the live
    /// probe samples this to see a grandchild alive after the main child
    /// exited). `None` when no job is attached or the query fails for any
    /// reason other than `ERROR_MORE_DATA`, which returns the partial list
    /// flagged `truncated` (plan 126.1-52, R4-B-IN-04).
    pub(crate) fn job_process_ids(&self) -> Option<JobProcessIds> {
        use windows_sys::Win32::Foundation::{GetLastError, ERROR_MORE_DATA};
        use windows_sys::Win32::System::JobObjects::{
            JobObjectBasicProcessIdList, QueryInformationJobObject,
        };
        const SLOTS: usize = 64;
        let job = self.ctx.job_handle()?;
        // u64 backing keeps the buffer 8-aligned for the struct, whose id list
        // is an array of pointer-sized values.
        let mut buf = [0u64; 2 + SLOTS];
        let len = u32::try_from(std::mem::size_of_val(&buf)).ok()?;
        // SAFETY: `job` is the live duplicate this context owns (closed only
        // when the context drops, which `&self` prevents); `buf` is writable
        // for `len` bytes and aligned for JOBOBJECT_BASIC_PROCESS_ID_LIST; the
        // return-length pointer is optional (null).
        let ok = unsafe {
            QueryInformationJobObject(
                job,
                JobObjectBasicProcessIdList,
                buf.as_mut_ptr().cast(),
                len,
                std::ptr::null_mut(),
            )
        };
        let more_data = if ok == 0 {
            // SAFETY: no preconditions; reads this thread's last-error value
            // set by the failed query just above.
            let code = unsafe { GetLastError() };
            if code != ERROR_MORE_DATA {
                return None;
            }
            true
        } else {
            false
        };
        job_ids_from_buffer(&buf, more_data)
    }
}

impl Drop for AgentKeySession {
    fn drop(&mut self) {
        if !self.finished {
            run_revoke_once(&self.ctx);
        }
        let previous = {
            let mut guard = lock(slot());
            if guard.as_ref().is_some_and(|c| Arc::ptr_eq(c, &self.ctx)) {
                guard.take()
            } else {
                None
            }
        };
        drop(previous);
    }
}

// ---------------------------------------------------------------------------
// Console control handler
// ---------------------------------------------------------------------------

/// What the console handler runs for `ctrl_type`: terminate and drain the
/// registered session's job, then revoke whatever session is registered in
/// `registered` (the process-global slot in production; a private slot in
/// tests, so parallel tests cannot revoke each other's sessions). The whole
/// body, the refusal emitter included, runs under a no-op tracing dispatcher
/// (plan 126.1-42, R3-B-WR-02 / R3-B-IN-03) and uses the bounds
/// [`ctrl_budget`] selects. Returns whether the event is one that tears the
/// session down.
fn ctrl_event_body(
    ctrl_type: u32,
    registered: &Mutex<Option<Arc<RevokeCtx>>>,
    ops: &impl JobOps,
) -> bool {
    let Some(budget) = ctrl_budget(ctrl_type) else {
        return false;
    };
    silenced(|| {
        let ctx = lock(registered).clone();
        let Some(ctx) = ctx else {
            return;
        };
        // Plan 126.1-84 (R6-C-WR-01): record the event BEFORE draining, so
        // a trigger already revoking under `run_lock` shortens its waits.
        let close_at = budget
            .os_deadline
            .then(|| *ctx.close_event_at.get_or_init(Instant::now));
        drain_registered_job(&ctx, ops, budget.drain);
        let serial = match close_at {
            Some(at) => lock_until(
                &ctx.run_lock,
                at.checked_add(CLOSE_HANDLER_LOCK_DEADLINE).unwrap_or(at),
            ),
            // Ctrl+C / Ctrl+Break: no OS deadline, plain wait.
            None => Some(lock(&ctx.run_lock)),
        };
        // Still held at the deadline: the holder set `done` first and is
        // revoking under the close-shortened bounds; returning lets the
        // default handler end the process, as the OS would.
        let Some(_serial) = serial else {
            return;
        };
        revoke_once_serialized(
            &ctx,
            Acquire::Wait,
            Verbosity::Quiet {
                revoke_cap: budget.revoke_cap,
            },
        );
    });
    true
}

/// Acquire `m` by polling every [`CLOSE_HANDLER_LOCK_POLL`] until
/// `deadline` (plan 126.1-84). `None` when it is still held then. A poisoned
/// lock is still taken.
fn lock_until<T>(m: &Mutex<T>, deadline: Instant) -> Option<MutexGuard<'_, T>> {
    loop {
        if let Some(guard) = try_lock_now(m) {
            return Some(guard);
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return None;
        }
        std::thread::sleep(left.min(CLOSE_HANDLER_LOCK_POLL));
    }
}

/// Revokes on console termination events, then returns FALSE so the default
/// (and any other registered) handler still terminates the process.
unsafe extern "system" fn ctrl_handler(ctrl_type: u32) -> BOOL {
    ctrl_event_body(ctrl_type, slot(), &Win32JobOps);
    0
}

/// What the panic hook runs (plan 20, B-WR-07; plan 29; plan 42): terminate
/// and drain the registered session's job (bounded by
/// [`TEARDOWN_DRAIN_BOUND`]), then revoke the session registered in
/// `registered` at most once, WITHOUT waiting on any lock and without
/// `tracing` on any thread (the body runs under a no-op dispatcher, and so
/// does the revoke worker and its runtime). When the slot or the session's
/// revoke serializer is held (possibly by the panicking thread itself) it
/// returns at once, without printing.
fn panic_revoke(registered: &Mutex<Option<Arc<RevokeCtx>>>) {
    panic_revoke_with(registered, &Win32JobOps);
}

fn panic_revoke_with(registered: &Mutex<Option<Arc<RevokeCtx>>>, ops: &impl JobOps) {
    silenced(|| {
        let ctx = match try_lock_now(registered) {
            Some(slot_guard) => slot_guard.clone(),
            None => return,
        };
        let Some(ctx) = ctx else {
            return;
        };
        drain_registered_job(&ctx, ops, FULL_BUDGET.drain);
        let Some(_serial) = try_lock_now(&ctx.run_lock) else {
            return;
        };
        revoke_once_serialized(
            &ctx,
            Acquire::NoWait,
            Verbosity::Quiet {
                revoke_cap: FULL_BUDGET.revoke_cap,
            },
        );
    });
}

/// Chain the panic hook once per process: revoke first, then the previous
/// hook (which prints the panic). Hooks run before a `panic = "abort"` abort.
fn install_panic_hook() {
    PANIC_HOOK.call_once(|| {
        let prev = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            panic_revoke(slot());
            prev(info);
        }));
    });
}

/// Register [`ctrl_handler`] and the panic hook once per process.
fn install_ctrl_handler() {
    install_panic_hook();
    if HANDLER_INSTALLED.swap(true, Ordering::SeqCst) {
        return;
    }
    // SAFETY: `ctrl_handler` is a valid `extern "system"` routine with the
    // PHANDLER_ROUTINE signature; it touches only process-global statics
    // guarded by mutexes/atomics.
    let ok = unsafe { SetConsoleCtrlHandler(Some(ctrl_handler), 1) };
    if ok == 0 {
        HANDLER_INSTALLED.store(false, Ordering::SeqCst);
        tracing::warn!("could not register the agent key console control handler");
    }
}

// ---------------------------------------------------------------------------
// Context carrier
// ---------------------------------------------------------------------------

/// Everything the later launch steps need about an agent session. Never
/// carries the key (nor the user key).
#[derive(Debug, Clone)]
pub(crate) struct AgentSessionContext {
    pub(crate) session_id: String,
    pub(crate) agent_id: AgentId,
    pub(crate) purpose: PurposeId,
    pub(crate) key_id: KeyId,
    pub(crate) key_expires_at_unix: u64,
    pub(crate) injected_on: Vec<ServiceId>,
    pub(crate) direct_gateway: bool,
    pub(crate) profile_version: u32,
    pub(crate) proxy_port: u16,
    /// Session routes the running proxy actually installed
    /// (`ProxyHandle::session_route_count`). Together with a bound
    /// `proxy_port` it is the enforcing-component evidence for the
    /// `AgentKeyInjection` row (Phase 126.1 plan 20, B-IN-06).
    pub(crate) routes_registered: usize,
    pub(crate) paths: SessionPaths,
    /// The per-session directory handle the attestation gate writes the
    /// child-readable projections through (plan 126.1-11).
    pub(crate) dir: SessionDir,
    /// Env var names the child must not inherit (`env://` user-key source).
    pub(crate) denied_env: Vec<String>,
    /// Digest of the user key (redacted Debug). The child environment builder
    /// refuses any value with this digest, under any name (R2-B-CR-03).
    pub(crate) user_key_digest: UserKeyDigest,
    /// Phase 126.1 plan 19 (operator decision): the supervisor's
    /// delete-excluding handles on the two child-readable records. Set by the
    /// gate after the seal, moved into the supervised child for the child's
    /// lifetime, and released before any reconcile or rewrite. Shared by
    /// clones so every copy of the context sees one hold.
    pub(crate) record_hold: Arc<Mutex<Option<RecordHold>>>,
    /// Plan 30 (R2-B-IN-06): whether a `Refused` record has been chained for
    /// this session. Shared with the revoke guard (see
    /// [`AgentKeySession::refused_flag`]) and by clones of the context.
    refused_chained: Arc<AtomicBool>,
    /// Plan 41 (R3-B-WR-01): pid of the process created for this session when
    /// it was refused after `CreateProcess` (0 = none). Shared with the revoke
    /// guard so its fallback record names the process that existed.
    post_spawn_pid: Arc<AtomicU32>,
    /// Plan 126.1-52 (R4-B-WR-04): a stale receipt projection survived the
    /// reconcile's bounded removal. Shared with the revoke guard (see
    /// [`AgentKeySession::projection_stale_flag`]) and by clones.
    projection_stale: Arc<AtomicBool>,
    /// Plan 126.1-66 (R5-C-IN-02): `Refused` projection bytes the reconcile
    /// could not put in place. Shared with the revoke guard (see
    /// [`AgentKeySession::refused_projection_cell`]) and by clones.
    refused_projection: Arc<Mutex<Option<Vec<u8>>>>,
}

impl AgentSessionContext {
    pub(crate) fn new(
        minted: &MintedSession,
        req: &AgentLaunchRequest,
        session_id: &str,
        proxy_port: u16,
        routes_registered: usize,
        dir: SessionDir,
        denied_env: Vec<String>,
    ) -> Self {
        Self {
            session_id: session_id.to_string(),
            agent_id: req.agent.agent_id,
            purpose: req.purpose,
            key_id: minted.key_id,
            key_expires_at_unix: minted.key_expires_at_unix,
            injected_on: req.agent.inject_on.clone(),
            direct_gateway: req.agent.inject_on.contains(&ServiceId::Gateway),
            profile_version: req.agent.profile_version,
            proxy_port,
            routes_registered,
            paths: dir.paths().clone(),
            dir,
            denied_env,
            user_key_digest: minted.user_key_digest.clone(),
            record_hold: Arc::new(Mutex::new(None)),
            refused_chained: minted.guard.refused_flag(),
            post_spawn_pid: minted.guard.post_spawn_pid_cell(),
            projection_stale: minted.guard.projection_stale_flag(),
            refused_projection: minted.guard.refused_projection_cell(),
        }
    }

    /// Record the pid of the process that was created for this session and
    /// then refused (called by the post-spawn refusal handler before it
    /// reconciles the projections).
    pub(crate) fn set_post_spawn_pid(&self, pid: u32) {
        self.post_spawn_pid.store(pid, Ordering::SeqCst);
    }

    /// Record that a `Refused` record is now in the chain for this session.
    pub(crate) fn mark_refused_chained(&self) {
        self.refused_chained.store(true, Ordering::SeqCst);
    }

    /// Whether a `Refused` record has been chained for this session.
    pub(crate) fn refused_chained(&self) -> bool {
        self.refused_chained.load(Ordering::SeqCst)
    }

    /// Record that a stale receipt projection survived the reconcile's
    /// bounded removal (plan 126.1-52); the guard retries at finish.
    pub(crate) fn mark_projection_stale(&self) {
        self.projection_stale.store(true, Ordering::SeqCst);
    }

    /// Store the `Refused` projection bytes the reconcile could not put in
    /// place (plan 126.1-66); the guard writes them at finish once the stale
    /// projection is gone. Set only by the reconcile.
    pub(crate) fn store_refused_projection(&self, bytes: Vec<u8>) {
        *lock(&self.refused_projection) = Some(bytes);
    }

    /// Store the gate's record hold (replacing, and so releasing, any earlier one).
    pub(crate) fn set_record_hold(&self, hold: RecordHold) {
        *lock(&self.record_hold) = Some(hold);
    }

    /// Move the record hold out (the supervised child takes ownership).
    pub(crate) fn take_record_hold(&self) -> Option<RecordHold> {
        lock(&self.record_hold).take()
    }

    /// Drop the record hold so the supervisor may delete or replace a record.
    /// Dropping only closes the handles; nothing is deleted.
    pub(crate) fn release_record_hold(&self) {
        drop(self.take_record_hold());
    }
}

#[cfg(test)]
impl AgentSessionContext {
    /// Whether the reconcile left a stale projection (plan 126.1-52).
    pub(crate) fn projection_stale(&self) -> bool {
        self.projection_stale.load(Ordering::SeqCst)
    }

    /// The stored `Refused` projection bytes, if any (plan 126.1-66).
    pub(crate) fn stored_refused_projection(&self) -> Option<Vec<u8>> {
        lock(&self.refused_projection).clone()
    }

    /// The post-spawn pid, `None` when no process was created.
    pub(crate) fn post_spawn_pid(&self) -> Option<u32> {
        match self.post_spawn_pid.load(Ordering::SeqCst) {
            0 => None,
            pid => Some(pid),
        }
    }

    /// Deterministic context for gate and env-scrub tests (plan 126.1-11).
    #[allow(clippy::unwrap_used)]
    pub(crate) fn for_test(dir: SessionDir, session_id: &str, denied_env: Vec<String>) -> Self {
        Self {
            session_id: session_id.to_string(),
            agent_id: AgentId::Liam,
            purpose: PurposeId::Servicing,
            key_id: KeyId::parse("0190f3a0-1b2c-7d4e-8f50-0000000000aa").unwrap(),
            key_expires_at_unix: 1_900_000_000,
            injected_on: vec![ServiceId::Gateway],
            direct_gateway: true,
            profile_version: 3,
            proxy_port: 49152,
            // Equals `injected_on.len()`: a fully installed session.
            routes_registered: 1,
            paths: dir.paths().clone(),
            dir,
            denied_env,
            user_key_digest: UserKeyDigest::for_test(),
            record_hold: Arc::new(Mutex::new(None)),
            refused_chained: Arc::new(AtomicBool::new(false)),
            post_spawn_pid: Arc::new(AtomicU32::new(0)),
            projection_stale: Arc::new(AtomicBool::new(false)),
            refused_projection: Arc::new(Mutex::new(None)),
        }
    }

    /// Replace the user-key digest with the digest of `user_key`.
    pub(crate) fn with_user_key(mut self, user_key: &str) -> Self {
        self.user_key_digest = UserKeyDigest::of(user_key);
        self
    }
}

// ---------------------------------------------------------------------------
// Launch orchestration (plan 126.1-10)
// ---------------------------------------------------------------------------

/// The side-effecting steps of an agent launch, behind a seam so the ORDER
/// (validate, directory, mint, proxy) and the fail-closed cleanup are testable
/// without a real console, registry or sink.
pub(crate) trait AgentLaunchSteps {
    /// Create the per-session directory (D-06). No key exists yet.
    fn create_session_dir(&mut self, session_id: &str) -> Result<SessionDir>;
    /// Trade the user key for the session key (D-07/D-08).
    fn mint(&mut self, req: &AgentLaunchRequest) -> Result<MintedSession>;
    /// Start the proxy with the session routes. Consumes the single key.
    fn start_proxy(
        &mut self,
        key: KeyMaterial,
        expires_at_unix: u64,
        user_key_digest: &UserKeyDigest,
        routes: Vec<SessionRouteSpec>,
    ) -> Result<ActiveProxyRuntime>;
    /// Write the pre-spawn `Refused` receipt after a refused mint (best effort).
    fn emit_refusal(&mut self, session_id: &str, dir: Option<&SessionDir>);
    /// The emitter the revoke guard uses for a session refused after the
    /// mint and before any receipt existed (plan 20, B-WR-05).
    fn refusal_emitter(&self) -> RefusalEmitter;
}

/// Everything `execute_sandboxed` needs once the agent steps succeeded.
pub(crate) struct PreparedAgentLaunch {
    /// Key-free carrier placed on `ExecConfig::agent_session`.
    pub(crate) context: AgentSessionContext,
    /// Revocation guard; MUST be `finish`ed before every `process::exit`.
    pub(crate) guard: AgentKeySession,
    /// The running session proxy (its env already carries the service URLs).
    pub(crate) proxy: ActiveProxyRuntime,
    /// `NONO_RECEIPT_PATH` / `NONO_AGENT_RECORD_PATH` for the child (D-06).
    pub(crate) record_env: Vec<(String, String)>,
}

/// The routes to register: exactly the `inject_on` services (D-01).
fn session_routes(agent: &ValidatedAgent) -> Result<Vec<SessionRouteSpec>> {
    agent
        .inject_on
        .iter()
        .map(|service| {
            let fqdn = agent
                .services
                .get(service)
                .ok_or_else(|| refuse("an inject_on service has no services entry"))?;
            Ok(SessionRouteSpec {
                service: *service,
                fqdn: fqdn.clone(),
            })
        })
        .collect()
}

/// Run the agent launch steps in the only safe order (T-126.1-45):
///
/// 1. validate the injection FQDNs against the FINAL allowlist (no I/O);
/// 2. create the per-session directory (no key exists yet);
/// 3. mint (the proxy needs the key at construction, so this precedes it);
///    a refusal writes the `Refused` receipt and returns, no proxy ever binds;
/// 4. arm the guard with the session directory (a failure from here on drops
///    the guard, which writes the `Refused` receipt when none exists yet,
///    revokes the key and writes `.end.json`);
/// 5. start the proxy with the session routes;
/// 6. derive the child env and the context from the proxy's ACTUAL port.
///
/// The console control handler is installed by `mint_agent_session` at mint
/// success (earlier than step 5, so strictly safer than arming after the proxy).
///
/// # Errors
///
/// Any step's error; in every case no process exists yet.
pub(crate) fn prepare_agent_launch(
    steps: &mut impl AgentLaunchSteps,
    req: &AgentLaunchRequest,
    session_id: &str,
    allowed_hosts: &[String],
) -> Result<PreparedAgentLaunch> {
    crate::profile::agent::validate_inject_allowlist(&req.agent, allowed_hosts)?;
    let routes = session_routes(&req.agent)?;

    let dir = steps.create_session_dir(session_id)?;

    let minted = match steps.mint(req) {
        Ok(minted) => minted,
        Err(e) => {
            steps.emit_refusal(session_id, Some(&dir));
            return Err(e);
        }
    };
    // From here on `guard` revokes on any early return, and records the
    // post-mint `Refused` receipt when no receipt exists by then (B-WR-05).
    minted
        .guard
        .attach_session(session_id, dir.clone(), steps.refusal_emitter());

    let paths = dir.paths().clone();
    let denied_env = denied_env_for(&req.agent.user_key);
    let key_id = minted.key_id;
    let expires = minted.key_expires_at_unix;
    let MintedSession {
        key,
        guard,
        user_key_digest,
        ..
    } = minted;

    let refused_chained = guard.refused_flag();
    let post_spawn_pid = guard.post_spawn_pid_cell();
    let projection_stale = guard.projection_stale_flag();
    let refused_projection = guard.refused_projection_cell();
    let proxy = steps.start_proxy(key, expires, &user_key_digest, routes)?;
    let (port, routes_registered) = proxy
        .handle
        .as_ref()
        .map(|h| (h.port, h.session_route_count()))
        .ok_or_else(|| refuse("the session proxy did not start"))?;

    let mut record_env = Vec::with_capacity(2);
    for (name, value) in paths.env_pairs() {
        let value = value
            .to_str()
            .ok_or_else(|| refuse("session record path is not valid UTF-8"))?;
        record_env.push((name.to_string(), child_visible_path(value)));
    }

    let context = AgentSessionContext {
        session_id: session_id.to_string(),
        agent_id: req.agent.agent_id,
        purpose: req.purpose,
        key_id,
        key_expires_at_unix: expires,
        injected_on: req.agent.inject_on.clone(),
        direct_gateway: req.agent.inject_on.contains(&ServiceId::Gateway),
        profile_version: req.agent.profile_version,
        proxy_port: port,
        routes_registered,
        paths,
        dir,
        denied_env,
        user_key_digest,
        record_hold: Arc::new(Mutex::new(None)),
        refused_chained,
        post_spawn_pid,
        projection_stale,
        refused_projection,
    };
    Ok(PreparedAgentLaunch {
        context,
        guard,
        proxy,
        record_env,
    })
}

/// Windows `MAX_PATH` in UTF-16 units, including the terminating NUL.
const MAX_PATH_UNITS: usize = 260;

/// The form of a session record path handed to the child (B-IN-04).
///
/// `fs::canonicalize` yields the verbatim form `\\?\C:\ProgramData\...`, which
/// some consumers mishandle. A plain disk path (`\\?\X:\...`, not `\\?\UNC\...`
/// and not a volume-GUID path) shorter than `MAX_PATH` is handed over as
/// `C:\ProgramData\...`; anything else stays verbatim, because stripping the
/// prefix from a long path would make it unusable. Only the child's copy
/// changes: the supervisor keeps using the canonical path.
pub(crate) fn child_visible_path(path: &str) -> String {
    let plain = crate::child_env::strip_verbatim(path);
    let is_drive_path = {
        let b = plain.as_bytes();
        b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'\\'
    };
    if plain.len() != path.len() && is_drive_path && plain.encode_utf16().count() < MAX_PATH_UNITS {
        plain.to_string()
    } else {
        path.to_string()
    }
}

/// Production steps: real sink directory, real mint (HKLM override honoured),
/// session proxy started through the capability revalidation path (D-03).
pub(crate) struct ProductionSteps<'a> {
    pub(crate) caps: &'a mut crate::validated_caps::ValidatedCaps,
    pub(crate) network: &'a crate::launch_runtime::NetworkIntent,
}

/// Start the session proxy under capability revalidation (shared by the
/// production steps and the tests).
pub(crate) fn start_session_proxy(
    caps: &mut crate::validated_caps::ValidatedCaps,
    network: &crate::launch_runtime::NetworkIntent,
    key: KeyMaterial,
    expires_at_unix: u64,
    user_key_digest: &UserKeyDigest,
    routes: Vec<SessionRouteSpec>,
) -> Result<ActiveProxyRuntime> {
    let mut slot = None;
    caps.revalidate_in_place(|c| {
        slot = Some(crate::proxy_runtime::start_proxy_runtime_with_session(
            network,
            c,
            key,
            expires_at_unix,
            user_key_digest.as_bytes(),
            routes,
        )?);
        Ok(())
    })?;
    slot.ok_or_else(|| {
        NonoError::SandboxInit("session proxy start did not produce a result".to_string())
    })
}

/// Provision the receipt sink, then create the session directory inside it
/// (plan 20, B-WR-03). On a fresh host the sink does not exist yet and
/// `SessionDir::create_in` would fail to canonicalize it; the guarded sink
/// setup is the only code that creates it. An `ensure` error aborts before
/// `create` runs.
///
/// # Errors
///
/// The `ensure` or the `create` error.
pub(crate) fn provision_then_create<T>(
    sink_dir: &Path,
    session_id: &str,
    ensure: impl FnOnce(&Path) -> Result<()>,
    create: impl FnOnce(&Path, &str) -> Result<T>,
) -> Result<T> {
    ensure(sink_dir)?;
    create(sink_dir, session_id)
}

impl AgentLaunchSteps for ProductionSteps<'_> {
    fn create_session_dir(&mut self, session_id: &str) -> Result<SessionDir> {
        provision_then_create(
            &crate::receipt_sink::resolve_sink_dir()?,
            session_id,
            // Plan 46 (R4-B-CR-01): an agent session requires a HARDENED
            // sink; a legacy or unreadable one is refused before the mint.
            crate::agent_session_files::ensure_hardened_sink,
            SessionDir::create_in,
        )
    }

    fn mint(&mut self, req: &AgentLaunchRequest) -> Result<MintedSession> {
        // `read_agent_key_exchange_url`, not `read_machine_egress_policy`: the
        // latter returns Ok(None) for override-only policies. An unreadable or
        // malformed value is an error, never "unset".
        let override_url = nono::read_agent_key_exchange_url()?;
        mint_agent_session(req, &req.agent.user_key, override_url)
    }

    fn start_proxy(
        &mut self,
        key: KeyMaterial,
        expires_at_unix: u64,
        user_key_digest: &UserKeyDigest,
        routes: Vec<SessionRouteSpec>,
    ) -> Result<ActiveProxyRuntime> {
        start_session_proxy(
            self.caps,
            self.network,
            key,
            expires_at_unix,
            user_key_digest,
            routes,
        )
    }

    fn emit_refusal(&mut self, session_id: &str, dir: Option<&SessionDir>) {
        super::emit_unspawned_refusal_receipt(session_id, dir);
    }

    fn refusal_emitter(&self) -> RefusalEmitter {
        Box::new(|session_id, dir, pid| {
            super::emit_unspawned_refusal_receipt_after_mint(session_id, Some(dir), pid);
        })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::profile::agent::{validate_agent_config, AgentConfig};
    use nono_proxy::popeye_stub::{PopeyeStub, StubMode, SENTINEL_AGENT_KEY, SENTINEL_USER_KEY};
    use std::collections::BTreeMap;
    use std::sync::mpsc;
    use std::time::Duration;
    use zeroize::Zeroizing;

    /// The stub runs on its own thread + runtime: `mint_with_client` blocks the
    /// calling thread, which would deadlock a stub sharing that thread's runtime.
    struct StubGuard {
        stub: PopeyeStub,
        _stop: mpsc::Sender<()>,
    }

    impl std::ops::Deref for StubGuard {
        type Target = PopeyeStub;
        fn deref(&self) -> &PopeyeStub {
            &self.stub
        }
    }

    fn spawn_stub(mode: StubMode) -> StubGuard {
        let (tx, rx) = mpsc::channel();
        let (stop_tx, stop_rx) = mpsc::channel::<()>();
        std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            rt.block_on(async move {
                let s = PopeyeStub::spawn(mode).await;
                tx.send(s).unwrap();
                while matches!(stop_rx.try_recv(), Err(mpsc::TryRecvError::Empty)) {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            });
        });
        StubGuard {
            stub: rx.recv().unwrap(),
            _stop: stop_tx,
        }
    }

    fn client_for(stub: &PopeyeStub) -> Arc<AgentKeyClient> {
        Arc::new(
            AgentKeyClient::new(
                stub.base_url.clone(),
                Zeroizing::new(SENTINEL_USER_KEY.to_string()),
            )
            .unwrap()
            .with_extra_root(stub.cert_der.clone())
            .with_timeouts(Duration::from_millis(1500), Duration::from_millis(1500)),
        )
    }

    fn launch_req(ttl: u64, inject: &[&str]) -> AgentLaunchRequest {
        let cfg = AgentConfig {
            agent_id: "liam".into(),
            purpose_source: "launch_arg".into(),
            key_ttl_seconds: ttl,
            inject_on: inject.iter().map(|s| s.to_string()).collect(),
            services: BTreeMap::from([
                ("gateway".to_string(), "gateway.example.com".to_string()),
                ("hometown".to_string(), "hometown.example.com".to_string()),
            ]),
            user_key: "env://NONO_TEST_AGENT_USER_KEY_126_1".into(),
            profile_version: 1,
        };
        AgentLaunchRequest::new(validate_agent_config(&cfg).unwrap(), "servicing").unwrap()
    }

    fn real_now() -> u64 {
        system_now_unix()
    }

    /// Run a refusal scenario: the mint must fail, exactly one exchange must
    /// have reached the stub, and the user key may appear only in
    /// Authorization headers.
    fn assert_refused(mode: StubMode) -> NonoError {
        let stub = spawn_stub(mode);
        let client = client_for(&stub);
        let err = mint_for_test(&client, &launch_req(3600, &["hometown"]), real_now)
            .map(|_| ())
            .unwrap_err();
        assert_eq!(stub.exchange_calls(), 1, "exactly one exchange attempt");
        assert_eq!(
            stub.revoke_calls(),
            0,
            "client-level refusal has no key to revoke"
        );
        assert_eq!(
            stub.recorded_requests().len(),
            1,
            "no request after the refused exchange"
        );
        assert!(
            matches!(err, NonoError::LayerAttestationFailed { .. }),
            "{err:?}"
        );
        assert!(!err.to_string().contains(SENTINEL_USER_KEY));
        err
    }

    #[test]
    fn agent_refusal_happy_path_parses_key_id_and_expiry() {
        let stub = spawn_stub(StubMode::Normal);
        let client = client_for(&stub);
        let before = real_now();
        let minted = mint_for_test(&client, &launch_req(3600, &["hometown"]), real_now).unwrap();
        assert!(minted.key_expires_at_unix > before);
        assert!(minted.key_expires_at_unix <= before + 3600 + EXPIRY_SLACK_SECS + 5);
        assert_eq!(
            minted.key_id.to_string(),
            "0190f3a0-1b2c-7d4e-8f50-000000000001"
        );
        let dbg = format!("{minted:?}");
        assert!(!dbg.contains("nono-test-agent-key"), "{dbg}");
        let reqs = stub.recorded_requests();
        assert_eq!(reqs.len(), 1);
        assert_eq!(reqs[0].authorization, format!("Bearer {SENTINEL_USER_KEY}"));
        assert_eq!(reqs[0].body["agent_id"], "liam");
        assert_eq!(reqs[0].body["purpose"], "servicing");
        assert_eq!(reqs[0].body["ttl_seconds"], 3600);
        // Drop of the guard revokes (cleanup).
        drop(minted);
        assert_eq!(stub.revoke_calls(), 1);
    }

    #[test]
    fn agent_refusal_direct_gateway_follows_inject_on() {
        let stub = spawn_stub(StubMode::Normal);
        let client = client_for(&stub);
        let m1 = mint_for_test(&client, &launch_req(3600, &["hometown"]), real_now).unwrap();
        let m2 = mint_for_test(
            &client,
            &launch_req(3600, &["gateway", "hometown"]),
            real_now,
        )
        .unwrap();
        let reqs = stub.recorded_requests();
        assert_eq!(reqs[0].body["direct_gateway"], false);
        assert_eq!(reqs[1].body["direct_gateway"], true);
        drop((m1, m2));
    }

    #[test]
    fn agent_refusal_http_500() {
        assert_refused(StubMode::Http500);
    }

    #[test]
    fn agent_refusal_redirect_never_followed() {
        assert_refused(StubMode::Redirect);
    }

    #[test]
    fn agent_refusal_timeout() {
        let stub = spawn_stub(StubMode::Timeout);
        let client = Arc::new(
            AgentKeyClient::new(
                stub.base_url.clone(),
                Zeroizing::new(SENTINEL_USER_KEY.to_string()),
            )
            .unwrap()
            .with_extra_root(stub.cert_der.clone())
            .with_timeouts(Duration::from_millis(300), Duration::from_millis(300)),
        );
        let err = mint_for_test(&client, &launch_req(3600, &["hometown"]), real_now)
            .map(|_| ())
            .unwrap_err();
        assert!(matches!(err, NonoError::LayerAttestationFailed { .. }));
        assert_eq!(stub.revoke_calls(), 0);
    }

    #[test]
    fn agent_refusal_user_type_key() {
        assert_refused(StubMode::UserTypeKey);
    }

    #[test]
    fn agent_refusal_mismatched_agent_id() {
        assert_refused(StubMode::MismatchedAgentId);
    }

    #[test]
    fn agent_refusal_mismatched_purpose() {
        assert_refused(StubMode::MismatchedPurpose);
    }

    #[test]
    fn agent_refusal_empty_on_behalf_of() {
        assert_refused(StubMode::EmptyOnBehalfOf);
    }

    #[test]
    fn agent_refusal_agent_on_behalf_of() {
        assert_refused(StubMode::AgentOnBehalfOf);
    }

    #[test]
    fn agent_refusal_key_id_uppercase() {
        let e = validate_minted(
            "0190F3A0-1B2C-7D4E-8F50-000000000001",
            "2099-01-01T00:00:00Z",
            1,
            u64::MAX / 2,
        )
        .unwrap_err();
        assert!(e.to_string().contains("key_id"), "{e}");
    }

    #[test]
    fn agent_refusal_key_id_short() {
        assert!(validate_minted("0190f3a0", "2099-01-01T00:00:00Z", 1, u64::MAX / 2).is_err());
        assert!(validate_minted("", "2099-01-01T00:00:00Z", 1, u64::MAX / 2).is_err());
    }

    #[test]
    fn agent_refusal_expires_at_unparsable() {
        for bad in ["", "tomorrow", "2099-13-45T00:00:00Z", "1700000000"] {
            assert!(
                validate_minted("0190f3a0-1b2c-7d4e-8f50-000000000001", bad, 1, 3600).is_err(),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn agent_refusal_expires_at_in_the_past_and_key_is_revoked() {
        let stub = spawn_stub(StubMode::Normal);
        let client = client_for(&stub);
        // Clock two hours ahead: the stub's now+3600 expiry is already past.
        let err = mint_for_test(&client, &launch_req(3600, &["hometown"]), || {
            real_now() + 7200
        })
        .map(|_| ())
        .unwrap_err();
        assert!(err.to_string().contains("not in the future"), "{err}");
        assert_eq!(
            stub.revoke_calls(),
            1,
            "a refused-but-minted key is revoked"
        );
    }

    #[test]
    fn agent_refusal_expires_at_beyond_requested_ttl() {
        let stub = spawn_stub(StubMode::Normal);
        let client = client_for(&stub);
        // ttl 60 s => bound now+120 s; the stub answers now+3600.
        let err = mint_for_test(&client, &launch_req(60, &["hometown"]), real_now)
            .map(|_| ())
            .unwrap_err();
        assert!(
            err.to_string().contains("beyond the requested lifetime"),
            "{err}"
        );
        assert_eq!(stub.revoke_calls(), 1);
    }

    #[test]
    fn agent_refusal_expiry_bound_is_exact() {
        let k = "0190f3a0-1b2c-7d4e-8f50-000000000001";
        // 2001-09-09T01:46:40Z == 1_000_000_000.
        assert!(
            validate_minted(k, "2001-09-09T01:46:40Z", 1_000_000_000 - 3600 - 60, 3600).is_ok()
        );
        assert!(
            validate_minted(k, "2001-09-09T01:46:40Z", 1_000_000_000 - 3600 - 59, 3600).is_ok()
        );
        assert!(
            validate_minted(k, "2001-09-09T01:46:40Z", 1_000_000_000 - 3600 - 61, 3600).is_err()
        );
        assert!(validate_minted(k, "2001-09-09T01:46:40Z", 1_000_000_000, 3600).is_err());
        // Overflow of the bound is a refusal, not a wrap.
        assert!(validate_minted(k, "2001-09-09T01:46:40Z", u64::MAX - 1, 3600).is_err());
    }

    #[test]
    fn agent_refusal_missing_user_key_never_contacts_popeye() {
        let stub = spawn_stub(StubMode::Normal);
        let var = "NONO_TEST_AGENT_USER_KEY_126_1_MISSING";
        assert!(std::env::var_os(var).is_none());
        let mut req = launch_req(3600, &["hometown"]);
        req.agent.user_key = format!("env://{var}");
        let err = mint_agent_session(
            &req,
            &req.agent.user_key.clone(),
            Some(stub.base_url.clone()),
        )
        .map(|_| ())
        .unwrap_err();
        assert!(!err.to_string().is_empty());
        assert_eq!(stub.exchange_calls(), 0);
        assert!(stub.recorded_requests().is_empty());
    }

    /// Plan 21 (B-IN-10): a user-key load failure names the scheme only.
    #[test]
    fn agent_refusal_user_key_message_is_scheme_only() {
        let stub = spawn_stub(StubMode::Normal);
        let var = "NONO_TEST_ABSENT_7f3a";
        assert!(std::env::var_os(var).is_none());
        let mut req = launch_req(3600, &["hometown"]);
        req.agent.user_key = format!("env://{var}");
        let err = mint_agent_session(
            &req,
            &req.agent.user_key.clone(),
            Some(stub.base_url.clone()),
        )
        .map(|_| ())
        .unwrap_err();
        match &err {
            NonoError::LayerAttestationFailed { layer, reason } => {
                assert_eq!(layer, "AgentKeyInjection");
                assert_eq!(
                    reason,
                    "agent.user_key could not be loaded from its env:// source"
                );
            }
            other => panic!("expected the scheme-only refusal, got {other:?}"),
        }
        assert!(!err.to_string().contains(var), "{err}");
        assert!(!format!("{err:?}").contains(var), "{err:?}");

        // A scheme outside AGENT_USER_KEY_SCHEMES is never loaded and its
        // body is never shown (keyring:// is excluded by measurement).
        for uri in [
            "keyring://nono-test-126.1/absent-account-7f3a",
            "sk-live-PASTED-KEY-7f3a",
        ] {
            let err = mint_agent_session(&req, uri, Some(stub.base_url.clone()))
                .map(|_| ())
                .unwrap_err();
            let shown = format!("{err} {err:?}");
            assert!(shown.contains("agent.user_key"), "{shown}");
            assert!(!shown.contains("7f3a"), "{uri:?}: {shown}");
        }
        assert_eq!(stub.exchange_calls(), 0);
    }

    #[test]
    fn agent_refusal_malformed_override_never_contacts_popeye() {
        for bad in [
            "http://x.example",
            "https://u:p@x.example",
            "https:///x",
            "",
        ] {
            let req = launch_req(3600, &["hometown"]);
            assert!(exchange_base_url(&req.agent, Some(bad)).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn agent_refusal_exchange_base_url_derivation() {
        let req = launch_req(3600, &["hometown"]);
        assert_eq!(
            exchange_base_url(&req.agent, None).unwrap(),
            "https://gateway.example.com"
        );
        assert_eq!(
            exchange_base_url(&req.agent, Some("https://popeye.corp.example:8443")).unwrap(),
            "https://popeye.corp.example:8443"
        );
    }

    #[test]
    fn agent_refusal_env_user_key_name_is_denied_to_child() {
        assert_eq!(
            denied_env_for("env://MY_USER_KEY"),
            vec!["MY_USER_KEY".to_string()]
        );
        assert!(denied_env_for("keyring://nono/user-key").is_empty());
        assert!(denied_env_for("op://vault/item/field").is_empty());
    }

    #[test]
    fn agent_refusal_user_key_only_in_authorization_header() {
        let stub = spawn_stub(StubMode::Sentinel);
        let client = client_for(&stub);
        let minted = mint_for_test(&client, &launch_req(3600, &["hometown"]), real_now).unwrap();
        let finished = minted.guard.finish(0);
        assert!(finished);
        for r in stub.recorded_requests() {
            assert!(r.authorization.contains(SENTINEL_USER_KEY));
            assert!(!r.path.contains(SENTINEL_USER_KEY));
            assert!(!r.body.to_string().contains(SENTINEL_USER_KEY));
            assert!(!r.body.to_string().contains(SENTINEL_AGENT_KEY));
        }
        // Exactly the exchange and the revoke, nothing else.
        assert_eq!(stub.recorded_requests().len(), 2);
    }

    // -- Task 2: revoke guard -------------------------------------------------

    const KID: &str = "0190f3a0-1b2c-7d4e-8f50-0000000000aa";

    /// Plan 126.1-52 (R4-B-IN-01): the user-key digest match is right, and
    /// it compares through `constant_time_eq` with no short-circuiting
    /// compare in any spelling (whitespace collapsed, the plan-50 matcher).
    #[test]
    fn user_key_digest_matches_constant_time() {
        let key = "uk-0123456789abcdef0123456789abcdef";
        let digest = UserKeyDigest::of(key);
        assert!(digest.matches(key));
        assert!(!digest.matches("a-different-user-key"));
        assert!(!digest.matches("uk-0123456789abcdef0123456789abcdeg"));
        assert!(!digest.matches(""));

        let src = include_str!("agent_session.rs");
        let start = src
            .find(concat!("pub(crate) fn ", "matches(&self, value: &str)"))
            .unwrap();
        let rest = &src[start..];
        let end = rest
            .find(concat!(
                "
    ", "}", "
"
            ))
            .unwrap();
        let body = &rest[..end];
        assert!(collapse_ws(body).contains("constant_time_eq("), "{body}");
        let found = short_circuit_forms(body);
        assert!(
            found.is_empty(),
            "short-circuit compare {found:?} in UserKeyDigest::matches: {body}"
        );

        // Non-vacuity: the matcher flags every short-circuiting spelling,
        // the widened ones included (R5-A-IN-03), and not the constant-time call.
        for probe in [
            "candidate[..] == self.0[..]",
            "PartialEq::eq(&d, digest)",
            "<[u8] as PartialEq>::eq(&d[..], &digest[..])",
            "d.starts_with(digest)",
            "d.iter()\n    .position(|b| *b > 0)",
            "matches!(d, x)",
            "d.iter().zip(x).all(|(a, b)| a ^ b == 0)",
        ] {
            let body = format!("{body}\n        {probe}\n");
            assert!(
                !short_circuit_forms(&body).is_empty(),
                "matcher missed {probe:?}"
            );
        }
        // R6-A-IN-03: each new form, appended to the real body, is caught by
        // its OWN entry.
        for (probe, form) in [
            ("a.ends_with(b)", ".ends_with("),
            ("Ord::cmp(&a,&b)", "::cmp("),
            ("PartialOrd::partial_cmp(&a,&b)", "::partial_cmp("),
            ("x.contains(&y)", ".contains("),
            ("a.into_iter().position(|v| v != 0)", ".position("),
        ] {
            let body = format!("{body}\n        {probe}\n");
            let found = short_circuit_forms(&body);
            assert!(
                found.contains(&form),
                "{form:?} not found in {probe:?}: {found:?}"
            );
        }
    }

    /// The short-circuiting compare forms the structural guard forbids. The
    /// proxy's `short_circuit_compare_forms` (credential.rs) forbids the same
    /// list, in the same order; the cross-platform test
    /// `crates/nono-proxy/tests/compare_forms_parity.rs` parses both lists
    /// and asserts they are equal, so keep this one plain string per line.
    ///
    /// R6-A-IN-03 added the UFCS `::cmp(` / `::partial_cmp(`, `.ends_with(`,
    /// `.contains(` and `.position(` reached by any receiver (it subsumes the
    /// old `.iter().position(`). Spelling-only, with a stated residual: the
    /// ordering operators `<`, `>`, `<=` and `>=` between two digests are
    /// NOT listed, because legitimate loop and length comparisons cannot be
    /// told apart from them lexically. The behaviour asserts above (match,
    /// other value, one-character change) are the primary guard.
    const SHORT_CIRCUIT_FORMS: &[&str] = &[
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

    fn collapse_ws(s: &str) -> String {
        s.chars().filter(|c| !c.is_whitespace()).collect()
    }

    /// Forbidden forms found in `body` after every whitespace character is
    /// removed, so a respelling across spaces or lines is still caught.
    fn short_circuit_forms(body: &str) -> Vec<&'static str> {
        let collapsed = collapse_ws(body);
        SHORT_CIRCUIT_FORMS
            .iter()
            .copied()
            .filter(|f| collapsed.contains(f))
            .collect()
    }

    fn guard_for(stub: &PopeyeStub) -> AgentKeySession {
        AgentKeySession::register(client_for(stub), KeyId::parse(KID).unwrap())
    }

    fn noop_emitter() -> RefusalEmitter {
        Box::new(|_, _, _| {})
    }

    /// An emitter that counts its calls and writes a marker receipt, so the
    /// tests can see both "was it called" and "what did it write".
    fn counting_emitter(calls: &Arc<std::sync::atomic::AtomicUsize>) -> RefusalEmitter {
        let calls = Arc::clone(calls);
        Box::new(move |_, dir, _| {
            calls.fetch_add(1, Ordering::SeqCst);
            dir.write_receipt_json(b"{\"refused\":true}").unwrap();
        })
    }

    fn read_end(dir: &SessionDir) -> serde_json::Value {
        let bytes = std::fs::read(&dir.paths().end).unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    #[test]
    fn agent_end_record_finish_revokes_once_and_records() {
        let stub = spawn_stub(StubMode::Normal);
        let sink = tempfile::tempdir().unwrap();
        let dir = SessionDir::create_in(sink.path(), "sess-end-1").unwrap();
        let guard = guard_for(&stub);
        guard.attach_session("sess-end-1", dir.clone(), noop_emitter());
        assert!(guard.finish(7));
        assert_eq!(stub.revoke_calls(), 1);
        let v = read_end(&dir);
        assert_eq!(v["key_revoked"], true);
        assert_eq!(v["key_id"], KID);
        assert_eq!(v["session_id"], "sess-end-1");
        assert!(v["ended_at_unix"].as_u64().unwrap() > 0);
    }

    /// Plan 19 (B-WR-02): a pre-planted `.end.json` is moved aside as tamper
    /// evidence, logged on `nono_security`, and the genuine record is written.
    #[test]
    fn agent_end_record_foreign_end_json_moved_aside() {
        let stub = spawn_stub(StubMode::Normal);
        let sink = tempfile::tempdir().unwrap();
        let dir = SessionDir::create_in(sink.path(), "sess-end-3").unwrap();
        std::fs::write(&dir.paths().end, b"{\"key_revoked\":true,\"forged\":1}").unwrap();
        let guard = guard_for(&stub);
        guard.attach_session("sess-end-3", dir.clone(), noop_emitter());
        let mut revoked = false;
        let logs = crate::test_links::capture_logs(|| revoked = guard.finish(0));
        assert!(revoked);
        assert!(
            logs.contains("nono_security") && logs.contains("pre-existed"),
            "tamper evidence must be logged on nono_security: {logs}"
        );
        let foreign = dir.paths().dir.join("sess-end-3.end.json.foreign");
        assert_eq!(
            std::fs::read(&foreign).unwrap(),
            b"{\"key_revoked\":true,\"forged\":1}",
            "the foreign file is kept as evidence"
        );
        let v = read_end(&dir);
        assert_eq!(v["session_id"], "sess-end-3");
        assert_eq!(v["key_id"], KID);
        assert!(v.get("forged").is_none(), "the genuine record replaced it");
        assert!(nono::dacl_to_sddl(&dir.paths().end)
            .unwrap()
            .starts_with("D:P"));

        // A second foreign file never overwrites the first piece of evidence.
        std::fs::remove_file(&dir.paths().end).unwrap();
        std::fs::write(&dir.paths().end, b"second").unwrap();
        let rec = SessionEndRecord {
            schema_version: END_RECORD_SCHEMA_VERSION,
            session_id: "sess-end-3".to_string(),
            key_id: KeyId::parse(KID).unwrap(),
            key_revoked: false,
            ended_at_unix: 9,
        };
        let logs = crate::test_links::capture_logs(|| write_end_record(&dir, &rec, false));
        assert!(logs.contains("nono_security"), "{logs}");
        assert_eq!(
            std::fs::read(dir.paths().dir.join("sess-end-3.end.json.foreign.1")).unwrap(),
            b"second"
        );
        assert!(std::fs::read(&foreign).unwrap().starts_with(b"{"));
        assert_eq!(read_end(&dir)["ended_at_unix"], 9);
    }

    #[test]
    fn agent_end_record_second_trigger_does_nothing() {
        let stub = spawn_stub(StubMode::Normal);
        let guard = guard_for(&stub);
        let ctx = Arc::clone(&guard.ctx);
        assert!(run_revoke_once(&ctx));
        assert!(run_revoke_once(&ctx), "late trigger observes the outcome");
        assert!(guard.finish(0));
        assert_eq!(stub.revoke_calls(), 1);
    }

    #[test]
    fn agent_end_record_revoke_failure_recorded_false() {
        let stub = spawn_stub(StubMode::RevokeFails);
        let sink = tempfile::tempdir().unwrap();
        let dir = SessionDir::create_in(sink.path(), "sess-end-2").unwrap();
        let guard = guard_for(&stub);
        guard.attach_session("sess-end-2", dir.clone(), noop_emitter());
        assert!(!guard.finish(1), "finish reports the failure, never panics");
        assert_eq!(stub.revoke_calls(), 1);
        assert_eq!(read_end(&dir)["key_revoked"], false);
    }

    #[test]
    fn agent_end_record_drop_revokes_once() {
        let stub = spawn_stub(StubMode::Normal);
        let guard = guard_for(&stub);
        drop(guard);
        assert_eq!(stub.revoke_calls(), 1);
    }

    #[test]
    fn agent_end_record_drop_after_finish_does_not_revoke_again() {
        let stub = spawn_stub(StubMode::Normal);
        let guard = guard_for(&stub);
        guard.finish(0);
        assert_eq!(stub.revoke_calls(), 1);
    }

    #[test]
    fn agent_end_record_concurrent_triggers_revoke_once() {
        let stub = spawn_stub(StubMode::Normal);
        let guard = guard_for(&stub);
        let a = Arc::clone(&guard.ctx);
        let b = Arc::clone(&guard.ctx);
        let t1 = std::thread::spawn(move || run_revoke_once(&a));
        let t2 = std::thread::spawn(move || run_revoke_once(&b));
        assert!(t1.join().unwrap());
        assert!(t2.join().unwrap());
        assert_eq!(stub.revoke_calls(), 1);
        drop(guard);
        assert_eq!(stub.revoke_calls(), 1);
    }

    #[test]
    fn agent_end_record_handler_path_uses_registered_ctx() {
        let stub = spawn_stub(StubMode::Normal);
        let guard = guard_for(&stub);
        // Same function the console handler runs, over a private slot.
        let private_slot = Mutex::new(Some(Arc::clone(&guard.ctx)));
        assert!(ctrl_event_body(CTRL_C_EVENT, &private_slot, &Win32JobOps));
        assert_eq!(stub.revoke_calls(), 1);
        guard.finish(0);
        assert_eq!(stub.revoke_calls(), 1);
    }

    #[test]
    fn agent_end_record_without_session_dir_still_revokes() {
        let stub = spawn_stub(StubMode::Normal);
        let guard = guard_for(&stub);
        assert!(guard.finish(0));
        assert_eq!(stub.revoke_calls(), 1);
    }

    #[test]
    fn agent_end_record_forget_skips_revoke_documents_exit_hazard() {
        let stub = spawn_stub(StubMode::Normal);
        let guard = guard_for(&stub);
        // process::exit runs no destructors; mem::forget models that. Only an
        // explicit finish() (or the console handler) revokes on that path.
        std::mem::forget(guard);
        assert_eq!(stub.revoke_calls(), 0);
    }

    #[test]
    fn agent_end_record_debug_never_leaks_keys() {
        let stub = spawn_stub(StubMode::Sentinel);
        let client = client_for(&stub);
        let minted = mint_for_test(&client, &launch_req(3600, &["hometown"]), real_now).unwrap();
        let dbg = format!("{:?} {:?} {:?}", minted, minted.guard, client);
        assert!(!dbg.contains(SENTINEL_AGENT_KEY));
        assert!(!dbg.contains(SENTINEL_USER_KEY));
    }

    #[test]
    fn agent_end_record_no_fallback_to_user_key_in_source() {
        // Plan 126.1-69: the whole file's production code (item-aware,
        // comments removed), not the text above the first `#[cfg(test)]`
        // substring (line ~363, a test-only helper).
        let body = crate::cfg_test_regions::production_code(
            include_str!("agent_session.rs"),
            "agent_session.rs",
        );
        assert!(
            body.contains("impl AgentLaunchSteps for ProductionSteps"),
            "non-vacuity: the production code reaches the launch steps"
        );
        for line in body.lines() {
            let t = line.trim();
            assert!(
                !t.to_ascii_lowercase().contains("fallback"),
                "unexpected fallback code: {t}"
            );
        }
    }

    // -- Plan 126.1-20: guard refusal emission, panic revoke, sink provisioning --

    /// The guard writes the post-mint refusal exactly when no receipt exists,
    /// and never a second one over an existing receipt.
    #[test]
    fn agent_end_record_guard_emits_refusal_only_without_receipt() {
        let stub = spawn_stub(StubMode::Normal);
        let sink = tempfile::tempdir().unwrap();
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));

        let dir = SessionDir::create_in(sink.path(), "sess-emit-1").unwrap();
        let guard = guard_for(&stub);
        guard.attach_session("sess-emit-1", dir.clone(), counting_emitter(&calls));
        assert!(guard.finish(0));
        assert_eq!(calls.load(Ordering::SeqCst), 1, "no receipt: emitted");
        assert!(dir.paths().receipt.exists());
        assert!(dir.paths().end.exists());

        let dir2 = SessionDir::create_in(sink.path(), "sess-emit-2").unwrap();
        dir2.write_receipt_json(b"{\"ran\":true}").unwrap();
        let guard2 = guard_for(&stub);
        guard2.attach_session("sess-emit-2", dir2.clone(), counting_emitter(&calls));
        assert!(guard2.finish(0));
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "a receipt exists: not emitted"
        );
        assert_eq!(
            std::fs::read(&dir2.paths().receipt).unwrap(),
            b"{\"ran\":true}"
        );
    }

    /// Plan 41 (R3-B-WR-01): the guard's fallback passes the post-spawn pid
    /// the session recorded to the emitter (`None` when no process existed).
    #[test]
    fn agent_refusal_guard_passes_post_spawn_pid() {
        let stub = spawn_stub(StubMode::Normal);
        let sink = tempfile::tempdir().unwrap();
        let seen: Arc<Mutex<Vec<Option<u32>>>> = Arc::default();
        let recorder = |seen: &Arc<Mutex<Vec<Option<u32>>>>| -> RefusalEmitter {
            let seen = Arc::clone(seen);
            Box::new(move |_, dir, pid| {
                seen.lock().unwrap().push(pid);
                dir.write_receipt_json(b"{\"refused\":true}").unwrap();
            })
        };

        let dir = SessionDir::create_in(sink.path(), "sess-pid-1").unwrap();
        let guard = guard_for(&stub);
        guard.post_spawn_pid_cell().store(4242, Ordering::SeqCst);
        guard.attach_session("sess-pid-1", dir.clone(), recorder(&seen));
        assert!(guard.finish(0));
        assert!(dir.paths().end.exists(), "the end record is still written");

        let dir2 = SessionDir::create_in(sink.path(), "sess-pid-2").unwrap();
        let guard2 = guard_for(&stub);
        guard2.attach_session("sess-pid-2", dir2.clone(), recorder(&seen));
        assert!(guard2.finish(0));
        assert_eq!(*seen.lock().unwrap(), vec![Some(4242), None]);
    }

    /// Run `f` on a worker and wait at most 5 s: a blocking lock in the panic
    /// path would hang the hook (and so the abort) forever.
    fn within_5s(f: impl FnOnce() + Send + 'static) {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            f();
            let _ = tx.send(());
        });
        assert!(
            rx.recv_timeout(Duration::from_secs(5)).is_ok(),
            "panic_revoke blocked on a held lock"
        );
    }

    #[test]
    fn agent_panic_hook_revokes_registered_session() {
        let stub = spawn_stub(StubMode::Normal);
        let guard = guard_for(&stub);
        let private_slot = Arc::new(Mutex::new(Some(Arc::clone(&guard.ctx))));

        // The slot is held (e.g. by the panicking thread): return, no revoke.
        {
            let held = lock(&private_slot);
            let s = Arc::clone(&private_slot);
            within_5s(move || panic_revoke(&s));
            drop(held);
        }
        assert_eq!(stub.revoke_calls(), 0, "held slot: nothing revoked");

        // The session's revoke serializer is held: return, no revoke.
        {
            let held = lock(&guard.ctx.run_lock);
            let s = Arc::clone(&private_slot);
            within_5s(move || panic_revoke(&s));
            drop(held);
        }
        assert_eq!(stub.revoke_calls(), 0, "held run_lock: nothing revoked");

        // Free locks: the hook body revokes exactly once.
        panic_revoke(&private_slot);
        assert_eq!(stub.revoke_calls(), 1);
        panic_revoke(&private_slot);
        assert_eq!(
            stub.revoke_calls(),
            1,
            "a second invocation does not revoke"
        );
        assert!(guard.finish(0), "later triggers observe the outcome");
        assert_eq!(stub.revoke_calls(), 1);

        // An empty slot is a no-op.
        panic_revoke(&Mutex::new(None));
    }

    // -- Plan 126.1-29: job drain before revoke (R2-B-CR-02, R2-B-IN-04) -----

    /// Records the order of the job operations and, at every poll, whether
    /// the key was already revoked or the end record already written.
    struct OrderOps {
        log: std::cell::RefCell<Vec<String>>,
        stub: Arc<StubGuard>,
        end_path: std::path::PathBuf,
    }

    impl JobOps for OrderOps {
        fn terminate(&self, _job: HANDLE) -> bool {
            self.log.borrow_mut().push("terminate".to_string());
            true
        }
        fn active_processes(&self, _job: HANDLE) -> Option<u32> {
            let early = self.stub.revoke_calls() != 0 || self.end_path.exists();
            self.log
                .borrow_mut()
                .push(format!("drain(revoked_or_ended_early={early})"));
            Some(0)
        }
        fn close(&self, _job: HANDLE) {}
    }

    fn order_fixture(sid: &str) -> (Arc<StubGuard>, AgentKeySession, SessionDir, OrderOps) {
        let stub = Arc::new(spawn_stub(StubMode::Normal));
        let sink = Box::leak(Box::new(tempfile::tempdir().unwrap()));
        let dir = SessionDir::create_in(sink.path(), sid).unwrap();
        let guard = guard_for(&stub);
        guard.attach_session(sid, dir.clone(), noop_emitter());
        // A fake, never-closed job value: the context must not own it.
        guard.ctx.job.store(0x1000, Ordering::SeqCst);
        let ops = OrderOps {
            log: std::cell::RefCell::new(Vec::new()),
            stub: Arc::clone(&stub),
            end_path: dir.paths().end.clone(),
        };
        (stub, guard, dir, ops)
    }

    fn assert_order(ops: &OrderOps, stub: &StubGuard, dir: &SessionDir) {
        assert_eq!(
            *ops.log.borrow(),
            vec![
                "terminate".to_string(),
                "drain(revoked_or_ended_early=false)".to_string()
            ],
            "the job is terminated and observed empty BEFORE revoke / end record"
        );
        assert_eq!(stub.revoke_calls(), 1, "then the key is revoked");
        assert!(dir.paths().end.exists(), "then the end record is written");
    }

    #[test]
    fn agent_hold_job_ctrl_terminates_first() {
        let (stub, guard, dir, ops) = order_fixture("sess-ctrl-1");
        let slot = Mutex::new(Some(Arc::clone(&guard.ctx)));
        ctrl_event_body(CTRL_C_EVENT, &slot, &ops);
        assert_order(&ops, &stub, &dir);
        guard.ctx.job.store(0, Ordering::SeqCst);
    }

    #[test]
    fn agent_hold_job_panic_hook_terminates_first() {
        let (stub, guard, dir, ops) = order_fixture("sess-panic-1");
        let slot = Mutex::new(Some(Arc::clone(&guard.ctx)));
        panic_revoke_with(&slot, &ops);
        assert_order(&ops, &stub, &dir);
        guard.ctx.job.store(0, Ordering::SeqCst);
    }

    /// A tracing writer whose every write blocks on a lock the test holds.
    #[derive(Clone)]
    struct BlockedWriter(Arc<Mutex<()>>);

    impl std::io::Write for BlockedWriter {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            let _g = self
                .0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for BlockedWriter {
        type Writer = BlockedWriter;
        fn make_writer(&'a self) -> BlockedWriter {
            self.clone()
        }
    }

    /// Env var that marks the isolated child run of a quiet-path scenario.
    const ISOLATED_CHILD_ENV: &str = "NONO_TEST_QUIET_PATH_CHILD";

    /// Run `scenario` in a fresh single-test child process (this test, with the
    /// marker env var). Two reasons, both about `tracing`: it caches callsite
    /// interest process-wide, so a parallel test that hits the same callsite
    /// first can make a "no event reaches the writer" check pass vacuously; and
    /// the scenarios install a GLOBAL subscriber (`set_global_default`, once
    /// per process), which a scoped `with_default` cannot stand in for: that
    /// one only covers the calling thread (plan 126.1-42, R3-B-WR-02).
    fn run_isolated(test_fn: &str, scenario: fn()) {
        if std::env::var_os(ISOLATED_CHILD_ENV).is_some() {
            scenario();
            return;
        }
        let name = format!(
            "{}::{test_fn}",
            module_path!().split_once("::").map_or("", |(_, rest)| rest)
        );
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &name, "--test-threads=1", "--nocapture"])
            .env(ISOLATED_CHILD_ENV, "1")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        let status = loop {
            if let Some(st) = child.try_wait().unwrap() {
                break Some(st);
            }
            if std::time::Instant::now() >= deadline {
                let _ = child.kill();
                break None;
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        assert!(
            status.is_some_and(|s| s.success()),
            "the isolated {test_fn} scenario failed or hung: {status:?}"
        );
    }

    /// Install the process-global subscriber whose every write blocks on
    /// `writer_lock`, so an event on ANY thread (the revoke worker, the tokio
    /// runtime and its blocking pool included) blocks while the test holds it.
    /// Spawns a control thread that emits one event and reports whether it got
    /// through: it must still be blocked at the end of the scenario, which
    /// proves the subscriber really is global and live (non-vacuity).
    fn install_blocking_global_subscriber(writer_lock: &Arc<Mutex<()>>) -> Arc<AtomicBool> {
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .with_writer(BlockedWriter(Arc::clone(writer_lock)))
            .finish();
        tracing::subscriber::set_global_default(subscriber).unwrap();
        let control_done = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&control_done);
        std::thread::spawn(move || {
            tracing::debug!("control event from an unprotected thread");
            flag.store(true, Ordering::SeqCst);
        });
        control_done
    }

    /// The end record's `key_revoked`, read back from disk.
    fn end_key_revoked(dir: &SessionDir) -> bool {
        let v =
            serde_json::from_slice::<serde_json::Value>(&std::fs::read(&dir.paths().end).unwrap())
                .unwrap();
        v["key_revoked"].as_bool().unwrap()
    }

    /// The panic path must not touch the tracing writer on ANY thread: with a
    /// GLOBAL subscriber whose writer is held for the whole call (as the
    /// panicking thread may hold it), the hook body still returns within the
    /// bound, AND the revoke really completed (the stub saw it and `.end.json`
    /// says `key_revoked: true`): a bounded return alone would also pass if the
    /// revoke worker blocked and was abandoned.
    #[test]
    fn agent_hold_job_panic_hook_no_tracing() {
        run_isolated("agent_hold_job_panic_hook_no_tracing", quiet_panic_scenario);
    }

    fn quiet_panic_scenario() {
        let stub = spawn_stub(StubMode::Normal);
        let sink = tempfile::tempdir().unwrap();
        let dir = SessionDir::create_in(sink.path(), "sess-quiet-1").unwrap();
        std::fs::write(&dir.paths().end, b"{\"forged\":1}").unwrap();
        let guard = guard_for(&stub);
        guard.attach_session("sess-quiet-1", dir.clone(), noop_emitter());
        let slot = Arc::new(Mutex::new(Some(Arc::clone(&guard.ctx))));

        let writer_lock = Arc::new(Mutex::new(()));
        let held = lock(&writer_lock);
        let control_done = install_blocking_global_subscriber(&writer_lock);
        let (tx, rx) = mpsc::channel();
        let worker_slot = Arc::clone(&slot);
        std::thread::spawn(move || {
            panic_revoke(&worker_slot);
            let _ = tx.send(());
        });
        // drain (no job: none) + the client's 1.5 s revoke timeout + the join
        // margin + 1 s of slack.
        let bound = Duration::from_millis(1500) + REVOKE_JOIN_MARGIN + Duration::from_secs(1);
        let finished = rx.recv_timeout(bound).is_ok();
        std::thread::sleep(Duration::from_millis(100));
        let control_blocked = !control_done.load(Ordering::SeqCst);
        // Release the writer first so a failing run does not leak a blocked thread.
        drop(held);
        assert!(
            finished,
            "the panic path blocked on the tracing writer lock"
        );
        assert!(
            control_blocked,
            "the global subscriber did not block the control thread"
        );
        assert_eq!(stub.revoke_calls(), 1, "the revoke did not reach the stub");
        assert!(dir
            .paths()
            .dir
            .join("sess-quiet-1.end.json.foreign")
            .exists());
        assert!(
            end_key_revoked(&dir),
            "the end record says the key was not revoked"
        );
        assert!(guard.finish(0));
    }

    /// The console handler path, refusal emitter included, is quiet on every
    /// thread too (R3-B-IN-03): the emitter logs, the receipt is absent, the
    /// global writer is held, and the handler body still returns within the
    /// close-event bound with the key revoked.
    #[test]
    fn agent_hold_job_console_path_quiet() {
        run_isolated("agent_hold_job_console_path_quiet", console_path_scenario);
    }

    fn console_path_scenario() {
        let stub = spawn_stub(StubMode::Normal);
        let sink = tempfile::tempdir().unwrap();
        let dir = SessionDir::create_in(sink.path(), "sess-console-1").unwrap();
        let guard = guard_for(&stub);
        let emitted = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&emitted);
        guard.attach_session(
            "sess-console-1",
            dir.clone(),
            Box::new(move |_, d, _| {
                // The real emitter logs on failure; this one always does.
                tracing::warn!("refusal emitter logging on the console path");
                d.write_receipt_json(b"{\"refused\":true}").unwrap();
                flag.store(true, Ordering::SeqCst);
            }),
        );
        let slot = Arc::new(Mutex::new(Some(Arc::clone(&guard.ctx))));

        let writer_lock = Arc::new(Mutex::new(()));
        let held = lock(&writer_lock);
        let control_done = install_blocking_global_subscriber(&writer_lock);
        let (tx, rx) = mpsc::channel();
        let worker_slot = Arc::clone(&slot);
        std::thread::spawn(move || {
            let handled = ctrl_event_body(CTRL_CLOSE_EVENT, &worker_slot, &Win32JobOps);
            let _ = tx.send(handled);
        });
        let bound = Duration::from_millis(1500) + REVOKE_JOIN_MARGIN + Duration::from_secs(1);
        let handled = rx.recv_timeout(bound);
        std::thread::sleep(Duration::from_millis(100));
        let control_blocked = !control_done.load(Ordering::SeqCst);
        drop(held);
        assert!(
            handled == Ok(true),
            "the console path blocked on the tracing writer lock: {handled:?}"
        );
        assert!(
            control_blocked,
            "the global subscriber did not block the control thread"
        );
        assert!(
            emitted.load(Ordering::SeqCst),
            "the refusal emitter did not run"
        );
        assert!(dir.paths().receipt.exists());
        assert_eq!(stub.revoke_calls(), 1, "the revoke did not reach the stub");
        assert!(
            end_key_revoked(&dir),
            "the end record says the key was not revoked"
        );
        assert!(guard.finish(0));
    }

    /// The wait for the revoke worker is bounded: a worker that ignores every
    /// timeout (an injected blocking revoke) cannot hold the quiet path past
    /// `wait`, and reads as "not revoked". Run on a guard thread so a
    /// regression to an unbounded wait fails here instead of hanging the suite.
    #[test]
    fn agent_hold_job_quiet_worker_bounded() {
        let (done_tx, done_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        std::thread::spawn(move || {
            let start = std::time::Instant::now();
            let stuck = revoke_quiet_bounded(
                move || {
                    // Blocked until the test ends: ignores any timeout.
                    let _ = release_rx.recv();
                    true
                },
                Duration::from_millis(300),
                &OnceLock::new(),
            );
            let elapsed = start.elapsed();
            let ok = revoke_quiet_bounded(|| true, Duration::from_secs(2), &OnceLock::new());
            let panicked = revoke_quiet_bounded(
                || -> bool {
                    // A panicking worker reads as not revoked, at once.
                    std::panic::resume_unwind(Box::new("revoke worker panic"))
                },
                Duration::from_secs(2),
                &OnceLock::new(),
            );
            let _ = done_tx.send((stuck, elapsed, ok, panicked));
        });
        let (stuck, elapsed, ok, panicked) = done_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("the quiet revoke wait is not bounded");
        let _ = release_tx.send(());
        assert!(!stuck, "a stuck worker must read as not revoked");
        assert!(elapsed >= Duration::from_millis(250), "{elapsed:?}");
        assert!(elapsed < Duration::from_secs(3), "{elapsed:?}");
        assert!(ok, "a completed worker is a revoked key");
        assert!(!panicked);
    }

    /// Close, logoff and shutdown use the short bounds, Ctrl-C / Ctrl-Break the
    /// full ones, and the close bounds fit the OS's 5 s deadline.
    #[test]
    fn agent_hold_job_close_event_bounds() {
        for ev in [CTRL_CLOSE_EVENT, CTRL_LOGOFF_EVENT, CTRL_SHUTDOWN_EVENT] {
            let b = ctrl_budget(ev).unwrap();
            assert_eq!(b.drain, CLOSE_EVENT_DRAIN_BOUND, "event {ev}");
            assert_eq!(b.revoke_cap, CLOSE_EVENT_REVOKE_CAP, "event {ev}");
            assert!(
                b.drain + b.revoke_cap + REVOKE_JOIN_MARGIN < Duration::from_secs(5),
                "event {ev} does not fit the OS close deadline"
            );
        }
        for ev in [CTRL_C_EVENT, CTRL_BREAK_EVENT] {
            let b = ctrl_budget(ev).unwrap();
            assert_eq!(b.drain, TEARDOWN_DRAIN_BOUND, "event {ev}");
            assert_eq!(b.revoke_cap, FULL_REVOKE_CAP, "event {ev}");
        }
        assert_eq!(ctrl_budget(0xFFFF), None, "unknown events do not tear down");
        assert!(CLOSE_EVENT_DRAIN_BOUND < TEARDOWN_DRAIN_BOUND);
    }

    /// A job that never empties: the close event gives up after the close
    /// bound (not the 2 s one) and still revokes and writes the end record.
    struct StuckOps(std::cell::Cell<u32>);

    impl JobOps for StuckOps {
        fn terminate(&self, _job: HANDLE) -> bool {
            self.0.set(self.0.get() + 1);
            true
        }
        fn active_processes(&self, _job: HANDLE) -> Option<u32> {
            Some(1)
        }
        fn close(&self, _job: HANDLE) {}
    }

    #[test]
    fn agent_hold_job_close_event_drain_uses_close_bound() {
        let stub = spawn_stub(StubMode::Normal);
        let sink = tempfile::tempdir().unwrap();
        let dir = SessionDir::create_in(sink.path(), "sess-closebound-1").unwrap();
        let guard = guard_for(&stub);
        guard.attach_session("sess-closebound-1", dir.clone(), noop_emitter());
        guard.ctx.job.store(0x1000, Ordering::SeqCst);
        let slot = Mutex::new(Some(Arc::clone(&guard.ctx)));
        let ops = StuckOps(std::cell::Cell::new(0));
        let start = std::time::Instant::now();
        assert!(ctrl_event_body(CTRL_CLOSE_EVENT, &slot, &ops));
        let elapsed = start.elapsed();
        guard.ctx.job.store(0, Ordering::SeqCst);
        assert_eq!(ops.0.get(), 1, "the job was terminated");
        assert!(
            elapsed >= CLOSE_EVENT_DRAIN_BOUND,
            "gave up before the drain bound: {elapsed:?}"
        );
        assert!(
            elapsed < TEARDOWN_DRAIN_BOUND,
            "a close event waited the full-drain bound: {elapsed:?}"
        );
        assert_eq!(stub.revoke_calls(), 1);
        assert!(end_key_revoked(&dir));
    }

    // -- Plan 126.1-84 (R6-C-WR-01): every close-path wait bounded ----------

    /// Another trigger (the main thread's `finish`) holds `run_lock` far past
    /// the close budget. The close handler records the event, polls for the
    /// lock and returns by `CLOSE_HANDLER_LOCK_DEADLINE` without revoking.
    #[test]
    fn close_handler_bounded_when_main_holds_lock() {
        let stub = spawn_stub(StubMode::Normal);
        let guard = guard_for(&stub);
        let ctx = Arc::clone(&guard.ctx);
        let (locked_tx, locked_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let holder_ctx = Arc::clone(&ctx);
        let holder = std::thread::spawn(move || {
            let _serial = lock(&holder_ctx.run_lock);
            let _ = locked_tx.send(());
            let _ = release_rx.recv_timeout(Duration::from_secs(30));
        });
        locked_rx.recv().unwrap();
        let slot = Arc::new(Mutex::new(Some(Arc::clone(&ctx))));
        let (tx, rx) = mpsc::channel();
        let worker_slot = Arc::clone(&slot);
        std::thread::spawn(move || {
            let start = Instant::now();
            let handled = ctrl_event_body(CTRL_CLOSE_EVENT, &worker_slot, &Win32JobOps);
            let _ = tx.send((handled, start.elapsed()));
        });
        let got = rx.recv_timeout(CLOSE_HANDLER_LOCK_DEADLINE + Duration::from_millis(500));
        // Release the holder first so a failing run does not leak it.
        let _ = release_tx.send(());
        holder.join().unwrap();
        let (handled, elapsed) =
            got.expect("the close handler did not return within its run_lock deadline");
        assert!(handled);
        assert!(
            elapsed >= CLOSE_HANDLER_LOCK_DEADLINE - Duration::from_millis(100),
            "the handler gave up before its deadline: {elapsed:?}"
        );
        assert!(
            ctx.close_event_at.get().is_some(),
            "the close event was not recorded"
        );
        assert_eq!(
            stub.revoke_calls(),
            0,
            "the handler revoked without the lock"
        );
        let _ = guard.finish(0);
    }

    fn client_with_revoke_timeout(stub: &PopeyeStub, revoke: Duration) -> Arc<AgentKeyClient> {
        Arc::new(
            AgentKeyClient::new(
                stub.base_url.clone(),
                Zeroizing::new(SENTINEL_USER_KEY.to_string()),
            )
            .unwrap()
            .with_extra_root(stub.cert_der.clone())
            .with_timeouts(Duration::from_millis(1500), revoke),
        )
    }

    /// The main thread's Normal revoke waits the full normal bound without a
    /// close event, and ends by `close_event_at` + cap + join margin once one
    /// is recorded mid-wait (popeye never answers; the client's own revoke
    /// timeout is 10 s).
    #[test]
    fn main_revoke_shortened_after_close() {
        // No event: a worker that never answers is waited for the full bound.
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let start = Instant::now();
        let outcome = run_off_runtime_bounded(
            move || {
                let _ = release_rx.recv();
                true
            },
            Duration::from_millis(400),
            &OnceLock::new(),
        );
        let elapsed = start.elapsed();
        drop(release_tx);
        assert_eq!(outcome, None);
        assert!(
            elapsed >= Duration::from_millis(400),
            "the normal bound was cut short: {elapsed:?}"
        );
        assert!(
            elapsed < Duration::from_millis(400) + REVOKE_WAIT_SLICE + Duration::from_millis(300),
            "{elapsed:?}"
        );

        // A close event recorded 200 ms into the wait. It is backdated by the
        // cap, so only the join margin is left to wait.
        let stub = spawn_stub(StubMode::Timeout);
        let sink = tempfile::tempdir().unwrap();
        let sid = "sess-close-main-1";
        let dir = SessionDir::create_in(sink.path(), sid).unwrap();
        let guard = AgentKeySession::register(
            client_with_revoke_timeout(&stub, Duration::from_secs(10)),
            KeyId::parse(KID).unwrap(),
        );
        guard.attach_session(sid, dir.clone(), noop_emitter());
        let setter_ctx = Arc::clone(&guard.ctx);
        let setter = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            let at = Instant::now().checked_sub(CLOSE_EVENT_REVOKE_CAP).unwrap();
            setter_ctx.close_event_at.set(at).unwrap();
            at
        });
        let start = Instant::now();
        let revoked = run_revoke_once(&guard.ctx);
        let returned = Instant::now();
        let event_at = setter.join().unwrap();
        assert!(!revoked, "an abandoned revoke is not a revoked key");
        assert!(
            returned.duration_since(start) < Duration::from_secs(3),
            "the Normal revoke kept its 10.5 s bound after the close event: {:?}",
            returned.duration_since(start)
        );
        let since_event = returned.duration_since(event_at);
        assert!(
            since_event
                <= CLOSE_EVENT_REVOKE_CAP
                    + REVOKE_JOIN_MARGIN
                    + REVOKE_WAIT_SLICE
                    + Duration::from_millis(200),
            "{since_event:?}"
        );
        assert_eq!(read_end(&dir)["key_revoked"], false);
        assert!(!guard.finish(0), "later triggers observe the outcome");
    }

    /// Once a close event is recorded the stale-projection retry takes no
    /// pause: over two held files it attempts each removal once and returns
    /// well inside one retry gap. Without the event it keeps its 5 attempts
    /// and 4 pauses per file (non-vacuity).
    #[test]
    fn stale_retry_no_sleep_after_close() {
        use super::super::launch::stale_removal_test_hook::take_failed_attempts;
        use super::super::launch::{STALE_PROJECTION_ATTEMPTS, STALE_PROJECTION_RETRY_GAP};
        let stub = spawn_stub(StubMode::Normal);
        let sink = tempfile::tempdir().unwrap();
        for (sid, close) in [("sess-nosleep-close", true), ("sess-nosleep-none", false)] {
            let dir = SessionDir::create_in(sink.path(), sid).unwrap();
            std::fs::write(&dir.paths().agent, STALE_AGENT_BYTES).unwrap();
            dir.write_receipt_json(b"{\"ran\":true}").unwrap();
            let hold_agent = crate::agent_session_files::scanner_hold(&dir.paths().agent);
            let hold_receipt = crate::agent_session_files::scanner_hold(&dir.paths().receipt);
            let guard = guard_for(&stub);
            if close {
                guard.ctx.close_event_at.set(Instant::now()).unwrap();
            }
            let target = EndTarget {
                session_id: sid.to_string(),
                dir: dir.clone(),
            };
            let _ = take_failed_attempts();
            let start = Instant::now();
            retry_stale_projections(&guard.ctx, &target, Acquire::Wait, true);
            let elapsed = start.elapsed();
            let attempts = take_failed_attempts();
            assert!(dir.paths().agent.exists(), "{sid}: held, so still present");
            assert!(
                dir.paths().receipt.exists(),
                "{sid}: held, so still present"
            );
            hold_agent.release();
            hold_receipt.release();
            if close {
                assert_eq!(attempts, 2, "{sid}: one attempt per file");
                assert!(
                    elapsed < STALE_PROJECTION_RETRY_GAP,
                    "{sid}: the retry paused after the close event: {elapsed:?}"
                );
            } else {
                assert_eq!(attempts, 2 * STALE_PROJECTION_ATTEMPTS, "{sid}");
                assert!(
                    elapsed >= STALE_PROJECTION_RETRY_GAP * 2 * (STALE_PROJECTION_ATTEMPTS - 1),
                    "{sid}: {elapsed:?}"
                );
            }
            let _ = guard.finish(0);
        }
    }

    #[test]
    fn agent_hold_job_job_handle_owned() {
        use windows_sys::Win32::Foundation::GetHandleInformation;
        let stub = spawn_stub(StubMode::Normal);
        let guard = guard_for(&stub);
        let containment = super::super::launch::create_process_containment(None, None).unwrap();
        guard.ctx.attach_job_handle(containment.job).unwrap();
        let dup = guard.ctx.job_handle().unwrap();
        assert_ne!(dup, containment.job, "the context owns a DUPLICATE");
        let mut flags = 0u32;
        // SAFETY: both are live handles in this process; `flags` is writable.
        assert_ne!(unsafe { GetHandleInformation(dup, &mut flags) }, 0);
        drop(guard);
        // SAFETY: as above; the duplicate must now be closed (exactly once),
        // the original untouched.
        assert_eq!(unsafe { GetHandleInformation(dup, &mut flags) }, 0);
        assert_ne!(
            unsafe { GetHandleInformation(containment.job, &mut flags) },
            0
        );
    }

    #[test]
    fn agent_hold_job_attach_refuses_unregistered_session() {
        let other = KeyId::parse("0190f3a0-1b2c-7d4e-8f50-0000000000ee").unwrap();
        let containment = super::super::launch::create_process_containment(None, None).unwrap();
        assert!(attach_job(other, containment.job).is_err());
    }

    #[test]
    fn agent_sink_provisioned_before_session_dir() {
        let root = tempfile::tempdir().unwrap();
        // A fresh host: the sink does not exist yet.
        let sink = root.path().join("nono").join("receipts");
        let order = std::cell::RefCell::new(Vec::new());
        let dir = provision_then_create(
            &sink,
            "sess-prov-1",
            |d| {
                order.borrow_mut().push("ensure");
                std::fs::create_dir_all(d).map_err(|e| refuse(e.to_string()))
            },
            |d, sid| {
                order.borrow_mut().push("create");
                SessionDir::create_in(d, sid)
            },
        )
        .unwrap();
        assert_eq!(*order.borrow(), vec!["ensure", "create"]);
        assert!(dir.paths().dir.is_dir());

        // Without provisioning, the same fresh-host shape fails at the
        // directory step (the B-WR-03 symptom this ordering removes).
        let fresh = root.path().join("other").join("receipts");
        let err = SessionDir::create_in(&fresh, "sess-prov-2").unwrap_err();
        assert!(
            err.to_string().contains("cannot hold the sink dir"),
            "{err}"
        );

        // An ensure error aborts before create.
        order.borrow_mut().clear();
        let r = provision_then_create(
            &sink,
            "sess-prov-3",
            |_| {
                order.borrow_mut().push("ensure");
                Err(refuse("sink refused"))
            },
            |d, sid| {
                order.borrow_mut().push("create");
                SessionDir::create_in(d, sid)
            },
        );
        assert!(r.is_err());
        assert_eq!(*order.borrow(), vec!["ensure"]);
        assert!(!sink.join("sess-prov-3").exists());
    }

    /// The production steps provision through the HARDENED sink requirement
    /// (plan 46), never the bare legacy-tolerant guard.
    #[test]
    fn agent_sink_production_steps_provision_first() {
        // The first occurrence of each needle is the production code; this
        // test module comes after it.
        let src = include_str!("agent_session.rs");
        let start = src
            .find("impl AgentLaunchSteps for ProductionSteps")
            .unwrap();
        let tail = &src[start..];
        let create = tail.find("fn create_session_dir").unwrap();
        let f = &tail[create..];
        let create_at = f.find("SessionDir::create_in").unwrap();
        let mint_at = f.find("fn mint").unwrap();
        let ensure_at = f.find("agent_session_files::ensure_hardened_sink").unwrap();
        assert!(ensure_at < create_at && create_at < mint_at, "{f}");
        assert!(f[..mint_at].contains("provision_then_create("));
        assert!(
            !f[..mint_at].contains("ensure_sink_guarded"),
            "the agent path must not use the legacy-tolerant guard: {f}"
        );
    }

    /// Plan 46 (R4-B-CR-01): a legacy-shaped sink refuses the agent session
    /// before the session directory exists, with the sink-specific remedy.
    #[test]
    fn agent_sink_hardened_required() {
        // A plain tempdir has an inherited, unprotected DACL: Legacy.
        let sink = tempfile::tempdir().unwrap();
        assert_eq!(
            crate::receipt_sink::sink_verdict(sink.path())
                .unwrap()
                .shape,
            crate::receipt_sink::SinkShape::Legacy
        );
        let before = nono::owner_dacl_sddl(sink.path()).unwrap();
        let err = provision_then_create(
            sink.path(),
            "sess-legacy-1",
            crate::agent_session_files::ensure_hardened_sink,
            SessionDir::create_in,
        )
        .unwrap_err();
        let text = err.to_string();
        let shown = sink.path().display().to_string();
        assert!(text.contains(&shown), "{text}");
        let reason = text.lines().next().unwrap();
        assert!(
            reason.ends_with("(fail-secure: not started)"),
            "reason line: {reason}"
        );
        let lines: Vec<&str> = text.lines().collect();
        for command in crate::receipt_sink::sink_setup_commands(sink.path()).unwrap() {
            assert!(
                lines.iter().any(|l| *l == command),
                "missing command line {command:?} in {text}"
            );
        }
        assert!(!sink.path().join("sess-legacy-1").exists());
        // Refused without any descriptor write.
        assert_eq!(nono::owner_dacl_sddl(sink.path()).unwrap(), before);
        assert!(nono::low_integrity_label_ace(sink.path()).is_none());
    }

    /// Plan 46: a missing sink is created hardened, accepted, and the session
    /// directory is created inside it.
    #[test]
    fn agent_sink_hardened_accepted() {
        use crate::receipt_sink::{sink_verdict, test_sink_root, LegacyReason, SinkShape};

        let root = tempfile::tempdir().unwrap();
        let sink = root.path().join("receipts");
        // Scratch sink under %TEMP% has user-owned ancestors; the chain rule
        // is covered by sink_verdict_untrusted_ancestor_is_legacy.
        let seam = test_sink_root::Override::with_trusted_chain(root.path().to_path_buf());
        let dir = provision_then_create(
            &sink,
            "sess-hardened-1",
            crate::agent_session_files::ensure_hardened_sink,
            SessionDir::create_in,
        )
        .unwrap();
        assert_eq!(sink_verdict(&sink).unwrap().shape, SinkShape::Hardened);
        drop(seam);
        // Without the seam, the same tree is Legacy(UntrustedAncestor).
        {
            let _serial = test_sink_root::serial();
            let unseamed = sink_verdict(&sink).unwrap();
            assert!(
                unseamed.shape == SinkShape::Legacy
                    && matches!(unseamed.reason, LegacyReason::UntrustedAncestor(_)),
                "{unseamed:?}"
            );
        }
        assert!(dir.paths().dir.is_dir());
        // The writer holds no DELETE on the session dir and no
        // FILE_DELETE_CHILD on the hardened sink; the unsealed-dir discard
        // (F-1) is the only way it can remove it again.
        dir.discard_unsealed().unwrap();
        assert!(!sink.join("sess-hardened-1").exists());
    }

    // -- Plan 126.1-10: launch orchestration (agent_wiring_*) ----------------

    use crate::launch_runtime::{NetworkIntent, ProxyLaunchOptions};
    use crate::profile::AllowDomainEntry;

    struct TestSteps {
        log: Vec<&'static str>,
        sink: tempfile::TempDir,
        client: Arc<AgentKeyClient>,
        caps: crate::validated_caps::ValidatedCaps,
        network: NetworkIntent,
        fail_dir: bool,
        fail_proxy: bool,
        refusal_had_dir: Option<bool>,
        after_mint_refusals: Arc<std::sync::atomic::AtomicUsize>,
    }

    impl TestSteps {
        fn new(stub: &PopeyeStub, hosts: &[&str]) -> Self {
            Self {
                log: Vec::new(),
                sink: tempfile::tempdir().unwrap(),
                client: client_for(stub),
                caps: crate::validated_caps::validated_for_test(nono::CapabilitySet::new()),
                network: NetworkIntent::ProxyFiltered(Box::new(ProxyLaunchOptions {
                    active: true,
                    allow_domain: hosts
                        .iter()
                        .map(|h| AllowDomainEntry::Plain((*h).to_string()))
                        .collect(),
                    ..ProxyLaunchOptions::default()
                })),
                fail_dir: false,
                fail_proxy: false,
                refusal_had_dir: None,
                after_mint_refusals: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            }
        }

        fn allowed(&self) -> Vec<String> {
            crate::proxy_runtime::resolve_allowed_hosts(&self.network).unwrap()
        }
    }

    impl AgentLaunchSteps for TestSteps {
        fn create_session_dir(&mut self, session_id: &str) -> Result<SessionDir> {
            self.log.push("dir");
            if self.fail_dir {
                return Err(refuse("test: directory refused"));
            }
            SessionDir::create_in(self.sink.path(), session_id)
        }

        fn mint(&mut self, req: &AgentLaunchRequest) -> Result<MintedSession> {
            self.log.push("mint");
            mint_for_test(&self.client, req, real_now)
        }

        fn start_proxy(
            &mut self,
            key: KeyMaterial,
            expires_at_unix: u64,
            user_key_digest: &UserKeyDigest,
            routes: Vec<SessionRouteSpec>,
        ) -> Result<ActiveProxyRuntime> {
            self.log.push("proxy");
            if self.fail_proxy {
                return Err(refuse("test: proxy start refused"));
            }
            start_session_proxy(
                &mut self.caps,
                &self.network,
                key,
                expires_at_unix,
                user_key_digest,
                routes,
            )
        }

        fn emit_refusal(&mut self, _session_id: &str, dir: Option<&SessionDir>) {
            self.log.push("refusal");
            self.refusal_had_dir = Some(dir.is_some());
        }

        fn refusal_emitter(&self) -> RefusalEmitter {
            counting_emitter(&self.after_mint_refusals)
        }
    }

    fn env_value<'a>(env: &'a [(String, String)], name: &str) -> Option<&'a str> {
        env.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }

    /// B-IN-04: a verbatim disk path shorter than MAX_PATH reaches the child
    /// in plain drive form; UNC, volume-GUID, already-plain and 260+ unit
    /// paths are left exactly as they are.
    #[test]
    fn agent_record_env_plain_drive_form() {
        assert_eq!(
            child_visible_path(r"\\?\C:\ProgramData\nono\receipts\s\s.agent.json"),
            r"C:\ProgramData\nono\receipts\s\s.agent.json"
        );
        // Already plain: unchanged.
        assert_eq!(
            child_visible_path(r"C:\ProgramData\nono\receipts\s\s.receipt.json"),
            r"C:\ProgramData\nono\receipts\s\s.receipt.json"
        );
        // UNC and volume-GUID verbatim forms stay verbatim.
        for v in [
            r"\\?\UNC\srv\share\nono\s.agent.json",
            r"\\?\Volume{01234567-89ab-cdef-0123-456789abcdef}\nono\s.agent.json",
        ] {
            assert_eq!(child_visible_path(v), v);
        }
        // 259 units after stripping is the longest that is stripped; 260 is not.
        let stem = r"C:\";
        let fill = |total: usize| format!("{stem}{}", "a".repeat(total - stem.len()));
        let short = fill(MAX_PATH_UNITS - 1);
        assert_eq!(child_visible_path(&format!(r"\\?\{short}")), short);
        let long = format!(r"\\?\{}", fill(MAX_PATH_UNITS));
        assert_eq!(child_visible_path(&long), long);
    }

    #[test]
    fn agent_wiring_order_is_dir_then_mint_then_proxy() {
        let stub = spawn_stub(StubMode::Normal);
        let mut steps = TestSteps::new(&stub, &["hometown.example.com"]);
        let allowed = steps.allowed();
        let prepared = prepare_agent_launch(
            &mut steps,
            &launch_req(3600, &["hometown"]),
            "sess-wire-1",
            &allowed,
        )
        .unwrap();
        assert_eq!(steps.log, vec!["dir", "mint", "proxy"]);
        assert_eq!(stub.exchange_calls(), 1);
        assert!(prepared.guard.finish(0));
        assert_eq!(stub.revoke_calls(), 1);
    }

    // -- Plan 126.1-69 (R5-C-WR-03): the PRODUCTION step order -------------
    //
    // The CLI test `agent_cli_dry_run_exits_zero_and_never_loads_the_user_key`
    // proves a dry run stops before the sink step. These two tests, which run
    // on every host, prove what lies behind that step with the PRODUCTION
    // steps (`ProductionSteps`) on a scratch sink:
    // 1. on a hardened sink the same inputs reach the user-key load (so a
    //    dry run that skipped it skipped a reachable load);
    // 2. on a legacy sink they stop at the sink step (so the sink step comes
    //    BEFORE the user-key load, and a Legacy-host refusal really is earlier).

    /// The user-key variable both tests leave absent. It is used by no other
    /// test.
    const PREPARE_ORDER_USER_KEY_VAR: &str = "NONO_TEST_AGENT_PREPARE_ORDER_ABSENT_69";

    const USER_KEY_LOAD_REFUSAL: &str = "agent.user_key could not be loaded from its env:// source";
    const HARDENED_SINK_REFUSAL: &str =
        "an agent session requires the hardened sink shape (fail-secure: not started)";

    /// The production `create_session_dir` and `mint`, unchanged, with two
    /// test-only differences that leave the ORDER untouched: the steps taken
    /// are logged, and the pre-spawn `Refused` receipt is not written (the
    /// scratch sink is hardened, so a written record could only be removed
    /// elevated). The created session directory is kept so the test can
    /// discard it.
    struct LoggedProductionSteps<'a> {
        inner: ProductionSteps<'a>,
        log: Vec<&'static str>,
        dir: Option<SessionDir>,
    }

    impl AgentLaunchSteps for LoggedProductionSteps<'_> {
        fn create_session_dir(&mut self, session_id: &str) -> Result<SessionDir> {
            self.log.push("dir");
            let dir = self.inner.create_session_dir(session_id)?;
            self.dir = Some(dir.clone());
            Ok(dir)
        }

        fn mint(&mut self, req: &AgentLaunchRequest) -> Result<MintedSession> {
            self.log.push("mint");
            self.inner.mint(req)
        }

        fn start_proxy(
            &mut self,
            key: KeyMaterial,
            expires_at_unix: u64,
            user_key_digest: &UserKeyDigest,
            routes: Vec<SessionRouteSpec>,
        ) -> Result<ActiveProxyRuntime> {
            self.log.push("proxy");
            self.inner
                .start_proxy(key, expires_at_unix, user_key_digest, routes)
        }

        fn emit_refusal(&mut self, _session_id: &str, _dir: Option<&SessionDir>) {
            self.log.push("refusal");
        }

        fn refusal_emitter(&self) -> RefusalEmitter {
            Box::new(|_, _, _| {})
        }
    }

    /// Run `prepare_agent_launch` with the production steps against whatever
    /// sink `test_sink_root` resolves to, with the user-key variable removed
    /// (saved and restored under the env lock). Returns the error text and
    /// the steps log; an unsealed session directory is discarded.
    fn production_prepare_error(session_id: &str) -> (String, Vec<&'static str>) {
        let mut req = launch_req(3600, &["hometown"]);
        req.agent.user_key = format!("env://{PREPARE_ORDER_USER_KEY_VAR}");
        let network = NetworkIntent::ProxyFiltered(Box::new(ProxyLaunchOptions {
            active: true,
            allow_domain: vec![AllowDomainEntry::Plain("hometown.example.com".to_string())],
            ..ProxyLaunchOptions::default()
        }));
        let allowed = crate::proxy_runtime::resolve_allowed_hosts(&network).unwrap();
        let mut caps = crate::validated_caps::validated_for_test(nono::CapabilitySet::new());
        let mut steps = LoggedProductionSteps {
            inner: ProductionSteps {
                caps: &mut caps,
                network: &network,
            },
            log: Vec::new(),
            dir: None,
        };
        let result = {
            let _lock = crate::test_env::lock_env();
            let env = crate::test_env::EnvVarGuard::set_all(&[(PREPARE_ORDER_USER_KEY_VAR, "x")]);
            env.remove(PREPARE_ORDER_USER_KEY_VAR);
            assert!(std::env::var_os(PREPARE_ORDER_USER_KEY_VAR).is_none());
            prepare_agent_launch(&mut steps, &req, session_id, &allowed)
        };
        if let Some(dir) = steps.dir.take() {
            dir.discard_unsealed().unwrap();
        }
        match result {
            Ok(prepared) => {
                let _ = prepared.guard.finish(0);
                panic!("the launch must be refused with the user-key variable absent")
            }
            Err(e) => (format!("{e}\n{e:?}"), steps.log),
        }
    }

    /// Plan 126.1-69 (R5-C-WR-03), reachability: on a HARDENED sink the
    /// production steps pass the sink step and the session directory and
    /// stop at the user-key load, with the scheme-only text.
    ///
    /// No popeye is contacted: `load_user_key` is the first statement of
    /// `mint_agent_session`, ahead of `AgentKeyClient::new`, so the failing
    /// load means no client was ever built (and the request's FQDNs are
    /// `*.example.com`, which nothing here serves).
    #[test]
    fn agent_prepare_reaches_user_key_load_on_hardened_sink() {
        use crate::receipt_sink::{resolve_sink_dir, sink_verdict, test_sink_root, SinkShape};

        let root = tempfile::tempdir().unwrap();
        // Scratch sink under %TEMP% has user-owned ancestors; the chain rule
        // is covered by sink_verdict_untrusted_ancestor_is_legacy.
        let seam = test_sink_root::Override::with_trusted_chain(root.path().to_path_buf());
        let sink = resolve_sink_dir().unwrap();
        assert_eq!(sink, root.path().join("nono").join("receipts"));
        assert!(
            !sink.exists(),
            "the production sink step creates it hardened"
        );

        let (text, log) = production_prepare_error("sess-order-hardened");
        assert_eq!(sink_verdict(&sink).unwrap().shape, SinkShape::Hardened);
        drop(seam);

        assert!(
            text.contains(USER_KEY_LOAD_REFUSAL),
            "the hardened-sink run must reach the user-key load: {text}"
        );
        assert!(
            !text.contains(HARDENED_SINK_REFUSAL),
            "the sink step must have passed: {text}"
        );
        assert!(
            !text.contains(PREPARE_ORDER_USER_KEY_VAR),
            "the user-key source must not be shown: {text}"
        );
        // The directory step (sink provisioning + session directory) passed,
        // the mint was entered and refused, and no proxy was started.
        assert_eq!(log, vec!["dir", "mint", "refusal"]);
    }

    /// Plan 126.1-69 (R5-C-WR-03), order: the same inputs on a LEGACY sink
    /// stop at the sink step, never at the user-key load. Together with
    /// `agent_prepare_reaches_user_key_load_on_hardened_sink` this fixes the
    /// order sink step -> user-key load on every host.
    #[test]
    fn agent_prepare_sink_step_precedes_user_key() {
        use crate::receipt_sink::{resolve_sink_dir, sink_verdict, test_sink_root, SinkShape};

        let root = tempfile::tempdir().unwrap();
        let seam = test_sink_root::Override::with_trusted_chain(root.path().to_path_buf());
        let sink = resolve_sink_dir().unwrap();
        // A plain directory has an inherited, unprotected DACL: Legacy on its
        // own descriptor, whatever the seam says about the chain.
        std::fs::create_dir_all(&sink).unwrap();
        assert_eq!(sink_verdict(&sink).unwrap().shape, SinkShape::Legacy);

        let sid = "sess-order-legacy";
        let (text, log) = production_prepare_error(sid);
        drop(seam);

        assert!(
            text.contains(HARDENED_SINK_REFUSAL),
            "the legacy-sink run must stop at the sink step: {text}"
        );
        assert!(
            !text.contains("agent.user_key could not be loaded"),
            "the sink step must come before the user-key load: {text}"
        );
        assert_eq!(log, vec!["dir"], "the mint was never entered");
        assert!(!sink.join(sid).exists(), "no session directory was created");
    }

    /// Plan 30 (R2-B-IN-06), guard half: the context built by
    /// `prepare_agent_launch` shares its "a Refused record is chained" flag
    /// with the revoke guard. With the flag set and no receipt projection
    /// (the rewrite failed) the guard emits no second record; without it the
    /// guard still emits its never-spawned refusal.
    #[test]
    fn agent_refusal_truth_rewrite_fail_no_second_record() {
        let stub = spawn_stub(StubMode::Normal);
        for (chained, expected_emissions) in [(true, 0usize), (false, 1usize)] {
            let mut steps = TestSteps::new(&stub, &["hometown.example.com"]);
            let allowed = steps.allowed();
            let sid = if chained {
                "sess-truth-chained"
            } else {
                "sess-truth-unchained"
            };
            let prepared =
                prepare_agent_launch(&mut steps, &launch_req(3600, &["hometown"]), sid, &allowed)
                    .unwrap();
            if chained {
                prepared.context.mark_refused_chained();
            }
            assert!(
                receipt_absent(&prepared.context.paths.receipt),
                "no projection exists (the rewrite failed)"
            );
            assert!(prepared.guard.finish(0));
            assert_eq!(
                steps.after_mint_refusals.load(Ordering::SeqCst),
                expected_emissions,
                "chained={chained}"
            );
        }
    }

    // -- Plan 126.1-52 (R4-B-WR-04): a held stale projection ---------------

    fn chain_lines(sink: &std::path::Path, sid: &str) -> Vec<serde_json::Value> {
        std::fs::read_to_string(sink.join(format!("{sid}.jsonl")))
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    /// Serialises every test that reaches a stale-projection warning; each
    /// reaches it inside `capture_logs`, so its callsite interest is never
    /// cached while no capturing subscriber exists. Shared with launch.rs's
    /// tests (plan 126.1-66).
    use super::super::launch::stale_removal_test_hook::STALE_WARNING_SERIAL;

    fn probe_receipt(sid: &str, outcome: nono::SessionOutcome) -> nono::EnforcementReceipt {
        nono::EnforcementReceipt {
            schema_version: nono::RECEIPT_SCHEMA_VERSION,
            session_id: sid.to_string(),
            pid: 4242,
            entry_path: nono::EntryPath::DirectCli,
            token_arm: None,
            outcome,
            layers: Vec::new(),
        }
    }

    /// A prepared session whose `Ran` record is chained and projected, then a
    /// corrective `Refused` record chained (the context marks it). Returns the
    /// Refused projection bytes.
    fn ran_then_refused(steps: &TestSteps, prepared: &PreparedAgentLaunch, sid: &str) -> Vec<u8> {
        let writer =
            crate::receipt_sink::ReceiptWriter::new(sid.to_string(), steps.sink.path()).unwrap();
        let ran = probe_receipt(sid, nono::SessionOutcome::Ran);
        writer.write_receipt(&ran).unwrap();
        prepared
            .context
            .dir
            .write_receipt_json(&serde_json::to_vec(&ran).unwrap())
            .unwrap();
        let refused = probe_receipt(sid, nono::SessionOutcome::Refused);
        writer.write_receipt(&refused).unwrap();
        prepared.context.mark_refused_chained();
        serde_json::to_vec(&refused).unwrap()
    }

    /// The fixed finish-time warning lines in `logs`.
    fn finish_warning_lines(logs: &str) -> Vec<&str> {
        logs.lines()
            .filter(|l| l.contains(STALE_AT_FINISH_WARNING))
            .collect()
    }

    /// The JSON value of the leaf hash of the file at `path`.
    fn file_leaf(path: &std::path::Path) -> serde_json::Value {
        serde_json::to_value(nono::hash_receipt_event(&std::fs::read(path).unwrap())).unwrap()
    }

    /// Agent-record bytes naming a key id and a proxy port (the contents
    /// that must never reach a log line).
    const STALE_AGENT_BYTES: &[u8] =
        b"{\"key_id\":\"0190f3a0-1b2c-7d4e-8f50-00000000beef\",\"proxy_port\":4242}";

    /// A gate-written agent record for a prepared session (plan 126.1-66).
    fn write_stale_agent_record(prepared: &PreparedAgentLaunch) {
        std::fs::write(&prepared.context.paths.agent, STALE_AGENT_BYTES).unwrap();
    }

    fn assert_no_contents(logs: &str) {
        for secret in [
            "4242",
            "beef",
            "key_id",
            "proxy_port",
            "\"outcome\"",
            "\"pid\"",
        ] {
            assert!(
                !logs.contains(secret),
                "no contents in the logs ({secret}): {logs}"
            );
        }
    }

    /// The holder outlives the reconcile's window: `projection_stale` is set,
    /// the Refused bytes are stored, and ONE fixed `nono_security` warning
    /// (no contents) is emitted. The holder then lets go and the guard
    /// replaces the stale projection at finish without chaining a second
    /// Refused record, and without a finish-time warning.
    #[test]
    fn agent_refusal_projection_held_past_retries_then_guard() {
        let stub = spawn_stub(StubMode::Normal);
        let mut steps = TestSteps::new(&stub, &["hometown.example.com"]);
        let allowed = steps.allowed();
        let _serial = lock(&STALE_WARNING_SERIAL);
        let sid = "sess-stale-guard";
        let prepared =
            prepare_agent_launch(&mut steps, &launch_req(3600, &["hometown"]), sid, &allowed)
                .unwrap();
        let refused = ran_then_refused(&steps, &prepared, sid);
        let receipt = prepared.context.paths.receipt.clone();
        let holder = crate::agent_session_files::scanner_hold(&receipt);
        let logs = crate::test_links::capture_logs(|| {
            super::super::launch::reconcile_agent_projections(&prepared.context, Some(&refused));
        });
        assert!(prepared.context.projection_stale(), "{logs}");
        assert!(receipt.exists(), "still held, so still present");
        let warnings: Vec<&str> = logs
            .lines()
            .filter(|l| {
                l.contains("a stale projection (receipt or agent record) could not be removed")
            })
            .collect();
        assert_eq!(warnings.len(), 1, "exactly one warning: {logs}");
        assert!(warnings[0].contains("nono_security"), "{logs}");
        assert_no_contents(&logs);
        holder.release();

        let context = prepared.context;
        let finish_logs = crate::test_links::capture_logs(|| {
            assert!(prepared.guard.finish(0));
        });
        assert_eq!(
            std::fs::read(&receipt).unwrap(),
            refused,
            "the guard replaced the stale projection with the Refused one"
        );
        assert!(
            finish_warning_lines(&finish_logs).is_empty(),
            "{finish_logs}"
        );
        assert_eq!(
            steps.after_mint_refusals.load(Ordering::SeqCst),
            0,
            "refused_chained: no second record"
        );
        let records = chain_lines(steps.sink.path(), sid);
        let refused_n = records
            .iter()
            .filter(|r| r["receipt"]["outcome"] == "Refused")
            .count();
        assert_eq!(refused_n, 1, "{records:?}");
        assert!(context.paths.end.exists(), ".end.json written");
    }

    /// The holder never lets go: finish still completes and writes
    /// `.end.json`; the projection survives, and the detection rule names it
    /// stale: its hash is an EARLIER chain record's leaf, not the last one's.
    /// Plan 126.1-66 (R5-C-IN-06): `finish` runs inside `capture_logs`, and
    /// its warning is exactly ONE fixed `nono_security` line, no contents.
    #[test]
    fn agent_refusal_projection_held_forever() {
        let stub = spawn_stub(StubMode::Normal);
        let mut steps = TestSteps::new(&stub, &["hometown.example.com"]);
        let allowed = steps.allowed();
        let _serial = lock(&STALE_WARNING_SERIAL);
        let sid = "sess-stale-forever";
        let prepared =
            prepare_agent_launch(&mut steps, &launch_req(3600, &["hometown"]), sid, &allowed)
                .unwrap();
        let refused = ran_then_refused(&steps, &prepared, sid);
        let receipt = prepared.context.paths.receipt.clone();
        let holder = crate::agent_session_files::scanner_hold(&receipt);
        let logs = crate::test_links::capture_logs(|| {
            super::super::launch::reconcile_agent_projections(&prepared.context, Some(&refused));
        });
        assert!(prepared.context.projection_stale(), "{logs}");
        let context = prepared.context;
        let finish_logs = crate::test_links::capture_logs(|| {
            assert!(prepared.guard.finish(0));
        });
        let warnings = finish_warning_lines(&finish_logs);
        assert_eq!(
            warnings.len(),
            1,
            "exactly one finish-time warning: {finish_logs}"
        );
        assert!(warnings[0].contains("nono_security"), "{finish_logs}");
        assert_eq!(
            finish_logs.matches("nono_security").count(),
            1,
            "exactly one nono_security line at finish: {finish_logs}"
        );
        assert_no_contents(&finish_logs);
        assert!(context.paths.end.exists(), ".end.json written");
        assert!(receipt.exists(), "held forever: the projection survives");
        assert_eq!(steps.after_mint_refusals.load(Ordering::SeqCst), 0);
        let leaf = file_leaf(&receipt);
        let records = chain_lines(steps.sink.path(), sid);
        assert_eq!(records.len(), 2, "{records:?}");
        assert_ne!(
            records.last().unwrap()["leaf_hash"],
            leaf,
            "a stale projection never hashes to the last chain record"
        );
        assert_eq!(
            records[0]["leaf_hash"], leaf,
            "it is the earlier Ran record"
        );
        holder.release();
    }

    /// Plan 126.1-66 (R5-C-WR-01): `.agent.json` held past the reconcile, then
    /// released before finish. `finish` removes it, keeps the (correct)
    /// Refused receipt projection, writes `.end.json`, chains no second
    /// Refused record and logs no finish-time warning.
    #[test]
    fn guard_removes_stale_agent_json() {
        let stub = spawn_stub(StubMode::Normal);
        let mut steps = TestSteps::new(&stub, &["hometown.example.com"]);
        let allowed = steps.allowed();
        let _serial = lock(&STALE_WARNING_SERIAL);
        let sid = "sess-stale-agent";
        let prepared =
            prepare_agent_launch(&mut steps, &launch_req(3600, &["hometown"]), sid, &allowed)
                .unwrap();
        let refused = ran_then_refused(&steps, &prepared, sid);
        write_stale_agent_record(&prepared);
        let agent = prepared.context.paths.agent.clone();
        let receipt = prepared.context.paths.receipt.clone();
        let holder = crate::agent_session_files::scanner_hold(&agent);
        let logs = crate::test_links::capture_logs(|| {
            super::super::launch::reconcile_agent_projections(&prepared.context, Some(&refused));
        });
        assert!(prepared.context.projection_stale(), "{logs}");
        assert!(agent.exists(), "still held, so still present");
        assert!(prepared.context.stored_refused_projection().is_none());
        assert_no_contents(&logs);
        holder.release();

        let context = prepared.context;
        let finish_logs = crate::test_links::capture_logs(|| {
            assert!(prepared.guard.finish(0));
        });
        assert!(
            !agent.exists(),
            "the guard did not remove the stale agent record"
        );
        assert_eq!(
            std::fs::read(&receipt).unwrap(),
            refused,
            "the Refused projection is kept"
        );
        assert!(context.paths.end.exists(), ".end.json written");
        assert_eq!(steps.after_mint_refusals.load(Ordering::SeqCst), 0);
        let records = chain_lines(steps.sink.path(), sid);
        assert_eq!(records.len(), 2, "no second Refused record: {records:?}");
        assert_eq!(records.last().unwrap()["leaf_hash"], file_leaf(&receipt));
        assert!(
            finish_warning_lines(&finish_logs).is_empty(),
            "{finish_logs}"
        );
    }

    /// Plan 126.1-66 (R5-C-IN-02): `.receipt.json` held past the reconcile
    /// (the Refused bytes are stored), then released before finish. `finish`
    /// removes the stale `Ran` projection and writes the stored Refused bytes,
    /// which hash to the chain's last record; no second record is chained.
    #[test]
    fn guard_writes_stored_refused_projection() {
        let stub = spawn_stub(StubMode::Normal);
        let mut steps = TestSteps::new(&stub, &["hometown.example.com"]);
        let allowed = steps.allowed();
        let _serial = lock(&STALE_WARNING_SERIAL);
        let sid = "sess-stale-stored";
        let prepared =
            prepare_agent_launch(&mut steps, &launch_req(3600, &["hometown"]), sid, &allowed)
                .unwrap();
        let refused = ran_then_refused(&steps, &prepared, sid);
        let receipt = prepared.context.paths.receipt.clone();
        let holder = crate::agent_session_files::scanner_hold(&receipt);
        let logs = crate::test_links::capture_logs(|| {
            super::super::launch::reconcile_agent_projections(&prepared.context, Some(&refused));
        });
        assert!(prepared.context.projection_stale(), "{logs}");
        assert_eq!(
            prepared.context.stored_refused_projection().as_deref(),
            Some(refused.as_slice())
        );
        holder.release();

        let context = prepared.context;
        let finish_logs = crate::test_links::capture_logs(|| {
            assert!(prepared.guard.finish(0));
        });
        assert!(
            receipt.exists(),
            "the stored Refused projection was not written"
        );
        assert_eq!(std::fs::read(&receipt).unwrap(), refused);
        let records = chain_lines(steps.sink.path(), sid);
        assert_eq!(records.len(), 2, "no second Refused record: {records:?}");
        assert_eq!(
            records.last().unwrap()["leaf_hash"],
            file_leaf(&receipt),
            "the projection hashes to the chain's last record"
        );
        assert_eq!(steps.after_mint_refusals.load(Ordering::SeqCst), 0);
        assert!(context.paths.end.exists(), ".end.json written");
        assert!(
            finish_warning_lines(&finish_logs).is_empty(),
            "{finish_logs}"
        );
    }

    /// A tracing writer that counts every event it is asked to write, then
    /// blocks on a lock the test holds (plan 126.1-84, R6-C-IN-07).
    #[derive(Clone)]
    struct CountingBlockedWriter {
        events: Arc<AtomicUsize>,
        gate: Arc<Mutex<()>>,
    }

    impl std::io::Write for CountingBlockedWriter {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            let _g = self
                .gate
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for CountingBlockedWriter {
        type Writer = CountingBlockedWriter;
        fn make_writer(&'a self) -> CountingBlockedWriter {
            self.events.fetch_add(1, Ordering::SeqCst);
            self.clone()
        }
    }

    /// Plan 126.1-66: the quiet paths, for both files. The console path
    /// (quiet + wait) runs both removals and the stored write; the panic-hook
    /// path (quiet + no-wait) skips them (it never sleeps and never writes a
    /// projection), and still writes `.end.json`.
    ///
    /// Plan 126.1-84 (R6-C-IN-07): silence is asserted through a GLOBAL
    /// subscriber that counts every event from any thread and blocks its
    /// writer, as `agent_hold_job_console_path_quiet` does, in an isolated
    /// child process. `capture_logs` around a body that runs under `silenced`
    /// would see nothing whatever the code logs. A positive control emits one
    /// event outside `silenced` and must be counted.
    #[test]
    fn guard_quiet_paths_unchanged() {
        run_isolated("guard_quiet_paths_unchanged", guard_quiet_paths_scenario);
    }

    fn guard_quiet_paths_scenario() {
        let _serial = lock(&STALE_WARNING_SERIAL);
        let stub = spawn_stub(StubMode::Normal);
        // Every session is set up (the reconcile logs) before the global
        // subscriber exists.
        let mut cases = Vec::new();
        for (sid, console) in [("sess-stale-console", true), ("sess-stale-panic", false)] {
            let mut steps = TestSteps::new(&stub, &["hometown.example.com"]);
            let allowed = steps.allowed();
            let prepared =
                prepare_agent_launch(&mut steps, &launch_req(3600, &["hometown"]), sid, &allowed)
                    .unwrap();
            let refused = ran_then_refused(&steps, &prepared, sid);
            write_stale_agent_record(&prepared);
            let agent = prepared.context.paths.agent.clone();
            let receipt = prepared.context.paths.receipt.clone();
            let ran_bytes = std::fs::read(&receipt).unwrap();
            let hold_agent = crate::agent_session_files::scanner_hold(&agent);
            let hold_receipt = crate::agent_session_files::scanner_hold(&receipt);
            let logs = crate::test_links::capture_logs(|| {
                super::super::launch::reconcile_agent_projections(
                    &prepared.context,
                    Some(&refused),
                );
            });
            assert!(prepared.context.projection_stale(), "{sid}: {logs}");
            hold_agent.release();
            hold_receipt.release();
            cases.push((sid, console, steps, prepared, refused, ran_bytes));
        }

        let gate = Arc::new(Mutex::new(()));
        let held = lock(&gate);
        let events = Arc::new(AtomicUsize::new(0));
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .with_writer(CountingBlockedWriter {
                events: Arc::clone(&events),
                gate: Arc::clone(&gate),
            })
            .finish();
        tracing::subscriber::set_global_default(subscriber).unwrap();

        let mut returned = Vec::new();
        for (sid, console, _, prepared, _, _) in &cases {
            let slot = Arc::new(Mutex::new(Some(Arc::clone(&prepared.guard.ctx))));
            let console = *console;
            let (tx, rx) = mpsc::channel();
            std::thread::spawn(move || {
                if console {
                    let _ = tx.send(ctrl_event_body(CTRL_C_EVENT, &slot, &Win32JobOps));
                } else {
                    panic_revoke_with(&slot, &Win32JobOps);
                    let _ = tx.send(true);
                }
            });
            returned.push((*sid, rx.recv_timeout(Duration::from_secs(10))));
        }
        let quiet_events = events.load(Ordering::SeqCst);
        // Positive control: an event outside `silenced` reaches the subscriber.
        std::thread::spawn(|| tracing::warn!("control event outside silenced"));
        let deadline = Instant::now() + Duration::from_secs(5);
        while events.load(Ordering::SeqCst) == quiet_events && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        let control_events = events.load(Ordering::SeqCst) - quiet_events;
        // Release the writer first so a failing run does not leak blocked threads.
        drop(held);
        // The count first: a body that logs is also a body that blocked.
        assert_eq!(
            quiet_events, 0,
            "events reached the global subscriber from the quiet paths"
        );
        assert!(
            control_events >= 1,
            "the global subscriber is not live: the control event was not counted"
        );
        for (sid, ret) in &returned {
            assert!(
                *ret == Ok(true),
                "{sid}: the quiet body did not return: {ret:?}"
            );
        }

        for (sid, console, steps, prepared, refused, ran_bytes) in cases {
            let agent = prepared.context.paths.agent.clone();
            let receipt = prepared.context.paths.receipt.clone();
            assert!(prepared.context.paths.end.exists(), "{sid}: .end.json");
            if console {
                assert!(!agent.exists(), "{sid}: the agent record was removed");
                assert_eq!(
                    std::fs::read(&receipt).unwrap(),
                    refused,
                    "{sid}: the stored Refused projection was written"
                );
            } else {
                assert!(agent.exists(), "{sid}: the panic hook skips the retry");
                assert_eq!(
                    std::fs::read(&receipt).unwrap(),
                    ran_bytes,
                    "{sid}: the panic hook writes no projection"
                );
            }
            assert_eq!(steps.after_mint_refusals.load(Ordering::SeqCst), 0);
            assert!(prepared.guard.finish(0), "{sid}: revoked once already");
        }
    }

    /// Plan 126.1-84 (R6-C-IN-07): a `CTRL_CLOSE_EVENT` with both stale
    /// projections (`.receipt.json` and `.agent.json`) held for the whole
    /// window. The handler runs the stale retry without a pause and returns
    /// within the HANDLER-FIRST budget; the held projections remain and
    /// `.end.json` is written.
    #[test]
    fn close_event_stale_retry_within_budget() {
        let stub = spawn_stub(StubMode::Normal);
        let mut steps = TestSteps::new(&stub, &["hometown.example.com"]);
        let allowed = steps.allowed();
        let _serial = lock(&STALE_WARNING_SERIAL);
        let sid = "sess-close-stale";
        let prepared =
            prepare_agent_launch(&mut steps, &launch_req(3600, &["hometown"]), sid, &allowed)
                .unwrap();
        let refused = ran_then_refused(&steps, &prepared, sid);
        write_stale_agent_record(&prepared);
        let agent = prepared.context.paths.agent.clone();
        let receipt = prepared.context.paths.receipt.clone();
        let ran_bytes = std::fs::read(&receipt).unwrap();
        let hold_agent = crate::agent_session_files::scanner_hold(&agent);
        let hold_receipt = crate::agent_session_files::scanner_hold(&receipt);
        let logs = crate::test_links::capture_logs(|| {
            super::super::launch::reconcile_agent_projections(&prepared.context, Some(&refused));
        });
        assert!(prepared.context.projection_stale(), "{logs}");

        let slot = Arc::new(Mutex::new(Some(Arc::clone(&prepared.guard.ctx))));
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let start = Instant::now();
            let handled = ctrl_event_body(CTRL_CLOSE_EVENT, &slot, &Win32JobOps);
            let _ = tx.send((handled, start.elapsed()));
        });
        let budget = Duration::from_millis(CLOSE_HANDLER_FIRST_MILLIS as u64);
        let got = rx.recv_timeout(budget + Duration::from_secs(1));
        let agent_held = agent.exists();
        let receipt_now = std::fs::read(&receipt).unwrap();
        hold_agent.release();
        hold_receipt.release();
        let (handled, elapsed) = got.expect("the close handler did not return");
        assert!(handled);
        assert!(
            elapsed < budget + Duration::from_millis(250),
            "the close handler exceeded its budget: {elapsed:?}"
        );
        assert!(
            agent_held,
            "held for the whole window: the agent record remains"
        );
        assert_eq!(
            receipt_now, ran_bytes,
            "held for the whole window: the receipt projection remains"
        );
        assert!(prepared.context.paths.end.exists(), ".end.json written");
        assert!(
            end_key_revoked(&prepared.context.dir),
            "the end record says the key was not revoked"
        );
        assert_eq!(steps.after_mint_refusals.load(Ordering::SeqCst), 0);
        assert!(prepared.guard.finish(0), "revoked once already");
    }

    #[test]
    fn agent_wiring_allowlist_violation_refuses_before_dir_and_mint() {
        let stub = spawn_stub(StubMode::Normal);
        let mut steps = TestSteps::new(&stub, &["other.example.com"]);
        let allowed = steps.allowed();
        let err = prepare_agent_launch(
            &mut steps,
            &launch_req(3600, &["hometown"]),
            "sess-wire-2",
            &allowed,
        )
        .map(|_| ())
        .unwrap_err();
        assert!(err.to_string().contains("allowlist"), "{err}");
        assert!(steps.log.is_empty(), "no step may run: {:?}", steps.log);
        assert_eq!(stub.exchange_calls(), 0, "zero stub exchange calls");
    }

    #[test]
    fn agent_wiring_directory_failure_refuses_before_mint() {
        let stub = spawn_stub(StubMode::Normal);
        let mut steps = TestSteps::new(&stub, &["hometown.example.com"]);
        steps.fail_dir = true;
        let allowed = steps.allowed();
        assert!(prepare_agent_launch(
            &mut steps,
            &launch_req(3600, &["hometown"]),
            "sess-wire-3",
            &allowed
        )
        .is_err());
        assert_eq!(steps.log, vec!["dir"]);
        assert_eq!(stub.exchange_calls(), 0);
    }

    #[test]
    fn agent_wiring_mint_failure_emits_refusal_and_never_starts_proxy() {
        let stub = spawn_stub(StubMode::Http500);
        let mut steps = TestSteps::new(&stub, &["hometown.example.com"]);
        let allowed = steps.allowed();
        let err = prepare_agent_launch(
            &mut steps,
            &launch_req(3600, &["hometown"]),
            "sess-wire-4",
            &allowed,
        )
        .map(|_| ())
        .unwrap_err();
        assert!(
            matches!(err, NonoError::LayerAttestationFailed { .. }),
            "{err:?}"
        );
        assert_eq!(steps.log, vec!["dir", "mint", "refusal"]);
        assert_eq!(steps.refusal_had_dir, Some(true));
        assert_eq!(stub.revoke_calls(), 0, "no key, so no revoke");
        // The proxy never ran, so the caps never became ProxyOnly.
        assert!(!matches!(
            steps.caps.network_mode(),
            nono::NetworkMode::ProxyOnly { .. }
        ));
    }

    #[test]
    fn agent_wiring_proxy_failure_after_mint_revokes_and_records_end() {
        let stub = spawn_stub(StubMode::Normal);
        let mut steps = TestSteps::new(&stub, &["hometown.example.com"]);
        steps.fail_proxy = true;
        let allowed = steps.allowed();
        assert!(prepare_agent_launch(
            &mut steps,
            &launch_req(3600, &["hometown"]),
            "sess-wire-5",
            &allowed
        )
        .is_err());
        assert_eq!(steps.log, vec!["dir", "mint", "proxy"]);
        assert_eq!(stub.revoke_calls(), 1, "the guard's Drop revoked the key");
        assert_eq!(
            steps.after_mint_refusals.load(Ordering::SeqCst),
            1,
            "plan 20: the post-mint refusal is recorded from the guard"
        );
        let end = steps
            .sink
            .path()
            .join("sess-wire-5")
            .join("sess-wire-5.end.json");
        let v: serde_json::Value = serde_json::from_slice(&std::fs::read(end).unwrap()).unwrap();
        assert_eq!(v["key_revoked"], true);
    }

    /// C1/C2: the env URL port is the proxy's bound port AND the context port;
    /// the record paths in the env are the context's paths (REQ-END-25).
    #[test]
    fn agent_proxy_env_port_matches_context_port() {
        let stub = spawn_stub(StubMode::Normal);
        let mut steps = TestSteps::new(&stub, &["hometown.example.com"]);
        let allowed = steps.allowed();
        let p = prepare_agent_launch(
            &mut steps,
            &launch_req(3600, &["hometown"]),
            "sess-wire-6",
            &allowed,
        )
        .unwrap();
        let bound = p.proxy.handle.as_ref().unwrap().port;
        assert_eq!(p.context.proxy_port, bound);
        let url = env_value(&p.proxy.env_vars, "NONO_SERVICE_HOMETOWN_URL").unwrap();
        assert_eq!(
            url,
            format!("http://127.0.0.1:{}/svc/hometown", p.context.proxy_port)
        );
        assert_eq!(
            env_value(&p.record_env, "NONO_RECEIPT_PATH").unwrap(),
            child_visible_path(p.context.paths.receipt.to_str().unwrap())
        );
        assert_eq!(
            env_value(&p.record_env, "NONO_AGENT_RECORD_PATH").unwrap(),
            child_visible_path(p.context.paths.agent.to_str().unwrap())
        );
        for (_, v) in &p.record_env {
            assert!(
                !v.starts_with(r"\?\"),
                "a short plain disk path must reach the child in plain drive form: {v}"
            );
        }
        assert_eq!(p.record_env.len(), 2);
        assert!(matches!(
            steps.caps.network_mode(),
            nono::NetworkMode::ProxyOnly { port, .. } if *port == bound
        ));
        p.guard.finish(0);
    }

    #[test]
    fn agent_wiring_env_has_only_inject_on_services() {
        let stub = spawn_stub(StubMode::Normal);
        let mut steps = TestSteps::new(&stub, &["hometown.example.com"]);
        let allowed = steps.allowed();
        let p = prepare_agent_launch(
            &mut steps,
            &launch_req(3600, &["hometown"]),
            "sess-wire-7",
            &allowed,
        )
        .unwrap();
        // services has gateway AND hometown, inject_on only hometown.
        let names: Vec<&str> = p
            .proxy
            .env_vars
            .iter()
            .map(|(k, _)| k.as_str())
            .filter(|k| k.starts_with("NONO_SERVICE_"))
            .collect();
        assert_eq!(names, vec!["NONO_SERVICE_HOMETOWN_URL"]);
        assert_eq!(p.context.injected_on, vec![ServiceId::Hometown]);
        assert!(!p.context.direct_gateway);
        p.guard.finish(0);

        // Perturbation: adding gateway to inject_on adds exactly its var.
        let stub2 = spawn_stub(StubMode::Normal);
        let mut steps2 = TestSteps::new(&stub2, &["hometown.example.com", "gateway.example.com"]);
        let allowed2 = steps2.allowed();
        let p2 = prepare_agent_launch(
            &mut steps2,
            &launch_req(3600, &["gateway", "hometown"]),
            "sess-wire-8",
            &allowed2,
        )
        .unwrap();
        assert!(env_value(&p2.proxy.env_vars, "NONO_SERVICE_GATEWAY_URL").is_some());
        assert!(p2.context.direct_gateway);
        p2.guard.finish(0);
    }

    #[test]
    fn agent_wiring_denied_env_names_the_user_key_variable() {
        let stub = spawn_stub(StubMode::Normal);
        let mut steps = TestSteps::new(&stub, &["hometown.example.com"]);
        let allowed = steps.allowed();
        let p = prepare_agent_launch(
            &mut steps,
            &launch_req(3600, &["hometown"]),
            "sess-wire-9",
            &allowed,
        )
        .unwrap();
        assert_eq!(
            p.context.denied_env,
            vec!["NONO_TEST_AGENT_USER_KEY_126_1".to_string()]
        );
        p.guard.finish(0);
    }

    #[test]
    fn agent_wiring_no_key_material_in_context_or_child_env() {
        let stub = spawn_stub(StubMode::Sentinel);
        let mut steps = TestSteps::new(&stub, &["hometown.example.com"]);
        let allowed = steps.allowed();
        let p = prepare_agent_launch(
            &mut steps,
            &launch_req(3600, &["hometown"]),
            "sess-wire-10",
            &allowed,
        )
        .unwrap();
        let mut seen = format!("{:?}", p.context);
        for (k, v) in p.record_env.iter() {
            seen.push_str(&format!("{k}={v}"));
        }
        for (k, v) in p.proxy.env_vars.iter() {
            seen.push_str(&format!("{k}={v}"));
        }
        assert!(!seen.contains(SENTINEL_AGENT_KEY), "agent key leaked");
        assert!(!seen.contains(SENTINEL_USER_KEY), "user key leaked");
        p.guard.finish(0);
    }

    /// D-14: nothing in the daemon code (or its binary) can reach the agent
    /// launch wiring.
    #[test]
    fn agent_wiring_unreachable_from_daemon_code() {
        let daemon = [
            include_str!("../agent_daemon/mod.rs"),
            include_str!("../bin/nono-agentd.rs"),
        ];
        for src in daemon {
            for needle in [
                "prepare_agent_launch",
                "mint_agent_session",
                "agent_session::",
                "AgentKeySession",
            ] {
                assert!(!src.contains(needle), "daemon references {needle}");
            }
        }
    }
}
