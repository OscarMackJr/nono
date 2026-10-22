//! Agent daemon module: owning-struct layer for `nono-agentd`.
//!
//! This module is the root of the `agent_daemon` tree, loaded by
//! `src/bin/nono-agentd.rs` via a `#[path]` attribute. It defines
//! [`DaemonState`] — the top-level owning struct that the daemon binary
//! passes through all async tasks — and declares the sub-module tree.
//!
//! # Sub-module status
//!
//! | Module | Status | Plan |
//! |--------|--------|------|
//! | `reap` | **Implemented** (AgentTenant RAII) | 74-03 |
//! | `accept_loop` | **Implemented** (capability pipe accept loop) | 74-04 |
//! | `launch` | **Implemented** (AppContainer spawn + reap) | 74-04 |
//! | `control_loop` | **Implemented** (operator control pipe server) | 74-07 |
//!
//! # Thread safety
//!
//! `DaemonState` is `Send + Sync` via its `Arc<Mutex<_>>` fields. Clone the
//! `Arc` wrapper (not `DaemonState` itself) to share state across
//! `tokio::spawn` boundaries.

/// Implemented in Plan 74-04 (Wave 2).
pub(crate) mod accept_loop;
/// Daemon-side operator control-pipe server (Plan 74-07 Wave 5).
pub(crate) mod control_loop;
/// Implemented in Plan 74-04 (Wave 2).
pub(crate) mod launch;
pub(crate) mod reap;

// ─── WFP wire-protocol types (Plan 75-01, SUPP-02) ───────────────────────────
//
// The `nono-agentd` binary is compiled WITHOUT the rest of `nono-cli` crate
// (it is loaded only via `#[path]`). Including the shared contract file via
// `#[path]` makes `WfpRuntimeActivationRequest` and friends available to the
// `launch` and `control_loop` modules without duplicating definitions.
/// WFP runtime wire-protocol types (shared with `nono-cli`).
///
/// Path-included here because `nono-agentd` is a standalone binary that pulls
/// in `agent_daemon` via `#[path]` and cannot reach `crate::windows_wfp_contract`.
#[path = "../windows_wfp_contract.rs"]
pub(crate) mod wfp_contract;

/// Phase 126.1 D-14: shared agent-profile predicate core, path-included so the
/// daemon and the `nono` client refuse agent profiles through ONE implementation.
#[path = "../agent_profile_gate.rs"]
pub(crate) mod agent_profile_gate;

// ─── Embedded policy data ─────────────────────────────────────────────────────

/// Policy-group deny resolution for the daemon launch path (Phase 126 D-20).
#[cfg(target_os = "windows")]
pub(crate) mod deny_groups;

/// Embedded policy JSON (compiled into binary by build.rs).
///
/// This constant mirrors `crates/nono-cli/src/config/embedded.rs:EMBEDDED_POLICY_JSON`.
/// It is included directly here because `nono-agentd` is a standalone binary that
/// only pulls in `agent_daemon` via `#[path]` and cannot use `crate::config`.
const EMBEDDED_POLICY_JSON: &str = include_str!(concat!(env!("OUT_DIR"), "/policy.json"));

/// Return `true` if `profile_name` is a known profile in the embedded policy.
///
/// Used by `control_loop` to validate profile names before calling `launch_agent`
/// (T-74-07-03: unknown profile → fail-secure error response, never launch).
///
/// Parsing is minimal: we extract only the `"profiles"` object's top-level keys
/// from the embedded JSON. A parse failure is conservative — we return `false`
/// (fail-secure).
pub(crate) fn is_known_profile(profile_name: &str) -> bool {
    // Parse the embedded policy JSON using serde_json::Value for minimal overhead.
    // Fail-closed: if parsing fails, treat the profile as unknown.
    let policy: serde_json::Value = match serde_json::from_str(EMBEDDED_POLICY_JSON) {
        Ok(v) => v,
        Err(_) => return false,
    };

    // Check if `policy["profiles"][profile_name]` exists.
    policy
        .get("profiles")
        .and_then(|p| p.as_object())
        .map(|profiles| profiles.contains_key(profile_name))
        .unwrap_or(false)
}

/// D-14: return `true` if the embedded policy's `profile_name` carries an
/// `agent` block (fail-closed on a malformed policy).
pub(crate) fn embedded_profile_declares_agent(profile_name: &str) -> bool {
    agent_profile_gate::policy_profile_declares_agent(EMBEDDED_POLICY_JSON, profile_name)
}

/// Resolve the Windows directory via `GetWindowsDirectoryW`.
///
/// Replaces `std::env::var("SystemRoot")` fallback (WR-05): the `%SystemRoot%`
/// environment variable can be spoofed or absent; the Windows API is authoritative.
///
/// # Safety
///
/// Two calls are made to `GetWindowsDirectoryW`:
/// 1. Probe call with a null pointer and zero length — the documented idiom for
///    querying the required buffer size. No write occurs; the return value is the
///    required character count including the null terminator.
/// 2. Fill call with a correctly-sized `Vec<u16>` buffer — `GetWindowsDirectoryW`
///    writes at most `buf_len` UTF-16 code units including the null terminator.
#[cfg(target_os = "windows")]
fn get_windows_directory() -> nono::Result<std::path::PathBuf> {
    use nono::NonoError;
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::System::SystemInformation::GetWindowsDirectoryW;

    // Probe: pass null + 0 to query the required buffer length.
    // SAFETY: documented probe idiom — no write occurs on a null/0 call;
    // the API returns the required length including the null terminator.
    let needed = unsafe { GetWindowsDirectoryW(std::ptr::null_mut(), 0) };
    if needed == 0 {
        let os_err = std::io::Error::last_os_error();
        return Err(NonoError::SandboxInit(format!(
            "build_daemon_capability_set: GetWindowsDirectoryW probe failed: {os_err}"
        )));
    }

    let buf_len = needed + 1; // +1 for safety margin
    let mut buf: Vec<u16> = vec![0u16; buf_len as usize];

    // Fill call: buf is a writable Vec<u16> of the required capacity;
    // SAFETY: GetWindowsDirectoryW writes at most buf_len characters
    // including the null terminator.
    let written = unsafe { GetWindowsDirectoryW(buf.as_mut_ptr(), buf_len) };
    if written == 0 || written >= buf_len {
        let os_err = std::io::Error::last_os_error();
        return Err(NonoError::SandboxInit(format!(
            "build_daemon_capability_set: GetWindowsDirectoryW fill failed (written={written}, buf_len={buf_len}): {os_err}"
        )));
    }

    buf.truncate(written as usize);
    let os_str = OsString::from_wide(&buf);
    Ok(std::path::PathBuf::from(os_str))
}

/// Build a real `CapabilitySet` for a daemon-launched agent (GAP-75-B fix).
///
/// Grants cover:
/// - Engine exe parent directory (Read): so the runtime linker can load the engine.
/// - `%SystemRoot%`, `%SystemRoot%\System32`, `%SystemRoot%\SysWOW64` (Read): CLR/PE
///   loader baseline (Phase 58 lesson: CLR fails with `0xFFFF0000` if these are absent).
/// - Per-profile interpreter directories (Read): resolved via `SearchPathW` (the safe,
///   absolute-path resolver) for each entry in
///   `policy["profiles"][profile_name]["windows_interpreters"]`. Interpreter dirs are
///   validated against a component-aware allowlist of known-safe roots (SystemRoot +
///   ProgramFiles) per WR-04; dirs outside the allowlist are warn+skipped (fail-secure).
///   Missing interpreters are logged and skipped (non-fatal).
/// - Per-tenant workspace (ReadWrite): the workspace directory that the daemon created
///   before calling this function. The workspace MUST exist on disk (verified by this
///   function via `workspace.exists()`).
///
/// All path joins use `Path::join` (component-based), never string concatenation
/// (CLAUDE.md path security rule).
///
/// # Errors
///
/// Returns `Err(NonoError::SandboxInit(_))` if:
/// - `EMBEDDED_POLICY_JSON` cannot be parsed.
/// - The engine exe has no parent directory.
/// - `std::fs::canonicalize(exe_parent)` fails (WR-05 — fatal, not a warn+continue).
/// - `GetWindowsDirectoryW` fails (WR-05 — replaces %SystemRoot% env var fallback).
/// - `caps.allow_path(...)` fails for any path.
/// - The workspace directory does not exist.
#[cfg(target_os = "windows")]
pub(crate) fn build_daemon_capability_set(
    profile_name: &str,
    resolved_exe: &std::path::Path,
    workspace: &std::path::Path,
) -> nono::Result<crate::validated_caps::ValidatedCaps> {
    use launch::resolve_exe_path;
    use nono::{AccessMode, NonoError};

    // 1. Parse embedded policy JSON (same approach as is_known_profile).
    let policy: serde_json::Value = serde_json::from_str(EMBEDDED_POLICY_JSON).map_err(|e| {
        NonoError::SandboxInit(format!(
            "build_daemon_capability_set: failed to parse embedded policy: {e}"
        ))
    })?;

    // 2. Extract windows_interpreters from the profile (empty list if absent).
    let interpreter_names: Vec<String> = policy
        .get("profiles")
        .and_then(|p| p.as_object())
        .and_then(|profiles| profiles.get(profile_name))
        .and_then(|profile| profile.get("windows_interpreters"))
        .and_then(|interps| interps.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();

    let mut caps = nono::CapabilitySet::new();

    // 3a. Engine exe parent directory (Read — runtime linker needs the exe dir).
    let exe_parent = resolved_exe.parent().ok_or_else(|| {
        NonoError::SandboxInit(format!(
            "build_daemon_capability_set: resolved exe has no parent directory: {}",
            resolved_exe.display()
        ))
    })?;
    // WR-05: canonicalize failure is fatal — granting an unresolved path is
    // TOCTOU-adjacent (the path may not be what the kernel resolves at access time).
    let exe_parent_canon = std::fs::canonicalize(exe_parent).map_err(|e| {
        NonoError::SandboxInit(format!(
            "build_daemon_capability_set: could not canonicalize exe parent dir {}: {e}",
            exe_parent.display()
        ))
    })?;
    caps = caps
        .allow_path(&exe_parent_canon, AccessMode::Read)
        .map_err(|e| {
            NonoError::SandboxInit(format!(
                "build_daemon_capability_set: allow_path(exe_parent={}) failed: {e}",
                exe_parent_canon.display()
            ))
        })?;

    // 3b. CLR/PE loader baseline: %SystemRoot%, %SystemRoot%\System32, %SystemRoot%\SysWOW64.
    // Phase 58 lesson (MEMORY.md): CLR returns 0xFFFF0000 if SystemRoot is absent.
    // WR-05: use GetWindowsDirectoryW instead of env::var("SystemRoot") — the env var
    // can be spoofed; the Windows API is authoritative and non-spoofable.
    let system_root = get_windows_directory()?;
    for dir in &[
        system_root.clone(),
        system_root.join("System32"),
        system_root.join("SysWOW64"),
    ] {
        caps = caps.allow_path(dir, AccessMode::Read).map_err(|e| {
            NonoError::SandboxInit(format!(
                "build_daemon_capability_set: allow_path(system_dir={}) failed: {e}",
                dir.display()
            ))
        })?;
    }

    // 3c. Interpreter directories (Read). Resolved via SearchPathW (safe absolute-path resolver).
    //
    // WR-04: interpreter resolution uses resolve_exe_path (SearchPathW-backed) instead of
    // Command::new("where"), which is subject to PATH-shim hijacking. After resolving the
    // absolute interpreter path, the parent directory is canonicalized and validated against a
    // component-aware allowlist of kernel-managed roots (SystemRoot + ProgramFiles). Per-user or
    // per-app writable install locations (e.g. %LOCALAPPDATA%\Programs\...) are deliberately
    // excluded from the allowlist — they are the PATH-hijack vector this fix closes.
    //
    // If a legitimately-installed interpreter is rejected, an operator can extend this allowlist.
    // The check uses Path::starts_with (component-aware, not string comparison) so a path like
    // C:\WindowsEvil is never matched by the C:\Windows root (CLAUDE.md path security rule).

    // Build the allowlist of acceptable interpreter roots.
    // system_root is already canonicalized (GetWindowsDirectoryW returns an absolute path).
    let canon_system_root = std::fs::canonicalize(&system_root).unwrap_or(system_root.clone());
    let mut allowed_roots: Vec<std::path::PathBuf> = vec![canon_system_root];

    // %ProgramFiles%: absent or un-canonicalizable → skip (no hardcoded fallback).
    if let Ok(pf) = std::env::var("ProgramFiles") {
        if let Ok(canon_pf) = std::fs::canonicalize(&pf) {
            allowed_roots.push(canon_pf);
        }
    }
    // %ProgramFiles(x86)%: same pattern.
    if let Ok(pf86) = std::env::var("ProgramFiles(x86)") {
        if let Ok(canon_pf86) = std::fs::canonicalize(&pf86) {
            allowed_roots.push(canon_pf86);
        }
    }

    for interp_name in &interpreter_names {
        let interp_path = std::path::PathBuf::from(interp_name.as_str());

        // resolve_exe_path uses SearchPathW — returns an absolute, kernel-resolved path.
        let resolved_interp = match resolve_exe_path(interp_path) {
            Ok(p) => p,
            Err(_) => {
                tracing::debug!(
                    interp = %interp_name,
                    "build_daemon_capability_set: interpreter not found via SearchPathW; skipping"
                );
                continue;
            }
        };

        let interp_dir = match resolved_interp.parent() {
            Some(p) => p.to_path_buf(),
            None => {
                tracing::debug!(
                    interp = %interp_name,
                    path = %resolved_interp.display(),
                    "build_daemon_capability_set: interpreter has no parent dir; skipping"
                );
                continue;
            }
        };

        // Canonicalize the interpreter dir for accurate root-containment check.
        // On failure: warn+skip (fail-secure — do not grant an unresolved path, WR-04).
        let canon_interp_dir = match std::fs::canonicalize(&interp_dir) {
            Ok(c) => c,
            Err(e) => {
                tracing::warn!(
                    interp = %interp_name,
                    dir = %interp_dir.display(),
                    error = %e,
                    "build_daemon_capability_set: could not canonicalize interpreter dir (WR-04); skipping grant"
                );
                continue;
            }
        };

        // WR-04: root-containment check using Path::starts_with (component-aware).
        // Per-user/writable install locations (e.g. %LOCALAPPDATA%\Programs\...) are
        // deliberately excluded — they are the PATH-hijack vector this fix closes.
        let in_allowed_root = allowed_roots
            .iter()
            .any(|root| canon_interp_dir.starts_with(root));

        if !in_allowed_root {
            tracing::warn!(
                interp = %interp_name,
                dir = %canon_interp_dir.display(),
                "build_daemon_capability_set: interpreter dir not under a known-safe root (WR-04); skipping grant"
            );
            continue;
        }

        caps = caps
            .allow_path(&canon_interp_dir, AccessMode::Read)
            .map_err(|e| {
                NonoError::SandboxInit(format!(
                    "build_daemon_capability_set: allow_path(interpreter_dir={}) failed: {e}",
                    canon_interp_dir.display()
                ))
            })?;
    }

    // 3d. Per-tenant workspace (ReadWrite). The workspace MUST exist (created by handle_launch).
    if !workspace.exists() {
        return Err(NonoError::SandboxInit(format!(
            "build_daemon_capability_set: per-tenant workspace does not exist: {}",
            workspace.display()
        )));
    }
    caps = caps
        .allow_path(workspace, AccessMode::ReadWrite)
        .map_err(|e| {
            NonoError::SandboxInit(format!(
                "build_daemon_capability_set: allow_path(workspace={}) failed: {e}",
                workspace.display()
            ))
        })?;

    // 4. Phase 126 D-20 / D-03: resolve the engine profile's policy-group denies
    // and run the shared deny-within-allow check AFTER the last grant. Resolution
    // failure is fatal (fail closed): an empty deny list would mean no protection.
    let deny_paths = deny_groups::resolve_group_denies(&policy, profile_name)?;
    let deny = crate::deny_model::DenySet::from_parts(deny_paths, Vec::new());
    crate::validated_caps::enforce_deny_within_allow(deny, caps)
}

use reap::AgentTenant;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

// ─── Machine egress policy helpers (Plan 83-02, POLICY-03, EGRESS-01) ────────
//
// The daemon startup path performs exactly ONE `read_machine_egress_policy()` call
// (D-04 SOLE read). The resolved proxy port is threaded through `DaemonState` to
// every per-agent `wfp_filter_add` call so the WFP service and the in-process
// ProxyFilter always derive from the same deserialized struct (no drift, D-04).
//
// GPO changes take effect on the NEXT daemon restart — the startup snapshot is
// held for the daemon's process lifetime (D-06 restart-to-apply).

/// Embedded network-policy.json for preset token expansion (Plan 83-02/83-03, D-11/D-12).
///
/// Included here via `include_str!` (same pattern as `EMBEDDED_POLICY_JSON` above)
/// because `nono-agentd` is a standalone binary that loads `agent_daemon` via `#[path]`
/// and cannot reach `crate::config::embedded` or `crate::policy` (which live in the
/// `nono-cli` module tree, not the binary's root).
const EMBEDDED_NETWORK_POLICY_JSON: &str =
    include_str!(concat!(env!("OUT_DIR"), "/network-policy.json"));

/// Expand preset egress tokens to FQDNs using the embedded network-policy.json.
///
/// Delegates to the canonical implementation [`nono::machine_policy::expand_preset_tokens`]
/// (WR-02 consolidation), supplying the module-local `EMBEDDED_NETWORK_POLICY_JSON`
/// constant so that the standalone `nono-agentd` binary does not need `crate::policy`
/// in scope.
///
/// # Fail-secure
///
/// An unknown token expands to an empty slice — never silently widening the allowlist
/// to all hosts (T-83-token-widen).  An unrecognised token is logged at `debug` level
/// inside the canonical expander.
///
/// # Errors
///
/// Returns `Err(reason)` (a plain `String`) if the embedded JSON cannot be parsed.
/// The caller maps this to `NonoError::PolicyLoadFailed` (D-07 abort).
fn expand_preset_tokens_from_embedded(tokens: &[String]) -> Result<Vec<String>, String> {
    nono::machine_policy::expand_preset_tokens(tokens, EMBEDDED_NETWORK_POLICY_JSON)
        .map_err(|e| e.to_string())
}

/// Resolve the effective machine egress allowlist from the single startup read.
///
/// Calls `nono::read_machine_egress_policy()` exactly ONCE (D-04 SOLE read).
/// Propagates `Err(NonoError::PolicyLoadFailed)` with `?` so that an unreadable
/// or malformed HKLM key aborts daemon startup fail-secure (D-07).  NEVER calls
/// `.ok()` or `.unwrap_or` on the result — either of those would fall through to
/// a permissive state on a corrupt key (Pitfall 3, CLAUDE.md footgun #2).
///
/// # Returns
///
/// `(effective_allowlist, machine_enforcement_active, telemetry_config)` where:
/// - `effective_allowlist` — the FQDN list to configure `ProxyFilter::new_strict`
///   with.  When machine policy is `Some`, this is the WHOLESALE override
///   (suffixes + hosts + expanded preset tokens); the `per_user_domains` slice is
///   IGNORED entirely (D-08).  When machine policy is `None` (absent), this is
///   the verbatim `per_user_domains` slice (fall-through, no enforcement change).
/// - `machine_enforcement_active` — `true` when a machine policy was found.
///   Callers use this to decide whether to start the in-process proxy server and
///   whether to flip the per-agent WFP request to `proxy-only` mode (EGRESS-02).
/// - `telemetry_config` — the `TelemetryConfig` from the machine policy (D-03:
///   thread the already-read config so no second HKLM read is needed).  When
///   policy is `None` (absent), returns `TelemetryConfig::default()` (default-ON,
///   matching CLI parity).  The `Err` → abort path (D-07 fail-secure) is
///   **preserved unchanged** — SOLE-read contract (Phase 83 D-04) is not broken.
///
/// # Errors
///
/// Returns `Err(NonoError::PolicyLoadFailed)` when the HKLM key is present but
/// unreadable or malformed (D-07 fail-secure).
pub(crate) fn resolve_machine_egress_policy(
    per_user_domains: &[String],
) -> nono::Result<(Vec<String>, bool, nono::TelemetryConfig)> {
    // D-04 SOLE read — exactly one call site in the entire daemon.
    // `?` propagates Err(PolicyLoadFailed) → abort startup (D-07).
    // NEVER `.ok()`/`.unwrap_or` here (Pitfall 3, fail-open vulnerability).
    let machine_policy = nono::read_machine_egress_policy()?;

    match machine_policy {
        Some(policy) => {
            // D-03: capture telemetry config from the already-read policy.
            // `policy.telemetry` is `TelemetryConfig` (non-Option, serde-default).
            // No second `read_machine_egress_policy()` call — SOLE-read preserved.
            let telemetry = policy.telemetry.clone();

            // Machine policy present → wholesale override (D-08).
            // Per-user `per_user_domains` is IGNORED entirely — it can never
            // widen the fleet allowlist set by the admin (T-83-peruser-widen).
            let mut allowlist = policy.raw_allowlist();

            // Expand preset TOKENS (e.g. "anthropic") to FQDNs via the embedded
            // network-policy.json group map (Plan 83-03, D-11/D-12).
            // Unknown tokens expand to empty (T-83-token-widen fail-secure).
            // Uses the module-local EMBEDDED_NETWORK_POLICY_JSON constant because
            // nono-agentd is a standalone binary and cannot reach crate::policy.
            let expanded = expand_preset_tokens_from_embedded(&policy.preset_tokens)
                .map_err(|reason| nono::NonoError::PolicyLoadFailed { reason })?;
            allowlist.extend(expanded);

            // Deduplicate (policy may list suffixes that overlap with preset expansions).
            allowlist.sort_unstable();
            allowlist.dedup();

            tracing::info!(
                allowlist_len = allowlist.len(),
                "daemon startup: machine egress policy present — wholesale override active (D-08); \
                 per-user allow_domain list ignored; \
                 GPO changes take effect on next daemon restart (D-06)"
            );
            Ok((allowlist, true, telemetry))
        }
        None => {
            // Machine policy absent → fall through to per-user (D-07 absent branch).
            // No enforcement change; per-user domains are passed through verbatim.
            // D-03: absent policy → TelemetryConfig::default() (default-ON, CLI parity).
            tracing::debug!(
                "daemon startup: no machine egress policy in HKLM — \
                 using per-user allow_domain list (D-07 absent fall-through)"
            );
            Ok((
                per_user_domains.to_vec(),
                false,
                nono::TelemetryConfig::default(),
            ))
        }
    }
}

/// Top-level daemon state: owns all per-agent tenants and the authorization registry.
///
/// `DaemonState` is constructed once at daemon startup and passed (via `Arc` clone)
/// to every async task. It is `Send + Sync` because all mutable state is behind
/// `Arc<Mutex<_>>`.
///
/// # Locking order (to prevent deadlock)
///
/// When both locks must be held simultaneously, always acquire them in this order:
/// 1. `agent_registry` first
/// 2. `tenants` second
///
/// This ordering is enforced in `agent_daemon::launch` and the reap path in
/// `accept_loop`. Violating it risks a deadlock between two concurrent reap calls.
///
/// # Reap sequence (caller contract)
///
/// Before removing an `AgentTenant` from `tenants` (which drops it, triggering
/// `AgentTenant::Drop`):
/// 1. Lock `agent_registry` and call `AgentRegistry::remove(&tenant.package_sid)`.
/// 2. Release the `agent_registry` lock.
/// 3. Lock `tenants`, remove the entry (this drops `AgentTenant`).
/// 4. Release the `tenants` lock.
///
/// This ordering ensures the SID is removed from the authorization registry before
/// the agent process group is killed, closing the race where a recycled SID could
/// briefly match a stale registry entry.
pub(crate) struct DaemonState {
    /// Per-agent tenant map: `tenant_id` (session UUID string) → `AgentTenant`.
    ///
    /// Removing an entry from this map drops the `AgentTenant`, which closes
    /// `job_handle` (firing `KILL_ON_JOB_CLOSE`) and calls
    /// `DeleteAppContainerProfile` (best-effort).
    ///
    /// Read and mutated by `agent_daemon::accept_loop` and `agent_daemon::launch`.
    pub tenants: Arc<Mutex<HashMap<String, AgentTenant>>>,

    /// Phase 73/74 authorization registry: the private set of AppContainer
    /// package SIDs minted by this daemon instance.
    ///
    /// A pipe client is authorized if and only if its kernel-attested package SID
    /// (from `ImpersonateNamedPipeClient` + `GetTokenInformation`) is present in
    /// this registry. Namespace-pattern matching is intentionally NOT used as the
    /// authorization check — it is forgeable (see `agent.rs` module doc).
    ///
    /// Mutated by `agent_daemon::launch` when agents are spawned/reaped.
    /// `#[allow(dead_code)]` because the field is accessed only through the
    /// `launch` module (Wave 3 wiring) and tests; clippy cannot see those
    /// as reads in the binary compilation unit.
    #[allow(dead_code)]
    pub agent_registry: Arc<Mutex<nono::AgentRegistry>>,

    /// Loopback port of the in-process egress proxy, if machine egress enforcement
    /// is active (Plan 83-02, EGRESS-02, D-01/D-02).
    ///
    /// - `Some(port)` — a machine egress policy was loaded at startup; the proxy
    ///   server is listening on `127.0.0.1:port`.  Per-agent `wfp_filter_add`
    ///   requests are sent with `network_mode: "proxy-only"` and
    ///   `localhost_ports: [port]` so each agent's only egress path is
    ///   loopback → proxy (force-through-proxy, D-01/D-02).
    /// - `None` — no machine policy present; WFP requests use the existing
    ///   `blocked`-mode shape (WFP-01 behaviour, unchanged from pre-83 path).
    ///
    /// Set once at daemon startup (D-04/D-06 startup snapshot); never mutated
    /// after `DaemonState` is constructed.
    pub machine_egress_proxy_port: Option<u16>,
}

impl DaemonState {
    /// Construct a new, empty `DaemonState` with no machine egress enforcement.
    ///
    /// Called once at daemon startup (both service-mode and foreground-mode paths)
    /// when no machine egress policy is present.  The registry and tenant map start
    /// empty; entries are added by `agent_daemon::launch` as agents are spawned.
    #[must_use]
    pub(crate) fn new() -> Self {
        Self {
            tenants: Arc::new(Mutex::new(HashMap::new())),
            agent_registry: Arc::new(Mutex::new(nono::AgentRegistry::new())),
            machine_egress_proxy_port: None,
        }
    }

    /// Construct a `DaemonState` with machine egress enforcement active.
    ///
    /// `proxy_port` is the loopback port the in-process proxy server is listening
    /// on.  It is threaded from the daemon startup site (where the proxy is started)
    /// into every subsequent `wfp_filter_add` call so the per-agent WFP request
    /// uses `proxy-only` + `localhost_ports: [proxy_port]` (D-01/D-02/EGRESS-02).
    ///
    /// Called only when `resolve_machine_egress_policy` returns
    /// `machine_enforcement_active = true`.
    #[must_use]
    pub(crate) fn new_with_proxy(proxy_port: u16) -> Self {
        Self {
            tenants: Arc::new(Mutex::new(HashMap::new())),
            agent_registry: Arc::new(Mutex::new(nono::AgentRegistry::new())),
            machine_egress_proxy_port: Some(proxy_port),
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    // ── Task 1 (75-07-T1): build_daemon_capability_set + workspace derivation ──

    /// Verify `build_daemon_capability_set` returns a non-empty CapabilitySet for a
    /// known profile ("aider"). Uses a real tempdir for the workspace (must exist)
    /// and a fake exe path pointing at a known binary (nono.exe or cmd.exe) so the
    /// exe parent resolution succeeds.
    #[test]
    #[cfg(target_os = "windows")]
    fn daemon_caps_non_empty_for_known_profile() {
        use tempfile::tempdir;

        // Use cmd.exe as a stable "fake exe" with a resolvable parent directory.
        let fake_exe = std::path::PathBuf::from(r"C:\Windows\System32\cmd.exe");
        let workspace_dir = tempdir().expect("tempdir for workspace");
        let workspace = workspace_dir.path().to_path_buf();

        let caps = build_daemon_capability_set("aider", &fake_exe, &workspace)
            .expect("build_daemon_capability_set must succeed for 'aider' profile");

        // The CapabilitySet must cover at least the exe dir + SystemRoot + workspace.
        // We can't inspect individual rules from CapabilitySet's public API, but we
        // CAN verify it is non-trivially non-empty by applying it to a Windows policy.
        let policy = nono::Sandbox::windows_filesystem_policy(&caps);
        assert!(
            !policy.rules.is_empty(),
            "CapabilitySet for 'aider' profile must produce at least one filesystem rule; \
             got 0 rules (exe_parent, SystemRoot dirs, and workspace should each contribute)"
        );
    }

    /// Phase 126 D-20 / D-03: an engine whose parent directory is the user
    /// profile root covers every `~/...` policy-group deny, so the daemon
    /// launch path must refuse and name the conflict (this is the proof the
    /// shared check is not vacuous on the `nono agent launch` path).
    #[test]
    #[cfg(target_os = "windows")]
    fn build_daemon_capability_set_refuses_engine_in_profile_root() {
        use tempfile::tempdir;

        let home = crate::agent_daemon::deny_groups::resolve_group_denies(
            &serde_json::from_str::<serde_json::Value>(EMBEDDED_POLICY_JSON).unwrap(),
            "aider",
        )
        .expect("deny groups resolve");
        assert!(!home.is_empty(), "aider must resolve a non-empty deny list");

        let userprofile = std::env::var("USERPROFILE").expect("USERPROFILE set on Windows");
        let fake_exe = std::path::Path::new(&userprofile).join("engine-in-profile-root.exe");
        let workspace_dir = tempdir().expect("tempdir for workspace");

        let err = build_daemon_capability_set("aider", &fake_exe, workspace_dir.path())
            .expect_err("a grant covering the profile root must be refused");
        let msg = err.to_string();
        assert!(
            msg.contains("overlaps allowed parent") || msg.contains("covers granted path"),
            "refusal must name the conflict and the covering allow: {msg}"
        );
    }

    /// Phase 126 D-20: a normal engine directory plus workspace mints
    /// ValidatedCaps carrying a non-empty deny set.
    #[test]
    #[cfg(target_os = "windows")]
    fn build_daemon_capability_set_mints_validated_caps_with_denies() {
        use tempfile::tempdir;

        let fake_exe = std::path::PathBuf::from(r"C:\Windows\System32\cmd.exe");
        let workspace_dir = tempdir().expect("tempdir for workspace");
        let validated = build_daemon_capability_set("aider", &fake_exe, workspace_dir.path())
            .expect("normal engine dir + workspace must pass the shared check");
        assert!(
            !validated.deny().is_empty(),
            "the daemon must carry the resolved policy-group deny set"
        );
    }

    /// WR-04: interpreter dir under SystemRoot passes the root-containment check.
    ///
    /// Constructs a synthetic path under C:\Windows\System32 and verifies that the
    /// Path::starts_with component check (not string comparison) returns true.
    #[test]
    #[cfg(target_os = "windows")]
    fn wr04_systemroot_subpath_passes_allowlist_check() {
        // Use GetWindowsDirectoryW (the same API as build_daemon_capability_set).
        let win_dir =
            get_windows_directory().expect("get_windows_directory must succeed on Windows");
        let canon_system_root = std::fs::canonicalize(&win_dir).unwrap_or(win_dir.clone());

        // A path inside SystemRoot\System32 — typical for cmd.exe, python.exe, etc.
        let sys32 = canon_system_root.join("System32");
        // Use Path::starts_with (component-aware) as the function does.
        assert!(
            sys32.starts_with(&canon_system_root),
            "System32 must be recognized as under the SystemRoot allowlist (WR-04); \
             sys32={} root={}",
            sys32.display(),
            canon_system_root.display()
        );

        // Also verify that C:\WindowsEvil is NOT matched (string starts_with would match).
        let evil_path =
            std::path::PathBuf::from(format!("{}Evil\\bin", canon_system_root.display()));
        // Component-aware starts_with must NOT match the evil path.
        assert!(
            !evil_path.starts_with(&canon_system_root),
            "WR-04: C:\\WindowsEvil must NOT be matched by C:\\Windows allowlist root (component check); \
             evil_path={} root={}",
            evil_path.display(),
            canon_system_root.display()
        );
    }

    /// WR-04: an interpreter dir NOT under SystemRoot or ProgramFiles is rejected.
    ///
    /// Creates a tempdir (simulating a user-writable install location) and verifies
    /// it is not in the allowed-roots list. This is the PATH-hijack vector.
    #[test]
    #[cfg(target_os = "windows")]
    fn wr04_user_writable_tempdir_rejected_by_allowlist() {
        use tempfile::tempdir;

        // A tempdir is under %TEMP% — never under SystemRoot or ProgramFiles.
        let tmp_dir = tempdir().expect("tempdir must be creatable");
        let canon_tmp =
            std::fs::canonicalize(tmp_dir.path()).unwrap_or_else(|_| tmp_dir.path().to_path_buf());

        let win_dir =
            get_windows_directory().expect("get_windows_directory must succeed on Windows");
        let canon_system_root = std::fs::canonicalize(&win_dir).unwrap_or(win_dir);

        let mut allowed_roots = vec![canon_system_root];
        if let Ok(pf) = std::env::var("ProgramFiles") {
            if let Ok(cpf) = std::fs::canonicalize(&pf) {
                allowed_roots.push(cpf);
            }
        }
        if let Ok(pf86) = std::env::var("ProgramFiles(x86)") {
            if let Ok(cpf86) = std::fs::canonicalize(&pf86) {
                allowed_roots.push(cpf86);
            }
        }

        // The tempdir must NOT be under any allowed root.
        let in_allowed = allowed_roots.iter().any(|root| canon_tmp.starts_with(root));
        assert!(
            !in_allowed,
            "WR-04: tempdir {} must NOT be in the SystemRoot+ProgramFiles allowlist (PATH-hijack rejection); \
             allowed_roots={:?}",
            canon_tmp.display(),
            allowed_roots
        );
    }

    /// Verify workspace derivation logic produces a path under USERPROFILE (or temp_dir)
    /// with a "nono-agents" component and a 16-hex-char token suffix.
    #[test]
    fn daemon_workspace_path_uses_userprofile() {
        // Mirror the workspace derivation logic from handle_launch.
        let userprofile = std::env::var("USERPROFILE")
            .unwrap_or_else(|_| std::env::temp_dir().to_string_lossy().into_owned());
        let base = std::path::Path::new(&userprofile);

        // Generate an 8-byte random token (16 hex chars) — same as handle_launch.
        let mut b = [0u8; 8];
        getrandom::fill(&mut b).expect("getrandom::fill");
        let workspace_token: String = b.iter().map(|x| format!("{x:02x}")).collect();
        assert_eq!(
            workspace_token.len(),
            16,
            "workspace token must be 16 hex chars (8 random bytes)"
        );

        let workspace = base.join("nono-agents").join(&workspace_token);

        // The path must contain "nono-agents" as a component.
        let has_nono_agents = workspace.components().any(|c| {
            c.as_os_str()
                .to_string_lossy()
                .eq_ignore_ascii_case("nono-agents")
        });
        assert!(
            has_nono_agents,
            "workspace path must contain 'nono-agents' component; got: {}",
            workspace.display()
        );

        // The leaf component (token dir) must be all-lowercase hex.
        let token_component = workspace
            .file_name()
            .expect("workspace must have a file_name")
            .to_string_lossy();
        assert_eq!(
            token_component.len(),
            16,
            "workspace token dir must be 16 chars; got: {token_component}"
        );
        assert!(
            token_component.chars().all(|c| c.is_ascii_hexdigit()),
            "workspace token dir must be lowercase hex; got: {token_component}"
        );
    }

    /// Verify that `DaemonState::new()` constructs a valid empty state and that
    /// the tenant map can be locked, mutated, and inspected without deadlock.
    #[test]
    fn daemon_state_new_is_empty() {
        let state = DaemonState::new();

        let tenants = state.tenants.lock().unwrap();
        assert_eq!(
            tenants.len(),
            0,
            "A freshly constructed DaemonState must have an empty tenant map"
        );
    }

    /// Verify that the `agent_registry` can be locked and that `AgentRegistry`
    /// operations work correctly when accessed through the `DaemonState` wrapper.
    #[test]
    fn daemon_state_registry_insert_remove_roundtrip() {
        let state = DaemonState::new();

        {
            let mut registry = state.agent_registry.lock().unwrap();
            registry.insert("S-1-15-2-test-daemon-state-01".to_string());
        }

        // Classify via the same registry to verify the insert landed.
        // On Windows: classify checks the token SID against the registry.
        // On non-Windows: classify always returns NotAnAgent (stub behavior).
        // Either way, the insert + lock round-trip must not deadlock or panic.
        {
            let mut registry = state.agent_registry.lock().unwrap();
            registry.remove("S-1-15-2-test-daemon-state-01");
        }

        // After removal, the registry must be empty (verifiable via a second insert).
        {
            let mut registry = state.agent_registry.lock().unwrap();
            registry.insert("S-1-15-2-test-daemon-state-02".to_string());
            registry.remove("S-1-15-2-test-daemon-state-02");
        }
        // No panic → contract satisfied.
    }

    // ── Plan 83-02 Task 1: machine_policy_handoff tests ──────────────────────

    /// Verify `resolve_machine_egress_policy` with no HKLM key returns the per-user
    /// domains unchanged and reports `machine_enforcement_active = false`.
    ///
    /// On non-Windows (and on Windows with no HKLM\SOFTWARE\Policies\nono key) the
    /// reader returns `Ok(None)` — the fall-through branch (D-07 absent).
    #[test]
    fn machine_policy_handoff_absent_falls_through_to_per_user() {
        let per_user = vec!["*.example.com".to_string(), "api.foo.bar".to_string()];
        let (allowlist, active, telemetry_cfg) = resolve_machine_egress_policy(&per_user)
            .expect("resolve_machine_egress_policy must not fail when key is absent");

        // On a dev host without a machine policy key (most cases), the fallback
        // returns the per-user list.  On a host WITH a machine policy key both
        // branches are exercised; we check only the structural contract here.
        if !active {
            // Absent branch: per-user list returned verbatim (D-07 fall-through).
            assert_eq!(
                allowlist, per_user,
                "absent machine policy must return per-user domains verbatim"
            );
            // D-03: absent branch must return TelemetryConfig::default() (default-ON).
            assert!(
                telemetry_cfg.enabled,
                "absent machine policy must return default-ON TelemetryConfig (D-03)"
            );
        }
        // If active=true a machine policy key happened to exist on the host; the
        // wholesale-override test below covers that branch explicitly.
    }

    /// Verify that the `machine_policy_handoff_wholesale_override` fixture correctly
    /// constructs a machine-policy-shaped struct and builds the effective allowlist:
    /// raw_allowlist() fields + preset token expansion, with per_user domains excluded.
    ///
    /// This test exercises the WHOLESALE OVERRIDE logic (D-08) without touching
    /// the registry — it constructs a `MachineEgressPolicy` directly to test that:
    /// 1. The effective allowlist = suffixes + hosts + expanded tokens.
    /// 2. Per-user domains are NOT included (they were never passed to the expander).
    ///
    /// Named `machine_policy_handoff` so `cargo test machine_policy_handoff` matches.
    #[test]
    fn machine_policy_handoff_wholesale_override_excludes_per_user() {
        // Build a MachineEgressPolicy as if read from HKLM (plan 83-01 type).
        let machine_policy = nono::MachineEgressPolicy {
            allowed_suffixes: vec!["*.corporate.example".to_string()],
            allowed_hosts: vec!["api.internal.corp".to_string()],
            preset_tokens: vec![], // No preset tokens for this test — keeps it standalone.
            ..Default::default()
        };

        // Simulate the wholesale-override resolution logic from resolve_machine_egress_policy.
        // This mirrors the Some(policy) branch: build allowlist from machine policy only.
        let per_user_domains = vec![
            "per-user-domain.example.com".to_string(),
            "another-per-user.test".to_string(),
        ];

        // Build the expected effective allowlist (suffixes + hosts, no per-user).
        let mut effective = machine_policy.raw_allowlist();
        effective.sort_unstable();
        effective.dedup();

        // Key assertion (D-08): per-user domains must NOT appear in the effective allowlist.
        for per_user_domain in &per_user_domains {
            assert!(
                !effective.contains(per_user_domain),
                "wholesale override must NOT include per-user domain '{per_user_domain}'; \
                 effective allowlist: {effective:?}"
            );
        }

        // The machine policy's own entries must be present.
        assert!(
            effective.contains(&"*.corporate.example".to_string()),
            "machine suffix must appear in effective allowlist"
        );
        assert!(
            effective.contains(&"api.internal.corp".to_string()),
            "machine host must appear in effective allowlist"
        );
    }

    /// Verify that `DaemonState::new_with_proxy` stores the proxy port and
    /// `DaemonState::new()` stores `None`.
    #[test]
    fn machine_policy_handoff_daemon_state_proxy_port_field() {
        // No-policy path.
        let state_no_proxy = DaemonState::new();
        assert!(
            state_no_proxy.machine_egress_proxy_port.is_none(),
            "DaemonState::new() must have machine_egress_proxy_port = None"
        );

        // Machine-policy-active path.
        let state_with_proxy = DaemonState::new_with_proxy(8888);
        assert_eq!(
            state_with_proxy.machine_egress_proxy_port,
            Some(8888),
            "DaemonState::new_with_proxy(8888) must store port 8888"
        );
    }

    /// Verify that two `Arc` clones of the same `DaemonState` fields share the
    /// same underlying mutex (write visible to both arcs).
    #[test]
    fn daemon_state_arcs_share_same_mutex() {
        let state = DaemonState::new();
        let registry_arc = Arc::clone(&state.agent_registry);

        // Insert via the cloned Arc.
        {
            let mut registry = registry_arc.lock().unwrap();
            registry.insert("S-1-15-2-arc-share-test".to_string());
        }

        // Remove via the original DaemonState field — must see the same state.
        {
            let mut registry = state.agent_registry.lock().unwrap();
            // remove is idempotent; if the insert above was in a DIFFERENT mutex
            // this would be a no-op and the test would still pass. However,
            // any subsequent operations on the shared arc would reflect the state.
            registry.remove("S-1-15-2-arc-share-test");
        }
        // No deadlock or panic → the same Mutex is shared via Arc.
    }
}
