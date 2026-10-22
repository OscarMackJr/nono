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
//! Nothing in this module logs key material, user-key URIs or response bodies.

// WIRING-TODO(126.1-10): remove when execution_runtime consumes this (plan 126.1-12 asserts it is gone).
#![cfg_attr(not(test), allow(dead_code))]

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use nono::{
    AgentId, KeyId, NonoError, PurposeId, Result, ServiceId, SessionEndRecord,
    END_RECORD_SCHEMA_VERSION,
};
use nono_proxy::agent_key::{AgentKeyClient, AgentKeyError, KeyMaterial, MintRequest, MintedKey};
use windows_sys::Win32::Foundation::BOOL;
use windows_sys::Win32::System::Console::{
    SetConsoleCtrlHandler, CTRL_BREAK_EVENT, CTRL_CLOSE_EVENT, CTRL_C_EVENT, CTRL_LOGOFF_EVENT,
    CTRL_SHUTDOWN_EVENT,
};

use crate::agent_session_files::{SessionDir, SessionPaths};
use crate::profile::agent::{AgentLaunchRequest, ValidatedAgent};

/// Layer name carried in refusal errors.
const LAYER: &str = "AgentKeyInjection";

/// Short timeout for the revoke on teardown paths (T-126.1-44).
const REVOKE_TIMEOUT: Duration = Duration::from_secs(4);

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

/// Production entry: load the user key (D-08), derive the exchange URL (D-09),
/// mint, validate, and install the console control handler.
///
/// `base_url_override` is the HKLM `AgentKeyExchangeUrl` value, read by the
/// caller through [`nono::read_agent_key_exchange_url`].
///
/// # Errors
///
/// The keystore error when the user key cannot be loaded, a
/// `NonoError::PolicyLoadFailed` for a malformed override, otherwise a
/// `NonoError::LayerAttestationFailed` for every mint-time refusal. In all
/// cases no process exists yet and the launch must abort (D-07).
pub(crate) fn mint_agent_session(
    req: &AgentLaunchRequest,
    user_key_uri: &str,
    base_url_override: Option<String>,
) -> Result<MintedSession> {
    let user_key =
        nono::keystore::load_secret_by_ref(nono::keystore::DEFAULT_SERVICE, user_key_uri)?;
    let base = exchange_base_url(&req.agent, base_url_override.as_deref())?;
    let client = AgentKeyClient::new(base, user_key).map_err(|e| mint_failed(&e))?;
    let minted = mint_with_client(&Arc::new(client), req, system_now_unix)?;
    install_ctrl_handler();
    Ok(minted)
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

/// State shared by `finish`, `Drop` and the console control handler.
struct RevokeCtx {
    client: Arc<AgentKeyClient>,
    key_id: KeyId,
    target: Mutex<Option<EndTarget>>,
    /// Serialises concurrent triggers so a late caller observes the outcome.
    run_lock: Mutex<()>,
    /// Set by the first trigger; later triggers never revoke again.
    done: AtomicBool,
    revoked: AtomicBool,
}

static REVOKE_CTX: OnceLock<Mutex<Option<Arc<RevokeCtx>>>> = OnceLock::new();
static HANDLER_INSTALLED: AtomicBool = AtomicBool::new(false);

fn slot() -> &'static Mutex<Option<Arc<RevokeCtx>>> {
    REVOKE_CTX.get_or_init(|| Mutex::new(None))
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Revoke at most once and record the outcome. Returns whether the key is
/// revoked (by this or an earlier trigger).
fn run_revoke_once(ctx: &RevokeCtx) -> bool {
    let _serial = lock(&ctx.run_lock);
    if ctx
        .done
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return ctx.revoked.load(Ordering::SeqCst);
    }
    let revoked = revoke_blocking(&ctx.client, &ctx.key_id.to_string());
    ctx.revoked.store(revoked, Ordering::SeqCst);
    if revoked {
        tracing::debug!("agent key revoked");
    } else {
        tracing::warn!("agent key revoke failed; the key stays valid until its TTL expires");
    }
    match lock(&ctx.target).as_ref() {
        Some(target) => {
            let record = SessionEndRecord {
                schema_version: END_RECORD_SCHEMA_VERSION,
                session_id: target.session_id.clone(),
                key_id: ctx.key_id,
                key_revoked: revoked,
                ended_at_unix: system_now_unix_or_zero(),
            };
            if let Err(e) = target.dir.write_end_json(&record) {
                tracing::warn!("agent end record not written: {e}");
            }
        }
        None => {
            tracing::warn!("agent end record skipped: no session directory");
        }
    }
    revoked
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
            run_lock: Mutex::new(()),
            done: AtomicBool::new(false),
            revoked: AtomicBool::new(false),
        });
        *lock(slot()) = Some(Arc::clone(&ctx));
        Self {
            ctx,
            finished: false,
        }
    }

    /// Tell the guard where to write `.end.json`. Until this is called (a
    /// failure before the session directory exists) the revoke still runs and
    /// the end record is skipped with a warning.
    pub(crate) fn attach_session(&self, session_id: &str, dir: SessionDir) {
        *lock(&self.ctx.target) = Some(EndTarget {
            session_id: session_id.to_string(),
            dir,
        });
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

impl Drop for AgentKeySession {
    fn drop(&mut self) {
        if !self.finished {
            run_revoke_once(&self.ctx);
        }
        let mut guard = lock(slot());
        if guard.as_ref().is_some_and(|c| Arc::ptr_eq(c, &self.ctx)) {
            *guard = None;
        }
    }
}

// ---------------------------------------------------------------------------
// Console control handler
// ---------------------------------------------------------------------------

/// What the console handler runs: revoke whatever session is registered in
/// `registered` (the process-global slot in production; a private slot in
/// tests, so parallel tests cannot revoke each other's sessions).
fn revoke_registered(registered: &Mutex<Option<Arc<RevokeCtx>>>) {
    let ctx = lock(registered).clone();
    if let Some(ctx) = ctx {
        run_revoke_once(&ctx);
    }
}

/// Revokes on console termination events, then returns FALSE so the default
/// (and any other registered) handler still terminates the process.
unsafe extern "system" fn ctrl_handler(ctrl_type: u32) -> BOOL {
    if matches!(
        ctrl_type,
        CTRL_C_EVENT
            | CTRL_BREAK_EVENT
            | CTRL_CLOSE_EVENT
            | CTRL_LOGOFF_EVENT
            | CTRL_SHUTDOWN_EVENT
    ) {
        revoke_registered(slot());
    }
    0
}

/// Register [`ctrl_handler`] once per process.
fn install_ctrl_handler() {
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
    pub(crate) paths: SessionPaths,
    /// Env var names the child must not inherit (`env://` user-key source).
    pub(crate) denied_env: Vec<String>,
}

impl AgentSessionContext {
    pub(crate) fn new(
        minted: &MintedSession,
        req: &AgentLaunchRequest,
        session_id: &str,
        proxy_port: u16,
        paths: SessionPaths,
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
            paths,
            denied_env,
        }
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
        let err = mint_with_client(&client, &launch_req(3600, &["hometown"]), real_now)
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
        let minted = mint_with_client(&client, &launch_req(3600, &["hometown"]), real_now).unwrap();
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
        let m1 = mint_with_client(&client, &launch_req(3600, &["hometown"]), real_now).unwrap();
        let m2 = mint_with_client(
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
        let err = mint_with_client(&client, &launch_req(3600, &["hometown"]), real_now)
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
        let err = mint_with_client(&client, &launch_req(3600, &["hometown"]), || {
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
        let err = mint_with_client(&client, &launch_req(60, &["hometown"]), real_now)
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
        let minted = mint_with_client(&client, &launch_req(3600, &["hometown"]), real_now).unwrap();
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

    fn guard_for(stub: &PopeyeStub) -> AgentKeySession {
        AgentKeySession::register(client_for(stub), KeyId::parse(KID).unwrap())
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
        guard.attach_session("sess-end-1", dir.clone());
        assert!(guard.finish(7));
        assert_eq!(stub.revoke_calls(), 1);
        let v = read_end(&dir);
        assert_eq!(v["key_revoked"], true);
        assert_eq!(v["key_id"], KID);
        assert_eq!(v["session_id"], "sess-end-1");
        assert!(v["ended_at_unix"].as_u64().unwrap() > 0);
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
        guard.attach_session("sess-end-2", dir.clone());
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
        revoke_registered(&private_slot);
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
        let minted = mint_with_client(&client, &launch_req(3600, &["hometown"]), real_now).unwrap();
        let dbg = format!("{:?} {:?} {:?}", minted, minted.guard, client);
        assert!(!dbg.contains(SENTINEL_AGENT_KEY));
        assert!(!dbg.contains(SENTINEL_USER_KEY));
    }

    #[test]
    fn agent_end_record_no_fallback_to_user_key_in_source() {
        let src = include_str!("agent_session.rs");
        let body = src.split("#[cfg(test)]").next().unwrap();
        for line in body.lines() {
            let t = line.trim();
            if t.starts_with("//") {
                continue;
            }
            assert!(
                !t.to_ascii_lowercase().contains("fallback"),
                "unexpected fallback code: {t}"
            );
        }
    }
}
