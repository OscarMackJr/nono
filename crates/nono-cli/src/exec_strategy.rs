//! Execution strategy for sandboxed commands.
//!
//! This module defines how nono executes commands within the sandbox.
//! The strategy determines the process model and what features are available.
//!
//! # Async-Signal-Safety
//!
//! The Supervised strategy uses `fork()` to create a child process. After fork in a
//! multi-threaded program, the child can only safely call async-signal-safe functions
//! until `exec()`. This module carefully prepares all data in the parent (where
//! allocation is safe) and uses only raw libc calls in the child.

mod env_sanitization;
#[cfg(target_os = "linux")]
mod supervisor_linux;
#[cfg(target_os = "macos")]
mod supervisor_macos;

use crate::diagnostic::{DiagnosticFormatter, DiagnosticMode};
use crate::rollback_runtime::{AuditState, RollbackExitContext, RollbackRuntimeState};
use crate::startup_prompt::{notify_startup_termination_for_child, print_terminal_safe_stderr};
#[cfg(target_os = "windows")]
use crate::{DETACHED_LAUNCH_ENV, DETACHED_SESSION_ID_ENV};
use nix::libc;
use nix::sys::signal::{self, Signal};
use nix::sys::wait::{waitpid, WaitPidFlag, WaitStatus};
use nix::unistd::{fork, ForkResult, Pid};
use nono::supervisor::{ApprovalDecision, SupervisorMessage, SupervisorResponse};
use nono::{
    ApprovalBackend, CapabilitySet, DenialReason, DenialRecord, NonoError, Result, Sandbox,
    SessionDiagnosticReport, SupervisorSocket,
};
use std::collections::HashSet;
use std::ffi::{CString, OsStr};
use std::os::fd::FromRawFd;
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::CommandExt;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tracing::{debug, info, warn};

pub(crate) use env_sanitization::is_dangerous_env_var;
use env_sanitization::should_skip_env_var;
#[allow(unused_imports)]
// Re-exported for cross-module consumers; profile_runtime uses a local copy.
pub(crate) use env_sanitization::validate_env_var_patterns;
pub(crate) use env_sanitization::validate_set_vars;

use crate::timeouts;

/// Platform-specific guard returned by [`apply_resource_limits_unix`].
///
/// Holds platform-specific state for the duration of the child's execution.
/// On Linux, holds the [`supervisor_linux::cgroup::CgroupSession`] RAII guard
/// which removes the cgroup on drop. On macOS, holds the limit configuration
/// (which is stateless after `pre_exec`; the watchdog is spawned separately).
/// On Windows or when no limits are set, this is a no-op.
#[allow(dead_code)]
pub(crate) enum UnixResourceLimitGuard {
    /// No limits requested or platform is Windows.
    Noop,
    /// Linux: cgroup v2 session with RAII cleanup.
    #[cfg(target_os = "linux")]
    Linux(supervisor_linux::cgroup::CgroupSession),
    /// macOS: setrlimit applier (stateless after pre_exec).
    #[cfg(target_os = "macos")]
    Macos(supervisor_macos::MacosResourceLimits),
}

/// Apply Unix resource limits before spawning the child process.
///
/// On Linux, creates a cgroup v2 session and installs a `pre_exec` hook that
/// places the child PID in the cgroup. On macOS, installs a `pre_exec` hook
/// that calls `setrlimit` in the forked child.
///
/// Returns a [`UnixResourceLimitGuard`] that must be kept alive until after
/// the child is reaped (so RAII cleanup runs at the right time on Linux).
///
/// # Errors
///
/// - Linux: `NonoError::UnsupportedKernelFeature { feature: "cgroup_v2", hint }`
///   if cgroup v2 is not available (Phase 37 D-05; the hint points the user at
///   `cgroup_no_v1=all`). The child is NOT spawned.
/// - macOS: `NonoError::NotSupportedOnPlatform { feature: "cpu_percent_macos" }`
///   if `--cpu-percent` was somehow set (defense-in-depth; clap rejects it first).
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) fn apply_resource_limits_unix(
    limits: &crate::launch_runtime::ResourceLimits,
    cmd: &mut std::process::Command,
    session_id: &str,
) -> Result<UnixResourceLimitGuard> {
    if limits.is_empty() {
        return Ok(UnixResourceLimitGuard::Noop);
    }
    #[cfg(target_os = "linux")]
    {
        let cgroup = supervisor_linux::cgroup::CgroupSession::new(session_id, limits)?;
        cgroup.apply_limits()?;
        cgroup.install_pre_exec(cmd);
        Ok(UnixResourceLimitGuard::Linux(cgroup))
    }
    #[cfg(target_os = "macos")]
    {
        let _ = session_id;
        let macos = supervisor_macos::MacosResourceLimits::new(limits)?;
        macos.install_pre_exec(cmd);
        Ok(UnixResourceLimitGuard::Macos(macos))
    }
}

/// Spawn a watchdog thread that atomically kills the Linux cgroup at `deadline`.
///
/// Writes `"1\n"` to `<cgroup_path>/cgroup.kill` after sleeping until `deadline`.
/// `cgroup.kill` is the cgroup v2 atomic-multi-process-kill primitive — writing
/// "1" delivers SIGKILL to every PID in the cgroup tree atomically.
///
/// If the child has already exited (and the cgroup removed by Drop), the write
/// fails with ENOENT — this is the normal harmless race and is silently ignored.
/// Other write failures emit a warning.
#[cfg(target_os = "linux")]
pub(crate) fn spawn_linux_timeout_watchdog(
    deadline: std::time::Instant,
    cgroup_path: std::path::PathBuf,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let now = std::time::Instant::now();
        if let Some(remaining) = deadline.checked_duration_since(now) {
            std::thread::sleep(remaining);
        }
        let kill_path = cgroup_path.join("cgroup.kill");
        if let Err(e) = std::fs::write(&kill_path, "1\n") {
            // ENOENT means the cgroup was already removed (child exited before deadline).
            if e.kind() != std::io::ErrorKind::NotFound {
                warn!("cgroup watchdog: failed to write to {kill_path:?}: {e}");
            }
        }
    })
}

/// Resolve a program name to its absolute path.
///
/// This should be called BEFORE the sandbox is applied to ensure the program
/// can be found even if its directory is not in the sandbox's allowed paths.
///
/// # Errors
/// Returns an error if the program cannot be found in PATH or as a valid path.
pub fn resolve_program(program: &std::ffi::OsStr) -> Result<PathBuf> {
    which::which(program).map_err(|e| {
        NonoError::CommandExecution(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!(
                "{}: {}",
                crate::command_display::display_arg_escaped(program),
                e
            ),
        ))
    })
}

/// Maximum threads allowed when keyring backend is active.
/// Main thread (1) + up to 3 keyring threads for D-Bus/Security.framework.
const MAX_KEYRING_THREADS: usize = 4;
/// Maximum threads allowed when crypto library thread pool is active.
/// Main thread (1) + tokio proxy workers (2) + aws-lc-rs ECDSA pool (4), plus
/// headroom for the OS-managed libdispatch workqueue threads that
/// Security.framework spawns for `SecTrustSettings*` XPC during proxy CA
/// setup on macOS (2-5 observed, scales with load). Those workqueue threads
/// are unnamed, parked, and fork-safe, but a tighter budget intermittently
/// tripped on them (issue: fork thread-count flake).
const MAX_CRYPTO_THREADS: usize = 12;
/// Hard cap on retained denial records to prevent memory exhaustion.
const MAX_DENIAL_RECORDS: usize = 1000;
struct ProfileSaveOffer<'a> {
    policy_explanations: &'a [crate::diagnostic::PolicyExplanation],
    error_observation: &'a crate::diagnostic::ErrorObservation,
    caps: &'a CapabilitySet,
    command: &'a [String],
    compared_profile: Option<&'a str>,
    // Constructed for diagnostic completeness but not yet consumed by
    // `offer_save_run_profile`; retained to preserve violation-tracking context.
    #[allow(dead_code)]
    sandbox_violations: &'a [nono::SandboxViolation],
    #[allow(dead_code)]
    ignored_denial_paths: &'a [std::path::PathBuf],
}

fn offer_profile_save_for_child(
    pty: Option<&mut crate::pty_proxy::PtyProxy>,
    offer: ProfileSaveOffer<'_>,
) -> Result<()> {
    if let Some(proxy) = pty {
        let _released_terminal = proxy.release_terminal_for_prompt();
        return crate::profile_save_runtime::offer_save_run_profile(
            offer.policy_explanations,
            offer.error_observation,
            offer.caps,
            offer.command,
            offer.compared_profile,
        );
    }

    crate::profile_save_runtime::offer_save_run_profile(
        offer.policy_explanations,
        offer.error_observation,
        offer.caps,
        offer.command,
        offer.compared_profile,
    )
}

/// Linux procfs context for resolving child-relative procfs paths in the supervisor.
///
/// `/proc/self/...` must refer to the sandboxed child process, not the unsandboxed
/// supervisor. For seccomp interceptions we may also know the calling TID, which
/// lets us resolve `/proc/thread-self/...` accurately.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ProcfsAccessContext {
    process_pid: u32,
    thread_pid: Option<u32>,
}

impl ProcfsAccessContext {
    fn new(process_pid: u32, thread_pid: Option<u32>) -> Self {
        Self {
            process_pid,
            thread_pid,
        }
    }
}

/// Threading context for fork safety validation.
///
/// After loading secrets from the system keystore, the keyring crate may leave
/// background threads running (for D-Bus/Security.framework communication).
/// Similarly, cryptographic verification (aws-lc-rs ECDSA) spawns idle thread
/// pool workers. These threads are benign for our fork+exec pattern because:
/// - They don't hold locks that the main thread or child process needs
/// - The child immediately calls exec(), clearing all thread state
/// - The parent's threads continue independently
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThreadingContext {
    /// Enforce single-threaded execution (default).
    /// Fork will fail if thread count > 1.
    #[default]
    Strict,

    /// Allow elevated thread count for known-safe keyring backends.
    /// Fork proceeds if thread count <= MAX_KEYRING_THREADS.
    /// Keyring threads are idle XPC dispatch workers (macOS) or D-Bus workers
    /// (Linux) after the synchronous keyring call completes — parked, not
    /// holding allocator locks. Safe for Supervised mode's post-fork
    /// Sandbox::apply() allocation.
    KeyringExpected,

    /// Allow elevated thread count for crypto library thread pools.
    /// Spawned by trust scan's ECDSA verification (aws-lc-rs) and keystore
    /// public key lookup. These are idle pool workers parked on condvars,
    /// NOT holding allocator locks — safe for supervised mode's post-fork
    /// Sandbox::apply() allocation.
    CryptoExpected,
}

/// Execution strategy for running sandboxed commands.
///
/// Each strategy provides different trade-offs between security,
/// functionality, and complexity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ExecStrategy {
    /// Direct exec: apply sandbox, then exec into command.
    /// nono ceases to exist after exec.
    ///
    /// - Minimal attack surface (no persistent parent)
    /// - No diagnostic footer on error
    /// - No rollback support
    /// - Used by `nono wrap` for scripts and embedding
    Direct,

    /// Supervised mode: fork first, sandbox only child.
    /// Parent is unsandboxed.
    ///
    /// - Larger attack surface (requires hardening)
    /// - Diagnostic footer on non-zero exit
    /// - Undo support (parent can write snapshots)
    /// - IPC for capability expansion
    /// - Default for `nono shell`
    /// - Used by `nono run` when a parent process is required
    #[default]
    Supervised,
}

/// Configuration for command execution.
pub struct ExecConfig<'a> {
    /// The command to execute (program + args).
    pub command: &'a [String],
    /// Pre-resolved absolute path to the program.
    /// This is resolved BEFORE the sandbox is applied to ensure the program
    /// can be found even if its directory is not in the sandbox's allowed paths.
    pub resolved_program: &'a std::path::Path,
    /// Capabilities for the sandbox.
    pub caps: &'a CapabilitySet,
    /// Environment variables to set.
    pub env_vars: Vec<(&'a str, &'a str)>,
    /// Path to the capability state file.
    pub cap_file: Option<&'a std::path::Path>,
    /// Directory the child process should start in.
    pub current_dir: &'a std::path::Path,
    /// Whether to suppress diagnostic output.
    pub no_diagnostics: bool,
    /// Emit session diagnostics as JSON on stderr after the run.
    pub diagnostics_json: bool,
    /// Proxy startup diagnostics when a credential proxy is active.
    pub proxy_diagnostics: Option<&'a [nono_proxy::ProxyDiagnostic]>,
    /// Threading context for fork safety validation.
    pub threading: ThreadingContext,
    /// Paths that are write-protected (signed instruction files).
    pub protected_paths: &'a [std::path::PathBuf],
    /// Base profile name to derive a saved user patch from after run-time denials.
    pub profile_save_base: Option<&'a str>,
    /// Non-filesystem sandbox operations suppressed from diagnostic footers.
    pub suppressed_system_service_operations: &'a [String],
    /// Optional startup timeout for known interactive CLIs that were launched
    /// without their recommended built-in profile.
    pub startup_timeout: Option<StartupTimeoutConfig<'a>>,
    /// Whether runtime capability elevation is enabled.
    /// When true, the child installs seccomp-notify and the parent can grant
    /// capabilities at runtime. On macOS this is currently unused.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub capability_elevation: bool,
    /// Whether the seccomp proxy-only network fallback is needed.
    /// Set by the parent before fork when Landlock ABI lacks AccessNet
    /// and ProxyOnly network mode is requested. Both child and parent
    /// use this flag to coordinate: child installs the proxy filter and
    /// sends the notify fd; parent expects to receive it.
    #[cfg(target_os = "linux")]
    pub seccomp_proxy_fallback: bool,
    /// Linux pathname AF_UNIX mediation requested by profile.
    #[cfg(target_os = "linux")]
    pub af_unix_mediation: crate::profile::LinuxAfUnixMediation,
    /// Phase 112 SEC-03 (adapted from upstream a3243907, #1284): true when
    /// NVIDIA GPU support needs supervisor-mediated writes to
    /// `/proc/<tgid>/task/<tid>/comm` for driver thread naming. When set,
    /// the child installs the openat seccomp-notify filter (same as
    /// `capability_elevation`) and the supervisor's notification handler
    /// mediates exactly that one procfs path, validated against the
    /// child's own tgid.
    #[cfg(target_os = "linux")]
    pub proc_comm_notify: bool,
    /// Allow-list of environment variable names. When set, only variables
    /// matching an exact name or prefix pattern (e.g. `"AWS_*"`) are
    /// passed to the child. Nono-injected credentials always bypass this.
    pub allowed_env_vars: Option<Vec<String>>,
    /// Plan 34-08a Task 4 (D-20 manual-replay-by-escalation of upstream
    /// v0.52.0 `3657c935`): operator-controlled deny-list of environment
    /// variable names. Variables matching an exact name or prefix pattern
    /// (e.g. `"GITHUB_*"`) are stripped even if they also appear in
    /// `allowed_env_vars`. Nono-injected credentials bypass this list.
    pub denied_env_vars: Option<Vec<String>>,
    /// Paths suppressed from the save-profile prompt (from
    /// `filesystem.suppress_save_prompt` or the `--suppress-save-prompt` CLI
    /// flag). Forwarded to the `DiagnosticFormatter` via
    /// `with_suppressed_paths` so denied paths that are suppressed get an
    /// `[save skipped]` annotation in the diagnostic footer.
    ///
    /// This is a UX gate, not a security gate: paths in this list are STILL
    /// denied by the sandbox; the field only controls footer annotation.
    pub ignored_denial_paths: &'a [std::path::PathBuf],
    /// Static environment variables (`environment.set_vars`) injected after host
    /// env filtering and before `env_vars` (credentials/proxy/hooks). Values are
    /// already variable-expanded. Bypasses allow/deny filtering by design.
    pub set_vars: Vec<(String, String)>,
}

#[derive(Clone, Copy)]
pub struct StartupTimeoutConfig<'a> {
    pub timeout: Duration,
    pub program: &'a str,
    /// Populated only when the binary matches a known built-in profile; used
    /// solely to enrich the "try --profile X" hint message.
    pub recommended_profile: Option<&'a str>,
}

/// Configuration for supervisor IPC in supervised execution mode.
///
/// When provided to [`execute_supervised()`], the supervisor creates a Unix
/// socket pair before fork, passes the child end to the child process via
/// the `NONO_SUPERVISOR_FD` environment variable, and runs an IPC event loop
/// in the parent that handles capability expansion requests from the
/// sandboxed child.
pub struct SupervisorConfig<'a> {
    /// Protected nono state roots that must never be granted dynamically.
    pub protected_roots: &'a [std::path::PathBuf],
    /// Backend for approval decisions (terminal prompt, webhook, policy engine)
    pub approval_backend: &'a dyn ApprovalBackend,
    /// Session identifier used for audit correlation.
    pub session_id: &'a str,
    /// Whether the launching terminal should be attached immediately.
    pub attach_initial_client: bool,
    /// Configured in-band PTY detach sequence.
    pub detach_sequence: Option<&'a [u8]>,
    /// Allowed URL origins for supervisor-delegated browser opens (from profile).
    /// Empty means no URLs are allowed.
    pub open_url_origins: &'a [String],
    /// Whether to allow http://localhost and http://127.0.0.1 URLs.
    pub open_url_allow_localhost: bool,
    /// Optional append-only audit recorder for supervisor events.
    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    pub audit_recorder: Option<&'a Mutex<crate::audit_integrity::AuditRecorder>>,
    /// Optional in-memory network/IPC audit events persisted into session metadata.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub network_audit_events: Option<&'a Mutex<Vec<nono::undo::NetworkAuditEvent>>>,
    /// Redaction policy for command context in diagnostics.
    pub redaction_policy: &'a nono::ScrubPolicy,
    /// Whether direct LaunchServices opening is enabled for this session.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub allow_launch_services_active: bool,
    /// Proxy port allowed for seccomp proxy-only fallback (0 = not active).
    #[cfg(target_os = "linux")]
    pub proxy_port: u16,
    /// Bind ports allowed for seccomp proxy-only fallback.
    #[cfg(target_os = "linux")]
    pub proxy_bind_ports: Vec<u16>,
    /// Inclusive bind port ranges allowed for seccomp proxy-only fallback,
    /// additive to `proxy_bind_ports` (union semantics: a port allowed via
    /// EITHER the discrete list OR a range is allowed).
    #[cfg(target_os = "linux")]
    pub proxy_bind_port_ranges: Vec<(u16, u16)>,
    /// Loopback ports the child may `connect`/`sendto`/`sendmsg`/`sendmmsg` to
    /// under the seccomp ProxyOnly check, in addition to `proxy_port`
    /// (explicit localhost open ports; upstream #2042). Loopback-only: the
    /// decision function keeps `is_loopback` as a mandatory conjunct.
    #[cfg(target_os = "linux")]
    pub proxy_connect_ports: Vec<u16>,
    /// Inclusive loopback connect port ranges, additive to `proxy_connect_ports`.
    #[cfg(target_os = "linux")]
    pub proxy_connect_port_ranges: Vec<(u16, u16)>,
    /// Pathname AF_UNIX socket grants allowed for seccomp proxy-only fallback.
    #[cfg(target_os = "linux")]
    pub unix_socket_allowlist: &'a [nono::UnixSocketCapability],
    /// Linux connect/bind seccomp notify policy mode.
    #[cfg(target_os = "linux")]
    pub linux_network_notify_mode: LinuxNetworkNotifyMode,
    /// Phase 112 SEC-03 (adapted from upstream a3243907, #1284): true when
    /// NVIDIA GPU thread-name mediation is active. The supervisor's
    /// seccomp-notify handler mediates writable opens of
    /// `/proc/<tgid>/task/<tid>/comm`, validated against the notifying
    /// child's own tgid, when this is set.
    #[cfg(target_os = "linux")]
    pub proc_comm_notify: bool,
}

#[cfg(target_os = "linux")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinuxNetworkNotifyMode {
    /// V<4 proxy fallback: mediate TCP proxy ports and AF_UNIX sockets.
    ProxyOnly,
    /// V4+ opt-in: mediate pathname AF_UNIX only; let TCP continue.
    AfUnixOnly,
}

#[cfg(target_os = "macos")]
fn should_install_macos_open_shim(supervisor: Option<&SupervisorConfig<'_>>) -> bool {
    supervisor.is_some_and(|cfg| !cfg.allow_launch_services_active)
}

#[cfg(target_os = "linux")]
const fn linux_child_requires_dumpable(
    capability_elevation: bool,
    network_notify: bool,
    proc_comm_notify: bool,
) -> bool {
    capability_elevation || network_notify || proc_comm_notify
}

/// What send-family (sendto/sendmsg/sendmmsg) seccomp filter the child should install.
///
/// Used by [`af_unix_send_filter_action`] to centralize the gate logic used by
/// both the child's fork arm (installs the filter, optionally sends a notify fd)
/// and the parent's fork arm (decides whether to recv a notify fd). Both sides
/// MUST evaluate the same predicate from the same `config` to avoid deadlocking
/// on `recv_fd` / `send_fd` mismatches.
///
/// # Invariant
///
/// When `has_unix_grants` is true, `action` is `UserNotify` — the USER_NOTIF
/// AF_UNIX filter is installed and a notify fd is exchanged between child and parent.
/// When `has_unix_grants` is false and `is_pathname` is true, `action` is
/// `StaticEperm` — a static EPERM filter for send-family syscalls is installed,
/// and NO notify fd is exchanged. In `Off` mode (neither proxy nor pathname),
/// `action` is `NoFilter` — no filter is installed and no notify fd is exchanged.
#[cfg(target_os = "linux")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AfUnixSendFilterAction {
    /// Install nothing. Default supervised mode with no AF_UNIX mediation.
    NoFilter,
    /// Install static EPERM filter for send-family syscalls (no notify fd).
    /// Applies when pathname mediation is active but no unix-socket grants exist.
    StaticEperm,
    /// Install USER_NOTIF filter (proxy or pathname+grants); exchange notify fd.
    UserNotify,
}

/// Compute the send-family seccomp filter action for a given supervisor config.
///
/// This is the single source of truth for the three-way gate used by BOTH the
/// child (filter install) and the parent (recv_fd coordination). Keeping it as
/// a pure function makes the logic unit-testable and prevents child/parent skew.
///
/// # Semantics
///
/// - `proxy_fallback=true` → always `UserNotify` (proxy handles send-family via USER_NOTIF)
/// - `is_pathname=true, has_grants=true` → `UserNotify` (AF_UNIX USER_NOTIF with grants)
/// - `is_pathname=true, has_grants=false` → `StaticEperm` (no grants: static deny, no fd)
/// - `is_pathname=false` (Off mode) → `None` (no filter, default networking intact)
#[cfg(target_os = "linux")]
#[must_use]
pub fn af_unix_send_filter_action(
    proxy_fallback: bool,
    mediation: crate::profile::LinuxAfUnixMediation,
    has_unix_grants: bool,
) -> AfUnixSendFilterAction {
    if proxy_fallback {
        return AfUnixSendFilterAction::UserNotify;
    }
    if mediation.is_pathname() {
        if has_unix_grants {
            AfUnixSendFilterAction::UserNotify
        } else {
            AfUnixSendFilterAction::StaticEperm
        }
    } else {
        // Off mode: no AF_UNIX mediation requested. Install nothing.
        AfUnixSendFilterAction::NoFilter
    }
}

/// Execute a command using the Direct strategy (exec, nono disappears).
///
/// This is the original behavior: apply sandbox, then exec into the command.
/// nono ceases to exist after exec() succeeds.
///
/// # Resource limits (Linux + macOS)
///
/// When `resource_limits` is non-empty, a [`UnixResourceLimitGuard`] is
/// installed via a `pre_exec` hook that runs in the forked child process before
/// `execve`. On Linux this places the child PID into a cgroup v2 hierarchy;
/// on macOS it calls `setrlimit`. The guard is intentionally kept alive until
/// `cmd.exec()` replaces the process, at which point the kernel owns the cgroup.
/// The cgroup directory is cleaned up by the kernel once the last process exits
/// (the RAII Drop never fires here because exec replaces the Rust runtime).
///
/// `--timeout` in Direct strategy: no supervisor watchdog is available. The flag
/// is accepted but the timeout is NOT enforced in Direct mode — use Supervised
/// mode for wall-clock enforcement.
pub fn execute_direct(
    config: &ExecConfig<'_>,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    resource_limits: &crate::launch_runtime::ResourceLimits,
    #[cfg(any(target_os = "linux", target_os = "macos"))] resource_session_id: &str,
) -> Result<()> {
    let cmd_args = &config.command[1..];

    info!(
        "Executing (direct): {} {:?}",
        config.resolved_program.display(),
        cmd_args
    );

    // CR-02: --timeout is not enforced in Direct strategy mode (no supervisor
    // watchdog available). Warn the user explicitly rather than silently
    // ignoring. The eprintln!() ensures the warning reaches stderr even when
    // RUST_LOG is not set — this matches the project's "Fail Secure" UX
    // principle: at minimum the user must know enforcement is not active.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if resource_limits.timeout.is_some() {
        warn!(
            "--timeout is not enforced in Direct strategy mode; \
             use --strategy supervised for wall-clock deadline enforcement"
        );
        eprintln!(
            "nono: warning: --timeout is not enforced in Direct strategy mode; \
             use --strategy supervised"
        );
    }

    let mut cmd = Command::new(config.resolved_program);
    cmd.env_clear();
    cmd.current_dir(config.current_dir);

    for (key, value) in std::env::vars() {
        if should_skip_env_var(&key, &config.env_vars, &["NONO_CAP_FILE"]) {
            continue;
        }
        // Plan 34-08a Task 4 (D-20 replay of v0.52.0 `3657c935`): deny-list
        // checked BEFORE the allow-list. Precedence: dangerous-var blocklist
        // > deny_vars > allow_vars. Nono-injected credentials bypass both
        // (unconditionally added below).
        if let Some(ref denied) = config.denied_env_vars {
            if env_sanitization::is_env_var_denied(&key, denied, cfg!(windows)) {
                continue;
            }
        }
        // Plan 34-08a Task 3 (D-20 replay of `1b412a7`): when an allow-list
        // is configured, only matching variables pass through. Profile-
        // injected env_vars are unconditionally added below (after this
        // loop) — they always bypass the allow-list.
        if let Some(ref allowed) = config.allowed_env_vars {
            if !env_sanitization::is_env_var_allowed(&key, allowed, cfg!(windows)) {
                continue;
            }
        }
        cmd.env(&key, &value);
    }

    cmd.args(cmd_args);
    if let Some(cap_file) = config.cap_file {
        cmd.env("NONO_CAP_FILE", cap_file);
    }

    // Static profile vars (set_vars): after host filtering, before credentials
    // so injected credentials win on conflict.
    for (key, value) in &config.set_vars {
        cmd.env(key, value);
    }

    for (key, value) in &config.env_vars {
        cmd.env(key, value);
    }

    // Apply resource limits via pre_exec hook (Linux: cgroup v2; macOS: setrlimit).
    // The guard is kept alive until exec() replaces the process.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let _resource_guard =
        apply_resource_limits_unix(resource_limits, &mut cmd, resource_session_id)?;

    let err = cmd.exec();

    // exec() only returns if there's an error
    Err(NonoError::CommandExecution(err))
}

/// Execute a command using the Supervised strategy (fork first, sandbox only child).
///
/// Forks first and applies the sandbox only in the child. The parent remains
/// unsandboxed, enabling rollback snapshots and IPC capability expansion.
///
/// # Security Properties
///
/// - Child is sandboxed with full restrictions
/// - Parent is NOT sandboxed - requires additional hardening:
///   - Linux: parent is made non-dumpable immediately after fork. The child is
///     made non-dumpable unless seccomp-driven runtime inspection needs
///     `/proc/PID/mem` access. Failure is fatal.
///   - macOS: PT_DENY_ATTACH applied in parent immediately after fork (not inherited
///     across fork on macOS). Failure is fatal - child is killed and error returned.
///
/// # Sandbox Application in Child
///
/// The child calls `Sandbox::apply()` after fork, which allocates memory (generating
/// Seatbelt profile strings on macOS, opening Landlock PathFds on Linux). This is safe
/// because we validate threading context before fork — known-safe thread contexts
/// (keyring workers, crypto pool) are idle and not holding allocator locks.
///
/// # Process Flow
///
/// 1. Prepare all data for exec in parent (CString conversion)
/// 2. Verify threading context allows fork
/// 3. Fork into parent and child
/// 4. Child: apply Landlock, install seccomp-notify, close inherited FDs, exec
/// 5. Parent: apply PR_SET_DUMPABLE(0) + PT_DENY_ATTACH, receive seccomp fd, run supervisor loop
///
/// Does NOT pipe stdout/stderr. The child inherits the parent's terminal directly,
/// preserving TTY semantics for interactive programs (e.g., Claude Code, vim).
/// The parent prints diagnostics and rollback UI after the child exits.
///
/// Append `set_vars` to a raw `execve` environment vector, deduplicating by key.
///
/// `env_c` is a raw `KEY=VALUE` vector passed straight to `execve` — unlike
/// [`std::process::Command::env`] it does not collapse duplicate keys, so we
/// must dedupe by hand. Passing duplicate keys to `execve` is
/// platform-dependent and a potential dynamic-linker-bypass vector.
///
/// Precedence matches `execute_direct`: credentials (`env_vars`) win over
/// `set_vars`, which win over inherited host vars. A `set_vars` key already
/// destined to be set by `env_vars` is skipped; any earlier entry (e.g. an
/// inherited host var) with the same key is removed before the new value is
/// pushed.
fn push_set_vars(
    env_c: &mut Vec<CString>,
    set_vars: &[(String, String)],
    env_vars: &[(&str, &str)],
) {
    for (key, value) in set_vars {
        if env_vars.iter().any(|(ek, _)| ek == key) {
            continue;
        }
        let mut prefix = Vec::with_capacity(key.len() + 1);
        prefix.extend_from_slice(key.as_bytes());
        prefix.push(b'=');
        env_c.retain(|cstr| !cstr.as_bytes().starts_with(&prefix));

        let mut kv = Vec::with_capacity(key.len() + 1 + value.len() + 1);
        kv.extend_from_slice(key.as_bytes());
        kv.push(b'=');
        kv.extend_from_slice(value.as_bytes());
        if let Ok(cstr) = CString::new(kv) {
            env_c.push(cstr);
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn execute_supervised(
    config: &ExecConfig<'_>,
    supervisor: Option<&SupervisorConfig<'_>>,
    trust_interceptor: Option<crate::trust_intercept::TrustInterceptor>,
    on_fork: Option<&mut dyn FnMut(u32)>,
    pty_pair: Option<crate::pty_proxy::PtyPair>,
    pty_session_id: Option<&str>,
    audit_state: Option<AuditState>,
    rollback_state: Option<RollbackRuntimeState>,
    rollback_status: nono::undo::RollbackStatus,
    audit_recorder: Option<
        &std::sync::Arc<std::sync::Mutex<crate::audit_integrity::AuditRecorder>>,
    >,
    audit_snapshot_state: Option<crate::rollback_runtime::AuditSnapshotState>,
    executable_identity: Option<nono::undo::ExecutableIdentity>,
    audit_signer: Option<&crate::audit_attestation::AuditSigner>,
    proxy_handle: Option<&nono_proxy::server::ProxyHandle>,
    command: &[String],
    started: &str,
    silent: bool,
    rollback_prompt_disabled: bool,
    // Resource limits to enforce on the child process tree. On Linux, enforced via
    // cgroup v2 (requires systemd delegation); on macOS via setrlimit.
    // Pass `&ResourceLimits::default()` to skip enforcement.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    resource_limits: &crate::launch_runtime::ResourceLimits,
    // Session identifier used for naming the cgroup (Linux) or correlation.
    // Typically the audit session ID or a generated UUID.
    #[cfg(any(target_os = "linux", target_os = "macos"))] resource_session_id: &str,
) -> Result<i32> {
    let program = &config.command[0];
    let cmd_args = &config.command[1..];

    info!("Executing (supervised): {} {:?}", program, cmd_args);

    // resource_session_id names the Linux cgroup (used only in the
    // #[cfg(target_os = "linux")] CgroupSession block below). On macOS the
    // supervised path applies setrlimit without a session id, so the param is
    // intentionally unused there — mirror the existing `let _ =` idiom (see the
    // unix_resource_guard silencer) to satisfy `-D warnings`.
    #[cfg(target_os = "macos")]
    let _ = resource_session_id;

    // Use pre-resolved program path (resolved before fork)
    let program_path = config.resolved_program;

    // Convert program path to CString for execve
    let program_c = CString::new(program_path.to_string_lossy().as_bytes())
        .map_err(|_| NonoError::SandboxInit("Program path contains null byte".to_string()))?;
    let current_dir_c = CString::new(config.current_dir.as_os_str().as_bytes())
        .map_err(|_| NonoError::SandboxInit("Working directory contains null byte".to_string()))?;

    // Build argv: [program, args..., NULL]
    let mut argv_c: Vec<CString> = Vec::with_capacity(1 + cmd_args.len());
    argv_c.push(program_c.clone());
    for arg in cmd_args {
        argv_c.push(CString::new(arg.as_bytes()).map_err(|_| {
            NonoError::SandboxInit(format!("Argument contains null byte: {}", arg))
        })?);
    }

    // Create supervisor socket pair only when the exec'd child actually needs
    // to talk back to the unsandboxed parent. The supervised parent/session
    // model still works without this socket: attach/detach uses the PTY proxy
    // and diagnostics come from the parent wait path. On Linux, avoiding a raw
    // inherited supervisor socket for the common "plain supervised run" path
    // improves compatibility with CLIs that abort on unexpected inherited fds.
    // UNIXP-03 (#1631): on native Linux ProxyOnly always sets
    // `seccomp_proxy_fallback`, including on Landlock V4+, so the V4+ ProxyOnly
    // path now takes the notify route and needs the child IPC socket.
    #[cfg(target_os = "linux")]
    let needs_child_ipc = supervisor.is_some()
        && (config.capability_elevation
            || config.seccomp_proxy_fallback
            || config.af_unix_mediation.is_pathname()
            || config.proc_comm_notify
            || trust_interceptor.is_some());

    #[cfg(not(target_os = "linux"))]
    let needs_child_ipc = supervisor.is_some();

    let socket_pair = if needs_child_ipc {
        Some(SupervisorSocket::pair()?)
    } else {
        None
    };
    let child_sock_fd: Option<i32> = socket_pair.as_ref().map(|(_, c)| c.as_raw_fd());

    // Build environment: inherit current env + add our vars
    let mut env_c: Vec<CString> = Vec::new();

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let mut browser_shim: Option<BrowserShim> = None;

    // Copy current environment, filtering dangerous and overridden vars
    for (key, value) in std::env::vars_os() {
        if let (Some(k), Some(v)) = (key.to_str(), value.to_str()) {
            if should_skip_env_var(
                k,
                &config.env_vars,
                &["NONO_CAP_FILE", "NONO_SUPERVISOR_FD"],
            ) {
                continue;
            }
            // Plan 34-08a Task 4 (D-20 replay of v0.52.0 `3657c935`):
            // deny-list filter (precedes the allow-list filter).
            if let Some(ref denied) = config.denied_env_vars {
                if env_sanitization::is_env_var_denied(k, denied, cfg!(windows)) {
                    continue;
                }
            }
            // Plan 34-08a Task 3 (D-20 replay of `1b412a7`): allow-list
            // filter. Same semantics as execute_direct.
            if let Some(ref allowed) = config.allowed_env_vars {
                if !env_sanitization::is_env_var_allowed(k, allowed, cfg!(windows)) {
                    continue;
                }
            }
            if let Ok(cstr) = CString::new(format!("{}={}", k, v)) {
                env_c.push(cstr);
            }
        }
    }

    // Add NONO_CAP_FILE
    if let Some(cap_file) = config.cap_file {
        if let Some(cap_file_str) = cap_file.to_str() {
            if let Ok(cstr) = CString::new(format!("NONO_CAP_FILE={}", cap_file_str)) {
                env_c.push(cstr);
            }
        }
    }

    // Static profile vars (set_vars): after host filtering, before credentials
    // so injected credentials win on conflict.
    push_set_vars(&mut env_c, &config.set_vars, &config.env_vars);

    // Add user-specified environment variables (secrets, etc.)
    for (key, value) in &config.env_vars {
        let mut kv = Vec::with_capacity(key.len() + 1 + value.len() + 1);
        kv.extend_from_slice(key.as_bytes());
        kv.push(b'=');
        kv.extend_from_slice(value.as_bytes());
        if let Ok(cstr) = CString::new(kv) {
            env_c.push(cstr);
        }
    }

    // Delegate URL opens to the unsandboxed supervisor.
    //
    // On Linux, child processes inherit Landlock restrictions so the browser
    // can't access its own config directories. xdg-open and the Node.js `open`
    // package respect the BROWSER env var, so we set it to our helper.
    //
    // On macOS, the Node.js `open` package ignores BROWSER and always spawns
    // `/usr/bin/open`. Seatbelt blocks that from launching URLs. Instead, we
    // create a shim script named `open` in a temp directory and prepend it to
    // PATH so the npm `open` package hits our shim first.
    if supervisor.is_some() {
        if let Ok(nono_exe) = std::env::current_exe() {
            #[cfg(target_os = "linux")]
            {
                if let Some(fd) = child_sock_fd {
                    if let Some(shim) = create_linux_browser_shim(&nono_exe, fd) {
                        let browser_cmd = format!("BROWSER={}", shim.launcher.display());
                        if let Ok(cstr) = CString::new(browser_cmd) {
                            env_c.push(cstr);
                        }
                        browser_shim = Some(shim);
                    }
                }
            }

            #[cfg(target_os = "macos")]
            {
                if should_install_macos_open_shim(supervisor) {
                    // Create a shim `open` script that delegates to nono open-url-helper.
                    // The npm `open` package spawns `open <url>` on macOS; by placing our
                    // shim earlier in PATH, we intercept the call.
                    if let Some(fd) = child_sock_fd {
                        if let Some(shim) = create_open_shim(&nono_exe, fd) {
                            // Prepend shim dir to PATH and also set BROWSER for any tool
                            // that does respect it.
                            let current_path = std::env::var("PATH").unwrap_or_default();
                            let new_path =
                                format!("PATH={}:{current_path}", shim.dir.path().display());
                            if let Ok(cstr) = CString::new(new_path) {
                                // Remove existing PATH from env_c, then add our modified one
                                env_c.retain(|c| !c.as_bytes().starts_with(b"PATH="));
                                env_c.push(cstr);
                            }
                            let browser_cmd = format!("BROWSER={}", shim.launcher.display());
                            if let Ok(cstr) = CString::new(browser_cmd) {
                                env_c.push(cstr);
                            }
                            browser_shim = Some(shim);
                        }
                    }
                }
            }
        }
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let _keep_browser_shim_alive = browser_shim;

    // Create null-terminated pointer arrays for execve
    let argv_ptrs: Vec<*const libc::c_char> = argv_c
        .iter()
        .map(|s| s.as_ptr())
        .chain(std::iter::once(std::ptr::null()))
        .collect();

    let envp_ptrs: Vec<*const libc::c_char> = env_c
        .iter()
        .map(|s| s.as_ptr())
        .chain(std::iter::once(std::ptr::null()))
        .collect();

    // Validate threading before fork.
    // Supervised mode applies sandbox in child (allocates), so threads holding
    // allocator locks would cause deadlock. Both KeyringExpected and CryptoExpected
    // threads are safe: keyring threads are idle XPC dispatch workers (macOS) or
    // D-Bus workers (Linux) parked after the synchronous call completes; crypto
    // threads are idle aws-lc-rs pool workers parked on condvars. Neither holds
    // allocator locks.
    let thread_count = get_thread_count()?;
    match (config.threading, thread_count) {
        (_, 1) => {}
        (ThreadingContext::KeyringExpected, n) if n <= MAX_KEYRING_THREADS => {
            debug!(
                "Supervised fork with {} threads (keyring workers, idle after sync call)",
                n
            );
        }
        (ThreadingContext::CryptoExpected, n) if n <= MAX_CRYPTO_THREADS => {
            debug!(
                "Supervised fork with {} threads (crypto pool workers, idle on condvar)",
                n
            );
        }
        (ThreadingContext::Strict, n) => {
            return Err(NonoError::SandboxInit(format!(
                "Cannot fork in supervised mode: process has {} threads (expected 1). \
                 This is a bug - fork() requires single-threaded execution.",
                n
            )));
        }
        (ThreadingContext::KeyringExpected, n) => {
            return Err(NonoError::SandboxInit(format!(
                "Cannot fork: process has {} threads (max {} with keyring). \
                 Unexpected threading detected.",
                n, MAX_KEYRING_THREADS
            )));
        }
        (ThreadingContext::CryptoExpected, n) => {
            return Err(NonoError::SandboxInit(format!(
                "Cannot fork: process has {} threads (max {} with crypto pool). \
                 Unexpected threading detected.",
                n, MAX_CRYPTO_THREADS
            )));
        }
    }

    // NOTE: We do not set PR_SET_DUMPABLE(0) before fork because the parent may
    // need to inspect the child's memory for seccomp-notify requests. Instead,
    // the parent hardens itself immediately after fork and the child hardens
    // itself after sandbox/filter setup whenever procfs inspection is not
    // required.

    // PTY pair is prepared by the caller so sessions can be detached and
    // reattached independently of capability elevation.
    let pty_slave_fd = pty_pair.as_ref().map(|p| p.slave.as_raw_fd());

    // Compute child's FD keep list: PTY slave (if elevation) + supervisor socket fd
    let mut child_keep_fds: Vec<i32> = Vec::new();
    if let Some(fd) = pty_slave_fd {
        child_keep_fds.push(fd);
    }
    if let Some(fd) = child_sock_fd {
        child_keep_fds.push(fd);
    }

    // Compute max FD in parent (get_max_fd may allocate on Linux)
    let max_fd = get_max_fd();

    // Set up resource limits BEFORE fork. On Linux, the cgroup session is created
    // here (in the parent) so `apply_limits` runs before `fork()`. The child then
    // places its own PID into cgroup.procs via `place_self_in_cgroup_raw`. On macOS,
    // the setrlimit calls happen in the child's std::process::Command::pre_exec hook,
    // but for the raw-fork path, we handle them inline in the child branch below.
    //
    // The guard must live until after the child is reaped (RAII cleanup on Linux).
    #[cfg(target_os = "linux")]
    let (unix_resource_guard, linux_cgroup_procs_path_nul) = {
        if resource_limits.is_empty() {
            (None::<supervisor_linux::cgroup::CgroupSession>, Vec::new())
        } else {
            let session =
                supervisor_linux::cgroup::CgroupSession::new(resource_session_id, resource_limits)?;
            session.apply_limits()?;
            let procs_nul = session.procs_path_nul();
            (Some(session), procs_nul)
        }
    };
    // Silence "unused" if limits are not set.
    #[cfg(target_os = "linux")]
    let _ = &unix_resource_guard;

    // macOS setrlimit: validate at runtime (clap rejects --cpu-percent, but
    // this is a defense-in-depth check). The actual setrlimit call happens in
    // the child fork branch below.
    #[cfg(target_os = "macos")]
    let macos_resource_limits = if resource_limits.is_empty() {
        None
    } else {
        Some(supervisor_macos::MacosResourceLimits::new(resource_limits)?)
    };

    // Pre-compute the baseline UID process count for RLIMIT_NPROC enforcement
    // in the supervised child arm (D-01, D-02). MacosResourceLimits::new()
    // calls uid_process_count() internally when max_processes.is_some(), so
    // the count is already baked into the struct. Extract it as a plain Copy
    // u64 here so the child arm can use it without accessing the struct after
    // fork (avoiding any accidental allocation from the Option wrapper).
    #[cfg(target_os = "macos")]
    let macos_baseline_uid_count: u64 = macos_resource_limits
        .as_ref()
        .map(|r| r.baseline_uid_count())
        .unwrap_or(0);

    // Pre-compute the deadline for the timeout watchdog (spawned after fork).
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let timeout_deadline = resource_limits
        .timeout
        .map(|d| std::time::Instant::now() + d);

    // Clear any stale forwarding target before forking.
    clear_signal_forwarding_target();

    // Become a child-subreaper whenever the supervisor may need to read a
    // descendant's /proc/<pid>/mem for seccomp-notify mediation (network/
    // AF_UNIX/openat/proc-comm classification, gated by the same predicate as
    // PR_SET_DUMPABLE below). That read is ancestry-gated by ptrace_may_access
    // under Yama ptrace_scope=1, so a descendant that daemonizes and reparents
    // to pid 1 leaves our ancestry and gets its connect()/bind()/openat()
    // denied with EPERM even for otherwise-allowed traffic. Subreaping keeps
    // it in our ancestry; `reap_reparented_orphans` (in the Linux supervisor
    // loop) prevents such descendants from lingering as zombies.
    //
    // Upstream ac5ccd70 (#1401) gates this on
    // `tool_sandbox_runtime.is_some() || seccomp_policy.child_requires_dumpable()`.
    // This fork has neither `tool_sandbox_runtime` (standing divergence, v3.7)
    // nor a `SeccompPolicy` struct (unabsorbed fa21a004/8a4237f2, #1283) — reuse
    // the fork's existing `linux_child_requires_dumpable` predicate instead,
    // dropping the `tool_sandbox_runtime` disjunct entirely (D-01/SEC-09).
    #[cfg(target_os = "linux")]
    if linux_child_requires_dumpable(
        config.capability_elevation,
        config.seccomp_proxy_fallback || config.af_unix_mediation.is_pathname(),
        config.proc_comm_notify,
    ) {
        // SAFETY: FFI call to `prctl(2)`. `PR_SET_CHILD_SUBREAPER` is an
        // integer-only operation: `arg2` is the boolean flag and `arg3..arg5`
        // must be zero, so no pointer is dereferenced and no memory is read or
        // written by the kernel on our behalf. The call is made pre-`fork()`
        // while this process is still single-threaded (validated above), it
        // only mutates this process's own subreaper flag, and the return value
        // is checked immediately — a failure is turned into an error rather
        // than silently ignored. `PR_SET_CHILD_SUBREAPER` is unavailable before
        // Linux 3.4, where `prctl` returns `EINVAL` and we fail closed.
        let ret = unsafe { libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0) };
        if ret != 0 {
            return Err(NonoError::SandboxInit(format!(
                "Failed to set PR_SET_CHILD_SUBREAPER for supervisor: {}",
                std::io::Error::last_os_error()
            )));
        }
    }

    // SAFETY: fork() is safe here because we validated threading context.
    // Child will call Sandbox::apply() which allocates, but this is safe
    // because the child is single-threaded (validated above).
    let fork_result = unsafe { fork() };

    match fork_result {
        Ok(ForkResult::Child) => {
            // CR-01-CHILD-ARM-START — DO NOT REMOVE.
            // The regression test cr_01_no_format_macro_in_post_fork_child_branch
            // scopes its scan from this sentinel to the matching closing sentinel
            // at the end of this match arm body.
            // Adding `format!()`, `println!()`, `eprintln!()`, or any heap-allocating
            // call between these two sentinels is forbidden — the post-fork child
            // runs in async-signal-unsafe context and may inherit a locked allocator
            // mutex from the parent. See tests/resl_nix_async_signal_safety.rs.
            #[cfg(target_os = "linux")]
            let mut child_caps = config.caps.clone();
            #[cfg(target_os = "linux")]
            child_caps.remap_procfs_self_references(std::process::id(), None);
            #[cfg(target_os = "linux")]
            let effective_caps: &CapabilitySet = &child_caps;

            #[cfg(target_os = "macos")]
            let mut child_caps = config.caps.clone();
            #[cfg(target_os = "macos")]
            if supervisor.is_some() {
                child_caps.set_seatbelt_debug_deny(true);
            }
            #[cfg(target_os = "macos")]
            let effective_caps: &CapabilitySet = &child_caps;

            #[cfg(all(not(target_os = "linux"), not(target_os = "macos")))]
            let effective_caps: &CapabilitySet = config.caps;

            // CHILD: Set up PTY, apply sandbox, then exec.
            //
            // The child applies the sandbox itself before exec.
            // Sandbox::apply() allocates (Seatbelt profile generation, Landlock
            // PathFd opens) but this is safe because we validated single-threaded
            // execution before fork, giving us a clean heap.

            // Place this process in the cgroup (Linux) or apply rlimits (macOS)
            // BEFORE applying the sandbox. The cgroup placement uses only
            // async-signal-safe libc calls.
            #[cfg(target_os = "linux")]
            if !linux_cgroup_procs_path_nul.is_empty() {
                if let Err(_e) = supervisor_linux::cgroup::CgroupSession::place_self_in_cgroup_raw(
                    &linux_cgroup_procs_path_nul,
                ) {
                    // CR-01: static byte string — `format!()` is unsafe in the post-fork
                    // child (heap allocation can deadlock if parent held allocator mutex
                    // at fork() time).
                    const MSG_CGROUP: &[u8] = b"nono: failed to place child in cgroup\n";
                    // SAFETY: write and _exit are async-signal-safe; we are in the
                    // post-fork child branch where heap allocation is unsafe.
                    unsafe {
                        libc::write(
                            libc::STDERR_FILENO,
                            MSG_CGROUP.as_ptr().cast::<libc::c_void>(),
                            MSG_CGROUP.len(),
                        );
                        libc::_exit(126);
                    }
                }
            }

            // On macOS: place the child in its own process group immediately after fork
            // (D-04, D-05, D-06). This makes getpgid(child) in the parent return
            // child_pid deterministically, so the timeout watchdog's
            // kill(-child_pgrp, SIGKILL) targets only the agent tree — not the parent's
            // process group.
            //
            // GATED ON THE NON-PTY PATH (fixed 2026-09-07). This comment previously
            // read "setup_child_pty will call setsid() which supersedes this ... Both
            // orderings are safe". That premise is FALSE and was a live macOS bug:
            // POSIX requires setsid() to fail with EPERM when the caller is ALREADY a
            // process-group leader, which is exactly what setpgid(0,0) just made this
            // process. On the PTY path the child therefore hit
            // `setsid() failed while configuring child PTY` -> _exit(126), and every
            // `nono shell` on macOS died there. (The parent's subsequent
            // `setpgid ... ESRCH` was downstream noise: the child was already gone.)
            //
            // setsid() creates a new session AND a new process group with pgid == pid,
            // so on the PTY path it fully subsumes what this block is for. It is not
            // merely redundant there, it is harmful, so the block now runs only when
            // there is no PTY. The non-PTY purpose (D-05) is unchanged.
            //
            // The parent-side half of the double-setpgid idiom is gated the same way
            // for the same reason, and the watchdog now refuses any pgid that is not
            // the child's own -- see both sites below.
            //
            // WR-04 / D-06: failure is tolerated (write MSG + continue). If setpgid
            // fails, getpgid in the parent may return the parent's pgrp; the WR-04
            // skip-on-Err logic in the watchdog spawn block fires and the watchdog is
            // skipped rather than targeting a wrong group. This is the conservative
            // choice consistent with the defensive rewrite intent of D-04.
            #[cfg(target_os = "macos")]
            if pty_slave_fd.is_none() {
                const MSG_SETPGID_FAIL: &[u8] =
                    b"nono: setpgid(0,0) failed in supervised child; continuing\n";
                // SAFETY: setpgid is a direct kernel call (POSIX); safe in post-fork
                // context. Making the child its own process-group leader so the timeout
                // watchdog's kill(-child_pgrp, SIGKILL) targets only the agent tree,
                // not the parent's process group. No userspace lock interaction.
                let pgid_ret = unsafe { libc::setpgid(0, 0) };
                if pgid_ret != 0 {
                    // Non-fatal: tolerated per D-06/RESEARCH.md Open Question 1.
                    // WR-04 skip-on-Err in the watchdog spawn block provides the safety net.
                    // SAFETY: write is async-signal-safe.
                    unsafe {
                        libc::write(
                            libc::STDERR_FILENO,
                            MSG_SETPGID_FAIL.as_ptr().cast::<libc::c_void>(),
                            MSG_SETPGID_FAIL.len(),
                        );
                    }
                }
            }

            // On macOS, apply setrlimit BEFORE the sandbox is applied.
            // setrlimit is async-signal-safe per POSIX. No allocation.
            #[cfg(target_os = "macos")]
            if macos_resource_limits.is_some() {
                use nix::sys::resource::{setrlimit, Resource};
                if let Some(bytes) = resource_limits.memory_bytes {
                    // macOS `rlim_t` is u64 (all macOS targets are 64-bit), so the u64
                    // memory_bytes maps directly — no fallible conversion needed.
                    let limit: nix::libc::rlim_t = bytes;
                    // D2 (Phase 68-02): RLIMIT_AS is not reliably enforced on macOS arm64.
                    // dyld pre-maps several hundred MiB of VAS before main() runs; setrlimit
                    // below current VAS usage returns EINVAL. This is a documented macOS kernel
                    // limitation (not enforced, or EINVAL for small values). Best-effort: warn
                    // and continue. `--memory` is best-effort on macOS. Do NOT _exit(126) —
                    // the supervised run must proceed to RLIMIT_NPROC + execve.
                    // CR-01: const MSG_* + libc::write (no format!, no heap alloc).
                    if setrlimit(Resource::RLIMIT_AS, limit, limit).is_err() {
                        const MSG_RLIMIT_AS_WARN: &[u8] =
                            b"nono: setrlimit(RLIMIT_AS) not enforced on macOS (best-effort); continuing\n";
                        // SAFETY: write is async-signal-safe. We are in the post-fork child
                        // branch where heap allocation is unsafe.
                        unsafe {
                            libc::write(
                                libc::STDERR_FILENO,
                                MSG_RLIMIT_AS_WARN.as_ptr().cast::<libc::c_void>(),
                                MSG_RLIMIT_AS_WARN.len(),
                            );
                        }
                        // Do NOT _exit(126) — execution continues to RLIMIT_NPROC + execve.
                    }
                }
                if let Some(n) = resource_limits.max_processes {
                    // Real RLIMIT_NPROC enforcement via raw libc::setrlimit (D-02).
                    // nix v0.31 does not expose Resource::RLIMIT_NPROC on macOS; use
                    // libc::RLIMIT_NPROC directly (= 7 on both aarch64-apple-darwin and
                    // x86_64-apple-darwin, verified in libc 0.2.186).
                    //
                    // baseline+N strategy (D-01, D-03): macos_baseline_uid_count was
                    // computed in the parent before fork via sysctl(KERN_PROC_UID) —
                    // which is NOT async-signal-safe. It is a Copy u64 captured from
                    // the parent; no sysctl or allocation occurs here.
                    //
                    // D-03: RLIMIT_NPROC on macOS is UID-wide (not descendant-tree-scoped
                    // like Linux pids.max). The baseline+N bound means the agent's effective
                    // budget for additional processes is N, but other UID processes can
                    // consume those slots. This is accepted behavior.
                    const MSG_RLIMIT_NPROC_FAIL: &[u8] =
                        b"nono: setrlimit(RLIMIT_NPROC) failed in supervised child; aborting\n";
                    let target_soft: libc::rlim_t =
                        macos_baseline_uid_count.saturating_add(u64::from(n));
                    // Read existing hard limit to avoid EPERM when raising above it (Pitfall 3).
                    // SAFETY: getrlimit is async-signal-safe per POSIX.
                    let mut existing: libc::rlimit = libc::rlimit {
                        rlim_cur: 0,
                        rlim_max: 0,
                    };
                    let got = unsafe { libc::getrlimit(libc::RLIMIT_NPROC, &mut existing) };
                    let hard_limit = if got == 0 && existing.rlim_max != libc::RLIM_INFINITY {
                        existing.rlim_max
                    } else {
                        target_soft
                    };
                    let soft = target_soft.min(hard_limit);
                    let rl = libc::rlimit {
                        rlim_cur: soft,
                        rlim_max: soft,
                    };
                    // SAFETY: setrlimit, write, and _exit are async-signal-safe per POSIX.
                    // macos_baseline_uid_count is a Copy u64 from the parent — no allocation.
                    if unsafe { libc::setrlimit(libc::RLIMIT_NPROC, &rl) } != 0 {
                        unsafe {
                            libc::write(
                                libc::STDERR_FILENO,
                                MSG_RLIMIT_NPROC_FAIL.as_ptr().cast::<libc::c_void>(),
                                MSG_RLIMIT_NPROC_FAIL.len(),
                            );
                            libc::_exit(126);
                        }
                    }
                }
            }

            // The supervisor socket must survive exec into the sandboxed command,
            // and later into any helper (`open-url-helper`) that needs to speak
            // IPC back to the unsandboxed parent. `UnixStream::pair()` creates
            // fds with close-on-exec set, so clear it on the child end here.
            if let Some(fd) = child_sock_fd {
                if let Err(_e) = clear_close_on_exec(fd) {
                    // CR-01: static byte string in post-fork child.
                    const MSG_SOCK: &[u8] =
                        b"nono: failed to clear close-on-exec on supervisor socket\n";
                    // SAFETY: write and _exit are async-signal-safe.
                    unsafe {
                        libc::write(
                            libc::STDERR_FILENO,
                            MSG_SOCK.as_ptr().cast::<libc::c_void>(),
                            MSG_SOCK.len(),
                        );
                        libc::_exit(126);
                    }
                }
            }

            // Set up PTY slave as the child's controlling terminal (elevation only).
            // This gives the child its own terminal so TUI apps can freely
            // change terminal modes without affecting the supervisor.
            // SAFETY: We are in the child after fork, slave_fd is valid.
            if let Some(slave_fd) = pty_slave_fd {
                unsafe { crate::pty_proxy::setup_child_pty(slave_fd) };
            }

            // Apply Landlock FIRST. Landlock's restrict_self() opens path fds
            // for rule creation, so it must run before seccomp-notify is installed.
            // (seccomp-notify traps ALL openat/openat2 syscalls, which would
            // intercept Landlock's own path opens and deadlock.)
            #[cfg(target_os = "linux")]
            {
                match Sandbox::apply(effective_caps) {
                    Ok(_fallback) => {}
                    Err(_e) => {
                        // CR-01: static byte string in post-fork child.
                        const MSG_SANDBOX_LINUX: &[u8] =
                            b"nono: failed to apply sandbox in supervised child\n";
                        // SAFETY: write and _exit are async-signal-safe.
                        unsafe {
                            libc::write(
                                libc::STDERR_FILENO,
                                MSG_SANDBOX_LINUX.as_ptr().cast::<libc::c_void>(),
                                MSG_SANDBOX_LINUX.len(),
                            );
                            libc::_exit(126);
                        }
                    }
                }
            }

            #[cfg(not(target_os = "linux"))]
            {
                if let Err(_e) = Sandbox::apply(effective_caps) {
                    // CR-01: static byte string in post-fork child.
                    const MSG_SANDBOX_OTHER: &[u8] =
                        b"nono: failed to apply sandbox in supervised child\n";
                    // SAFETY: write and _exit are async-signal-safe.
                    unsafe {
                        libc::write(
                            libc::STDERR_FILENO,
                            MSG_SANDBOX_OTHER.as_ptr().cast::<libc::c_void>(),
                            MSG_SANDBOX_OTHER.len(),
                        );
                        libc::_exit(126);
                    }
                }
            }

            // On Linux with capability elevation (or NVIDIA GPU proc-comm
            // mediation, Phase 112 SEC-03): install seccomp-notify filter
            // AFTER Landlock. The kernel evaluates seccomp before LSM hooks
            // regardless of installation order, so the security properties are
            // identical. All openat/openat2 from exec'd child are routed to
            // the supervisor, which can inject fds for approved paths.
            // Without elevation or proc-comm mediation, seccomp is not
            // installed — the child runs with static Landlock capabilities only.
            //
            // On WSL2, seccomp user notification returns EBUSY because WSL2's
            // init already claims the notify listener. The main.rs guards should
            // have disabled these flags, but we check again as defense in depth.
            //
            // Phase 112 SEC-03 (adapted from upstream a3243907, #1284): a
            // required openat seccomp-notify install/handoff failure is now a
            // fatal sandbox-initialization error (child exits 126) rather than
            // a silent warn-and-continue. Silently degrading here would mean
            // the supervisor believes capability elevation / GPU proc-comm
            // mediation is active when it is not, which is a fail-open gap.
            #[cfg(target_os = "linux")]
            let needs_openat_notify = config.capability_elevation || config.proc_comm_notify;
            #[cfg(target_os = "linux")]
            {
                if needs_openat_notify && nono::sandbox::is_wsl2() {
                    // CR-01: static byte string in post-fork child.
                    const MSG_WSL2_NOTIFY: &[u8] =
                        b"nono: WSL2 detected, seccomp-notify required but unavailable\n";
                    // SAFETY: write and _exit are async-signal-safe.
                    unsafe {
                        libc::write(
                            libc::STDERR_FILENO,
                            MSG_WSL2_NOTIFY.as_ptr().cast::<libc::c_void>(),
                            MSG_WSL2_NOTIFY.len(),
                        );
                        libc::_exit(126);
                    }
                } else if needs_openat_notify {
                    if let Some(fd) = child_sock_fd {
                        match nono::sandbox::install_seccomp_notify() {
                            Ok(notify_fd) => {
                                if let Err(_e) = nono::supervisor::socket::send_fd_via_socket(
                                    fd,
                                    notify_fd.as_raw_fd(),
                                ) {
                                    // CR-01: static byte string in post-fork child.
                                    const MSG_SECCOMP_SEND: &[u8] =
                                        b"nono: failed to send seccomp notify fd to supervisor\n";
                                    // SAFETY: write and _exit are async-signal-safe.
                                    unsafe {
                                        libc::write(
                                            libc::STDERR_FILENO,
                                            MSG_SECCOMP_SEND.as_ptr().cast::<libc::c_void>(),
                                            MSG_SECCOMP_SEND.len(),
                                        );
                                        libc::_exit(126);
                                    }
                                }
                            }
                            Err(_e) => {
                                // CR-01: static byte string in post-fork child.
                                const MSG_SECCOMP_FAIL: &[u8] =
                                    b"nono: seccomp-notify required but unavailable\n";
                                // SAFETY: write and _exit are async-signal-safe.
                                unsafe {
                                    libc::write(
                                        libc::STDERR_FILENO,
                                        MSG_SECCOMP_FAIL.as_ptr().cast::<libc::c_void>(),
                                        MSG_SECCOMP_FAIL.len(),
                                    );
                                    libc::_exit(126);
                                }
                            }
                        }
                    } else {
                        // CR-01: static byte string in post-fork child.
                        const MSG_NO_SOCK: &[u8] =
                            b"nono: seccomp-notify required but supervisor socket is unavailable\n";
                        // SAFETY: write and _exit are async-signal-safe.
                        unsafe {
                            libc::write(
                                libc::STDERR_FILENO,
                                MSG_NO_SOCK.as_ptr().cast::<libc::c_void>(),
                                MSG_NO_SOCK.len(),
                            );
                            libc::_exit(126);
                        }
                    }
                }

                // Determine the send-family seccomp filter action using the
                // centralized helper. Both child and parent MUST use the same
                // predicate (af_unix_send_filter_action) with the same config
                // so the notify-fd send/recv are always in sync.
                let has_unix_grants = !config.caps.unix_socket_capabilities().is_empty();
                let send_filter_action = af_unix_send_filter_action(
                    config.seccomp_proxy_fallback,
                    config.af_unix_mediation,
                    has_unix_grants,
                );

                // If the parent determined that network seccomp-notify is
                // needed, install exactly one connect/bind notify filter and
                // tell the parent its fd number.
                //
                // Ordering is critical: the filter is installed AFTER the
                // notify fd number is sent to the parent. This means no
                // fd-based exemption is needed in the filter — the filter is
                // a pure allowlist. The parent uses pidfd_getfd to acquire
                // the fd from this process after reading the number.
                //
                // The notify fd is kept alive in `proxy_notify_fd_keep` past
                // close_inherited_fds so the parent can call pidfd_getfd
                // before the fd is closed. It is O_CLOEXEC and closes at exec.
                let install_network_notify =
                    config.seccomp_proxy_fallback || config.af_unix_mediation.is_pathname();
                let mut proxy_notify_fd_keep: Option<std::os::fd::OwnedFd> = None;
                if install_network_notify && nono::sandbox::is_wsl2() {
                    // Phase 112 SEC-03 (adapted from upstream a3243907, #1284):
                    // required network seccomp-notify setup failures are now
                    // fatal rather than a silent skip.
                    // CR-01: static byte string in post-fork child.
                    const MSG_WSL2_PROXY: &[u8] =
                        b"nono: WSL2 detected, seccomp network notify required but unavailable\n";
                    // SAFETY: write and _exit are async-signal-safe.
                    unsafe {
                        libc::write(
                            libc::STDERR_FILENO,
                            MSG_WSL2_PROXY.as_ptr().cast::<libc::c_void>(),
                            MSG_WSL2_PROXY.len(),
                        );
                        libc::_exit(126);
                    }
                } else if install_network_notify {
                    if let Some(fd) = child_sock_fd {
                        let notify_result = if config.seccomp_proxy_fallback {
                            let has_bind = match effective_caps.network_mode() {
                                nono::NetworkMode::ProxyOnly { bind_ports, .. } => {
                                    !bind_ports.is_empty()
                                }
                                _ => false,
                            };
                            nono::sandbox::install_seccomp_proxy_filter(has_bind)
                        } else {
                            nono::sandbox::install_seccomp_af_unix_filter()
                        };

                        match notify_result {
                            Ok(proxy_notify_fd) => {
                                // Write the raw fd number via write() — not intercepted
                                // by the BPF filter (which only traps connect/bind/send*).
                                // The parent reads this number and calls pidfd_getfd.
                                let fd_num = proxy_notify_fd.as_raw_fd();
                                let fd_bytes = fd_num.to_ne_bytes();
                                let written = loop {
                                    // SAFETY: fd is a valid socket fd; fd_bytes is
                                    // a valid 4-byte buffer.
                                    let n = unsafe {
                                        libc::write(
                                            fd,
                                            fd_bytes.as_ptr().cast::<libc::c_void>(),
                                            fd_bytes.len(),
                                        )
                                    };
                                    if n < 0 && unsafe { *libc::__errno_location() } == libc::EINTR
                                    {
                                        continue;
                                    }
                                    break n;
                                };
                                if written < 0 {
                                    // CR-01: static byte string — format!() is unsafe in the post-fork
                                    // child (heap allocation can deadlock if parent held allocator mutex
                                    // at fork() time). Dynamic errno detail is lost; the message type
                                    // is sufficient for operator diagnosis.
                                    const MSG_PROXY_WRITE_FAIL: &[u8] =
                                        b"nono: failed to write proxy seccomp notify fd number\n";
                                    // SAFETY: write and _exit are async-signal-safe; we are in the
                                    // post-fork child branch where heap allocation is unsafe.
                                    unsafe {
                                        libc::write(
                                            libc::STDERR_FILENO,
                                            MSG_PROXY_WRITE_FAIL.as_ptr().cast::<libc::c_void>(),
                                            MSG_PROXY_WRITE_FAIL.len(),
                                        );
                                        libc::_exit(126);
                                    }
                                }
                                // Block until the parent acks that it has called
                                // pidfd_getfd. This prevents exec (and O_CLOEXEC
                                // closing the notify fd) before the parent acquires
                                // its own copy. read() is not trapped by the BPF
                                // filter (only connect/bind/send* are), so this
                                // does not deadlock. Loop on EINTR so a signal
                                // cannot cause the child to proceed prematurely.
                                let mut ack = [0u8; 1];
                                loop {
                                    // SAFETY: fd is a valid socket fd; ack is a
                                    // valid 1-byte buffer.
                                    let n = unsafe {
                                        libc::read(fd, ack.as_mut_ptr().cast::<libc::c_void>(), 1)
                                    };
                                    if n < 0 && unsafe { *libc::__errno_location() } == libc::EINTR
                                    {
                                        continue;
                                    }
                                    break;
                                }
                                // Keep alive past close_inherited_fds so the parent
                                // can call pidfd_getfd. O_CLOEXEC closes it at exec.
                                proxy_notify_fd_keep = Some(proxy_notify_fd);
                            }
                            Err(_e) => {
                                // CR-01: static byte string — format!() is unsafe in the post-fork
                                // child (heap allocation can deadlock if parent held allocator mutex
                                // at fork() time). The error type is lost; the message conveys the
                                // failure category for operator diagnosis.
                                const MSG_PROXY_FILTER_FAIL: &[u8] =
                                    b"nono: seccomp proxy filter not available\n";
                                // SAFETY: write and _exit are async-signal-safe; we are in the
                                // post-fork child branch where heap allocation is unsafe.
                                unsafe {
                                    libc::write(
                                        libc::STDERR_FILENO,
                                        MSG_PROXY_FILTER_FAIL.as_ptr().cast::<libc::c_void>(),
                                        MSG_PROXY_FILTER_FAIL.len(),
                                    );
                                    libc::_exit(126);
                                }
                            }
                        }
                    } else {
                        // Phase 112 SEC-03 (adapted from upstream a3243907, #1284):
                        // network seccomp-notify was required but no supervisor
                        // socket exists to hand the notify fd through — fatal.
                        // CR-01: static byte string in post-fork child.
                        const MSG_NET_NO_SOCK: &[u8] =
                            b"nono: seccomp network notify required but supervisor socket is unavailable\n";
                        // SAFETY: write and _exit are async-signal-safe.
                        unsafe {
                            libc::write(
                                libc::STDERR_FILENO,
                                MSG_NET_NO_SOCK.as_ptr().cast::<libc::c_void>(),
                                MSG_NET_NO_SOCK.len(),
                            );
                            libc::_exit(126);
                        }
                    }
                }

                // D-01 no-grant path: install a static EPERM filter for send-family
                // syscalls only when ALL of:
                //   1. AF_UNIX pathname mediation is active (is_pathname() = true), AND
                //   2. No unix-socket grants are present (unix_socket_allowlist is empty).
                // This closes the SOCK_DGRAM bypass where a child holding an existing
                // AF_UNIX socket fd could call sendto() → SECCOMP_RET_ALLOW before
                // sandbox lock-down.
                //
                // IMPORTANT: This must NOT install in the default Off mode. In Off mode
                // the child has no AF_UNIX mediation and the filter would blanket-EPERM
                // all datagram sends (UDP/DNS/QUIC) even under NetworkMode::AllowAll —
                // that was the CR-01 regression.
                //
                // WR-02 accepted limitation: if install fails, the child writes a
                // warning to stderr and continues without the filter. On this code path
                // AF_UNIX pathname mediation was explicitly requested, so failing open
                // leaves the SOCK_DGRAM bypass open. Landlock V4 does NOT backstop
                // AF_UNIX sends — this is a real residual risk documented here and in
                // the Phase 87 verification report. Failing closed (_exit(126)) was
                // considered but rejected: a kernel that supports pathname mediation
                // (Landlock V4) but not prctl(PR_SET_SECCOMP, SECCOMP_MODE_FILTER) is
                // exceedingly rare; treating it as fatal would break legitimate
                // deployments. Operators on kernels without seccomp-BPF must understand
                // this limitation.
                if send_filter_action == AfUnixSendFilterAction::StaticEperm {
                    if let Err(_e) = nono::sandbox::install_seccomp_af_unix_nogrant_filter() {
                        const MSG_NOGRANT: &[u8] =
                            b"nono: AF_UNIX no-grant seccomp filter not available (WR-02: bypass residual risk on this kernel)\n";
                        // SAFETY: write is async-signal-safe.
                        unsafe {
                            libc::write(
                                libc::STDERR_FILENO,
                                MSG_NOGRANT.as_ptr().cast::<libc::c_void>(),
                                MSG_NOGRANT.len(),
                            );
                        }
                    }
                }
                if let Some(ref pnf) = proxy_notify_fd_keep {
                    child_keep_fds.push(pnf.as_raw_fd());
                }

                if !linux_child_requires_dumpable(
                    config.capability_elevation,
                    config.seccomp_proxy_fallback || config.af_unix_mediation.is_pathname(),
                    config.proc_comm_notify,
                ) {
                    use nix::sys::prctl;

                    if let Err(_e) = prctl::set_dumpable(false) {
                        // CR-01: static byte string in post-fork child.
                        const MSG_DUMPABLE: &[u8] =
                            b"nono: failed to set PR_SET_DUMPABLE(0) in supervised child\n";
                        // SAFETY: write and _exit are async-signal-safe.
                        unsafe {
                            libc::write(
                                libc::STDERR_FILENO,
                                MSG_DUMPABLE.as_ptr().cast::<libc::c_void>(),
                                MSG_DUMPABLE.len(),
                            );
                            libc::_exit(126);
                        }
                    }
                }
            }

            #[cfg(target_os = "macos")]
            {
                const PT_DENY_ATTACH: libc::c_int = 31;
                unsafe {
                    libc::ptrace(PT_DENY_ATTACH, 0, std::ptr::null_mut::<libc::c_char>(), 0);
                }
            }

            // Close inherited FDs (but keep stdin/stdout/stderr and supervisor socket)
            close_inherited_fds(max_fd, &child_keep_fds);

            // SAFETY: `current_dir_c` was prepared before fork and remains valid
            // for the lifetime of the child. `chdir` is async-signal-safe.
            let chdir_result = unsafe { libc::chdir(current_dir_c.as_ptr()) };
            if chdir_result != 0 {
                const MSG: &[u8] = b"nono: failed to enter child working directory\n";
                // SAFETY: `write` and `_exit` are async-signal-safe and we're in
                // the post-fork child path where higher-level Rust APIs are unsafe.
                unsafe {
                    libc::write(
                        libc::STDERR_FILENO,
                        MSG.as_ptr().cast::<libc::c_void>(),
                        MSG.len(),
                    );
                    libc::_exit(126);
                }
            }

            // Execute using pre-prepared CStrings (no allocation)
            unsafe {
                libc::execve(program_c.as_ptr(), argv_ptrs.as_ptr(), envp_ptrs.as_ptr());
            }

            // execve only returns on error - exit without cleanup
            unsafe { libc::_exit(127) }
            // CR-01-CHILD-ARM-END — DO NOT REMOVE. See sentinel above for rationale.
        }
        Ok(ForkResult::Parent { child }) => {
            if let Some(callback) = on_fork {
                callback(child.as_raw() as u32);
            }

            let mut pty_proxy = if let Some(pty) = pty_pair {
                drop(pty.slave);
                let session_id = pty_session_id
                    .or_else(|| supervisor.map(|s| s.session_id))
                    .unwrap_or("unknown");
                let attach_initial_client =
                    supervisor.map(|s| s.attach_initial_client).unwrap_or(true);
                let detach_sequence = supervisor.and_then(|s| s.detach_sequence);
                match crate::pty_proxy::PtyProxy::new(
                    pty.master,
                    session_id,
                    attach_initial_client,
                    detach_sequence,
                ) {
                    Ok(proxy) => Some(proxy),
                    Err(e) => {
                        let _ = signal::kill(child, Signal::SIGKILL);
                        let _ = waitpid(child, None);
                        return Err(NonoError::SandboxInit(format!(
                            "Failed to create PTY proxy: {}",
                            e
                        )));
                    }
                }
            } else {
                None
            };

            // Destructure socket pair: close child's end, keep supervisor's end
            let supervisor_sock = if let Some((sup, child_end)) = socket_pair {
                drop(child_end);
                Some(sup)
            } else {
                None
            };

            // SC2 (Phase 59-02): Wire bounded read timeout on the supervisor end.
            // A sandboxed child can hold a partial frame open indefinitely (slowloris).
            // Setting a read timeout bounds the stall; a WouldBlock/TimedOut error in
            // recv_message is treated as a non-fatal keep-alive condition (not a kill).
            // Error propagated with ? — fail-secure (abort, not silent degradation).
            //
            // D1 (Phase 68-02): macOS setsockopt(SO_RCVTIMEO) returns EINVAL on AF_UNIX
            // SOCK_STREAM socketpairs — a macOS kernel limitation. The macOS supervisor
            // loop uses poll(200ms) which provides bounded IPC read behavior without
            // requiring socket-level timeouts. Linux: SO_RCVTIMEO is supported; preserve
            // existing Phase 59-02 slowloris protection.
            #[cfg(target_os = "linux")]
            if let Some(ref sock) = supervisor_sock {
                sock.set_read_timeout(Some(crate::timeouts::supervisor_ipc_read_timeout()))?;
            }

            // PARENT: Apply ptrace hardening immediately. This is CRITICAL
            // because the parent is unsandboxed in Supervised mode.
            // Failure to harden is fatal - we kill the child and abort.

            // On Linux, set PR_SET_DUMPABLE(0) on the parent to prevent
            // ptrace attachment. The child stays dumpable only when
            // seccomp-driven procfs inspection is active.
            #[cfg(target_os = "linux")]
            {
                use nix::sys::prctl;
                if let Err(e) = prctl::set_dumpable(false) {
                    let _ = signal::kill(child, Signal::SIGKILL);
                    let _ = waitpid(child, None);
                    return Err(NonoError::SandboxInit(format!(
                        "Failed to verify PR_SET_DUMPABLE(0) on supervised parent: {}. \
                         Aborting: unsandboxed parent must not be ptrace-attachable.",
                        e
                    )));
                }
            }

            #[cfg(target_os = "macos")]
            {
                const PT_DENY_ATTACH: libc::c_int = 31;
                let result = unsafe {
                    libc::ptrace(PT_DENY_ATTACH, 0, std::ptr::null_mut::<libc::c_char>(), 0)
                };
                if result != 0 {
                    let err = std::io::Error::last_os_error();
                    let _ = signal::kill(child, Signal::SIGKILL);
                    let _ = waitpid(child, None);
                    return Err(NonoError::SandboxInit(format!(
                        "Failed to set PT_DENY_ATTACH on supervised parent: {} (errno: {}). \
                         Aborting: unsandboxed parent must not be debugger-attachable.",
                        result, err
                    )));
                }
            }

            // On Linux with capability elevation or NVIDIA GPU proc-comm
            // mediation (Phase 112 SEC-03): receive the required seccomp
            // notify fd from the child. The child installed a seccomp-notify
            // filter and sent the fd via SCM_RIGHTS on the supervisor socket.
            // Only attempt recv when elevation/proc-comm mediation is active
            // (child sends the fd).
            //
            // If the child cannot provide the fd, this is a sandbox
            // initialization failure rather than a degraded mode: silently
            // continuing would mean the supervisor believes capability
            // elevation / GPU proc-comm mediation is active when it is not
            // (adapted from upstream a3243907, #1284).
            #[cfg(target_os = "linux")]
            let seccomp_notify_fd: Option<OwnedFd> =
                if config.capability_elevation || config.proc_comm_notify {
                    if let Some(ref sup_sock) = supervisor_sock {
                        match sup_sock.recv_fd() {
                            Ok(fd) => {
                                debug!("Received seccomp notify fd from child");
                                Some(fd)
                            }
                            Err(e) => {
                                let _ = signal::kill(child, Signal::SIGKILL);
                                let _ = waitpid(child, None);
                                return Err(NonoError::SandboxInit(format!(
                                    "Failed to receive required seccomp notify fd from child: {}",
                                    e
                                )));
                            }
                        }
                    } else {
                        let _ = signal::kill(child, Signal::SIGKILL);
                        let _ = waitpid(child, None);
                        return Err(NonoError::SandboxInit(
                            "Seccomp notify is required but no supervisor socket was created"
                                .to_string(),
                        ));
                    }
                } else {
                    None
                };

            // On Linux: if the parent determined seccomp proxy fallback is needed,
            // receive the proxy notify fd number from the child and acquire the
            // fd via pidfd_getfd. The child writes the raw fd number via write()
            // rather than SCM_RIGHTS so the AF_UNIX BPF filter (installed after
            // the write) cannot intercept it.
            #[cfg(target_os = "linux")]
            let proxy_notify_fd: Option<OwnedFd> = if config.seccomp_proxy_fallback
                || config.af_unix_mediation.is_pathname()
            {
                if let Some(ref sup_sock) = supervisor_sock {
                    match sup_sock.recv_raw_fd_number() {
                        Ok(child_fd_num) => {
                            let result = acquire_fd_from_child(child, child_fd_num);
                            // Always ack so the child's blocking read unblocks
                            // and exec can proceed (O_CLOEXEC closes the fd at
                            // exec, which is safe only after pidfd_getfd ran).
                            // Loop on EINTR so a signal cannot silently drop
                            // the ack and leave the child blocked forever.
                            let ack = [1u8];
                            loop {
                                // SAFETY: sup_sock fd is valid; ack is a
                                // valid 1-byte buffer.
                                let n = unsafe {
                                    libc::write(
                                        sup_sock.as_raw_fd(),
                                        ack.as_ptr().cast::<libc::c_void>(),
                                        1,
                                    )
                                };
                                if n < 0 && unsafe { *libc::__errno_location() } == libc::EINTR {
                                    continue;
                                }
                                break;
                            }
                            match result {
                                Ok(fd) => {
                                    debug!(
                                        "Acquired proxy seccomp notify fd from child via pidfd_getfd"
                                    );
                                    Some(fd)
                                }
                                Err(e) => {
                                    let _ = signal::kill(child, Signal::SIGKILL);
                                    let _ = waitpid(child, None);
                                    return Err(NonoError::SandboxInit(format!(
                                        "Failed to acquire required network seccomp notify fd from child: {}",
                                        e
                                    )));
                                }
                            }
                        }
                        Err(e) => {
                            let _ = signal::kill(child, Signal::SIGKILL);
                            let _ = waitpid(child, None);
                            return Err(NonoError::SandboxInit(format!(
                                "Failed to receive required network seccomp notify fd number from child: {}",
                                e
                            )));
                        }
                    }
                } else {
                    let _ = signal::kill(child, Signal::SIGKILL);
                    let _ = waitpid(child, None);
                    return Err(NonoError::SandboxInit(
                        "Network seccomp notify is required but no supervisor socket was created"
                            .to_string(),
                    ));
                }
            } else {
                None
            };

            // Set up signal forwarding.
            setup_signal_forwarding(child, pty_proxy.as_ref().map(|p| p.poll_fds().0));
            let _signal_forwarding_guard = SignalForwardingGuard;

            // D3 (Phase 68-02): Parent-side setpgid(child, child) closes the fork/setpgid race.
            //
            // POSIX double-setpgid idiom: parent sets child's pgid = child_pid immediately
            // after fork, before getpgid(child) is called for the watchdog. The child also
            // calls setpgid(0,0) in its arm (deployed in 68-01). Whichever executes first
            // succeeds; the second is idempotent (POSIX). This ensures getpgid(child) at the
            // watchdog spawn site always returns child_pid, not the parent's pgid. Permitted
            // from parent on a child that has not yet called execve (POSIX).
            //
            // GATED ON THE NON-PTY PATH (2026-09-07), for the same reason as the
            // child-side half: setpgid(child, child) from HERE also makes the child a
            // process-group leader, so on the PTY path it can win the race and break
            // the child's setsid() with EPERM before the child ever reaches it. Both
            // halves of the idiom must stand down on the PTY path; setsid() performs
            // the equivalent placement itself (new session, pgid == pid).
            #[cfg(target_os = "macos")]
            if pty_slave_fd.is_none() {
                use nix::unistd::setpgid;
                if let Err(e) = setpgid(child, child) {
                    warn!(
                        "parent setpgid({pid}, {pid}) failed ({e}); watchdog will still attempt \
                         getpgid — non-fatal (double-setpgid race may have lost to child arm)",
                        pid = child.as_raw(),
                    );
                }
            }

            // Spawn timeout watchdog AFTER child is spawned.
            // Linux: writes "1\n" to cgroup.kill at deadline (atomically kills all descendants).
            // macOS: sends SIGKILL to child process group at deadline.
            #[cfg(target_os = "linux")]
            let _timeout_watchdog = timeout_deadline.and_then(|deadline| {
                if let Some(ref session) = unix_resource_guard {
                    let cgroup_path = session.path.clone();
                    Some(spawn_linux_timeout_watchdog(deadline, cgroup_path))
                } else {
                    None
                }
            });
            #[cfg(target_os = "macos")]
            let _timeout_watchdog = timeout_deadline.and_then(|deadline| {
                use nix::unistd::getpgid;
                // WR-04: Do NOT fall back to child PID on getpgid failure.
                // If the child has already exited and its PID was reused, falling
                // back to kill(-child_pid, SIGKILL) could target the wrong process
                // group. Instead: if getpgid fails, log and skip the watchdog
                // entirely (return None). There is no PID fallback to avoid
                // wrong-pgrp kill under PID reuse.
                // WR-04 guarded the ERROR case but never the WRONG-VALUE case, and
                // getpgid can succeed while returning the PARENT's pgid: whenever both
                // halves of the double-setpgid idiom lose the race, and now also in the
                // window before a PTY child reaches setsid(), since both halves
                // deliberately stand down on that path. Arming on that value would make
                // the deadline fire kill(-parent_pgrp, SIGKILL) and SIGKILL the
                // supervisor's own process group. So the pgid must BE the child's own.
                //
                // Bounded retry rather than an immediate skip. On the PTY path the
                // child's own setsid() is what establishes pgid == pid, and that is not
                // ordered against this read -- skipping outright would trade a
                // wrong-group kill for silently losing timeout enforcement on every PTY
                // session, which is its own failure. setup_child_pty runs before the
                // sandbox apply, separated from fork() only by fast syscalls, so the
                // settle is microseconds in practice and this costs 0 retries on the
                // non-PTY path (both setpgid halves already ran there).
                const PGID_SETTLE_ATTEMPTS: u32 = 20;
                const PGID_SETTLE_INTERVAL: std::time::Duration =
                    std::time::Duration::from_millis(5);

                let mut last_seen: Option<nix::unistd::Pid> = None;
                for attempt in 0..PGID_SETTLE_ATTEMPTS {
                    match getpgid(Some(child)) {
                        Ok(child_pgrp) if child_pgrp == child => {
                            return Some(supervisor_macos::spawn_macos_timeout_watchdog(
                                deadline, child_pgrp,
                            ));
                        }
                        Ok(child_pgrp) => {
                            last_seen = Some(child_pgrp);
                            if attempt + 1 < PGID_SETTLE_ATTEMPTS {
                                std::thread::sleep(PGID_SETTLE_INTERVAL);
                            }
                        }
                        Err(e) => {
                            warn!(
                                "getpgid({}) failed ({}); skipping timeout watchdog — \
                                 no PID fallback to avoid wrong-pgrp kill under PID reuse",
                                child.as_raw(),
                                e
                            );
                            return None;
                        }
                    }
                }
                warn!(
                    "getpgid({}) never reported the child's own process group (last saw {:?}) \
                     after {}ms; skipping timeout watchdog rather than risk kill(-pgrp) \
                     hitting the supervisor's own process group",
                    child.as_raw(),
                    last_seen.map(nix::unistd::Pid::as_raw),
                    u64::from(PGID_SETTLE_ATTEMPTS) * PGID_SETTLE_INTERVAL.as_millis() as u64,
                );
                None
            });

            // NOTE: peer_pid() is NOT called here. For socketpair() created
            // before fork, LOCAL_PEERPID/SO_PEERCRED return the parent's own PID
            // (credentials are captured at creation time, not updated after fork).
            // Socketpairs are inherently secure: anonymous (no filesystem path),
            // only our forked child has the other end. peer_pid() is useful for
            // named sockets (bind/connect), not socketpair+fork.

            #[cfg(target_os = "macos")]
            let sandbox_log_collector = if supervisor.is_some() {
                let command_name = config
                    .command
                    .first()
                    .and_then(|c| std::path::Path::new(c).file_name())
                    .and_then(|n| n.to_str())
                    .map(str::to_string);
                crate::sandbox_log::SandboxLogCollector::start(child.as_raw(), command_name)
            } else {
                None
            };

            // Build initial-set path lookup for seccomp fast-path (Linux)
            // Stores (resolved_path, is_file) to distinguish file vs directory semantics:
            // - File capabilities: exact match only (no subpath access)
            // - Directory capabilities: subpath access allowed via starts_with
            #[cfg(target_os = "linux")]
            let initial_caps: Vec<supervisor_linux::InitialCapability> = {
                let mut supervisor_caps = config.caps.clone();
                supervisor_caps.remap_procfs_self_references(child.as_raw() as u32, None);
                supervisor_caps
                    .fs_capabilities()
                    .iter()
                    .map(|cap| supervisor_linux::InitialCapability {
                        path: cap.resolved.clone(),
                        access: cap.access,
                        is_file: cap.is_file,
                    })
                    .collect()
            };

            let mut killed_by_timeout = false;
            let (status, denials, ipc_denials) =
                if let (Some(sup_cfg), Some(mut sup_sock)) = (supervisor, supervisor_sock) {
                    #[cfg(target_os = "linux")]
                    {
                        let (status, denials, ipc_denials) = run_supervisor_loop(
                            child,
                            &mut sup_sock,
                            sup_cfg,
                            config.startup_timeout,
                            seccomp_notify_fd.as_ref(),
                            proxy_notify_fd.as_ref(),
                            &initial_caps,
                            trust_interceptor,
                            pty_proxy.as_mut(),
                            &mut killed_by_timeout,
                        )?;
                        (status, denials, ipc_denials)
                    }
                    #[cfg(not(target_os = "linux"))]
                    {
                        let (status, denials) = run_supervisor_loop(
                            child,
                            &mut sup_sock,
                            sup_cfg,
                            config.startup_timeout,
                            trust_interceptor,
                            pty_proxy.as_mut(),
                            &mut killed_by_timeout,
                        )?;
                        (status, denials, Vec::new())
                    }
                } else {
                    let status = wait_for_child_with_pty(
                        child,
                        pty_proxy.as_mut(),
                        config.startup_timeout,
                        &mut killed_by_timeout,
                    )?;
                    (status, Vec::new(), Vec::new())
                };

            let exit_code = match status {
                WaitStatus::Exited(_, code) => {
                    debug!("Supervised child exited with code {}", code);
                    let by_signal = (129..=143).contains(&code);
                    if by_signal && !config.no_diagnostics && !killed_by_timeout {
                        print_terminal_safe_stderr("[nono] Session stopped.");
                    }
                    code
                }
                WaitStatus::Signaled(_, sig, _) => {
                    debug!("Supervised child killed by signal {}", sig);
                    if !config.no_diagnostics && !killed_by_timeout {
                        print_terminal_safe_stderr("[nono] Session stopped.");
                    }
                    128 + sig as i32
                }
                other => {
                    warn!("Unexpected wait status: {:?}", other);
                    1
                }
            };

            let ended = chrono::Local::now().to_rfc3339();
            let finalize_default_redaction_policy;
            let finalize_redaction_policy = if let Some(sup) = supervisor {
                sup.redaction_policy
            } else {
                finalize_default_redaction_policy = nono::ScrubPolicy::secure_default();
                &finalize_default_redaction_policy
            };
            // D-09: diagnostics below keep the CHILD's code; only the value
            // returned to main carries the finalization-failure mapping.
            let reported_exit_code =
                crate::supervised_runtime::finalize_reporting_exit_code(RollbackExitContext {
                    audit_state: audit_state.as_ref(),
                    rollback_state,
                    rollback_status,
                    audit_recorder: audit_recorder.map(|v| &**v),
                    audit_snapshot_state,
                    audit_tracked_paths: crate::rollback_runtime::derive_audit_tracked_paths(
                        config.caps,
                    ),
                    supervisor_network_audit_events: None,
                    audit_integrity_enabled: audit_recorder.is_some(),
                    proxy_handle,
                    executable_identity: executable_identity.as_ref(),
                    audit_signer,
                    redaction_policy: finalize_redaction_policy,
                    started,
                    ended: &ended,
                    command,
                    exit_code,
                    silent,
                    rollback_prompt_disabled,
                });

            // Analyze PTY screen content for sandbox-related errors.
            let error_observation = pty_proxy
                .as_ref()
                .map(|p| {
                    crate::diagnostic::analyze_error_output(
                        &p.screen_plaintext(),
                        config.protected_paths,
                        Some(config.current_dir),
                    )
                })
                .unwrap_or_default();

            let mode = if supervisor.is_some() {
                DiagnosticMode::Supervised
            } else {
                DiagnosticMode::Standard
            };

            #[cfg(target_os = "macos")]
            let sandbox_violations = if supervisor.is_some() {
                let include_historical_sandbox_log =
                    exit_code != 0 || !denials.is_empty() || error_observation.has_findings();
                match sandbox_log_collector {
                    Some(collector) if include_historical_sandbox_log => collector.finish(),
                    Some(collector) => collector.finish_realtime_only(),
                    None => Vec::new(),
                }
            } else {
                Vec::new()
            };
            #[cfg(not(target_os = "macos"))]
            let sandbox_violations = Vec::new();
            let visible_sandbox_violations = filter_suppressed_system_service_violations(
                &sandbox_violations,
                config.suppressed_system_service_operations,
            );

            // Resolve policy explanations for denied paths so the diagnostic
            // can show group names and fix guidance inline. On macOS this is
            // also the source for the run-time profile save prompt.
            let policy_explanations =
                build_policy_explanations(&denials, &visible_sandbox_violations, config.caps);
            let prompt_policy_explanations = policy_explanations.clone();
            let prompt_error_observation = error_observation.clone();

            let should_print_diagnostics = !killed_by_timeout
                && should_print_diagnostic_footer(
                    config.no_diagnostics,
                    exit_code,
                    &denials,
                    &ipc_denials,
                    &visible_sandbox_violations,
                    &error_observation,
                );

            // Print diagnostic footer on non-zero exit or when the PTY
            // output or OS sandbox logs show a likely sandbox-related issue.
            if should_print_diagnostics || config.diagnostics_json {
                let diag_session_id = if supervisor.is_some() {
                    pty_session_id
                        .or_else(|| supervisor.map(|s| s.session_id))
                        .map(str::to_string)
                } else {
                    None
                };

                let default_redaction_policy;
                let redaction_policy = if let Some(supervisor_config) = supervisor {
                    supervisor_config.redaction_policy
                } else {
                    default_redaction_policy = nono::ScrubPolicy::secure_default();
                    &default_redaction_policy
                };

                let canonical_denial_paths: Vec<std::path::PathBuf> = denials
                    .iter()
                    .map(|d| nono::try_canonicalize(&d.path))
                    .collect();
                let mut base_formatter = DiagnosticFormatter::new(config.caps)
                    .with_mode(mode)
                    .with_denials(&denials)
                    .with_ipc_denials(&ipc_denials)
                    .with_sandbox_violations(&sandbox_violations)
                    .with_protected_paths(config.protected_paths)
                    .with_error_observation(error_observation)
                    .with_current_dir(config.current_dir)
                    .with_session_id(diag_session_id)
                    .with_policy_explanations(policy_explanations)
                    .with_suppressed_paths(config.ignored_denial_paths)
                    .with_suppressed_system_service_operations(
                        config.suppressed_system_service_operations,
                    )
                    .with_canonical_denial_paths(canonical_denial_paths);
                if let Some(program) = config.command.first() {
                    base_formatter =
                        base_formatter.with_command(crate::diagnostic::CommandContext {
                            program: program.clone(),
                            resolved_path: config.resolved_program.to_path_buf(),
                            args: nono::scrub_argv_with_policy(config.command, redaction_policy),
                        });
                }

                let diagnostic_report = base_formatter.build_session_report(exit_code);

                if config.diagnostics_json {
                    if let Err(e) =
                        emit_merged_diagnostics_json(&diagnostic_report, config.proxy_diagnostics)
                    {
                        warn!("Failed to emit diagnostics JSON: {e}");
                    }
                }

                if should_print_diagnostics {
                    let formatter = base_formatter.with_session_report(&diagnostic_report);
                    let footer = formatter.format_footer(exit_code);
                    crate::output::print_diagnostic_footer(&footer);
                }
            }

            // Telemetry: emit a security event for each denied path so
            // SecurityEventLayer routes them to dual-emit (Application-log +
            // ETW). The `path` field carries the display string to the Layer,
            // which hashes it via path_hash_for before constructing
            // SecurityEvent — the raw path NEVER reaches ReportEventW (D-08).
            // IL denials (STATUS_ACCESS_DENIED from mandatory-label policy)
            // surface as path-deny DenialRecords on the current Windows backend
            // and are captured here; no distinct label_violation event is
            // emitted because the exec_strategy layer cannot distinguish an
            // IL-sourced denial from an ordinary path deny at this point.
            // EventID 10003 LabelViolation is therefore RESERVED-but-unemitted
            // in Phase 84 (see 84-03-SUMMARY.md §Label-Violation). Plan 84-04
            // must NOT assert EventID 10003 in its gate.
            for denial in &denials {
                tracing::warn!(
                    target: "nono_security::path_deny",
                    path = %denial.path.display(),
                    access = %denial.access,
                    agent_pid = std::process::id(),
                    "path deny"
                );
            }

            if should_offer_profile_save(
                config.no_diagnostics,
                exit_code,
                &prompt_policy_explanations,
                &prompt_error_observation,
                &visible_sandbox_violations,
            ) {
                // Clear the forwarding target before prompting. The child is
                // already dead; keeping CHILD_PID set would cause forward_signal
                // to send Ctrl-C to the dead PID, swallowing it silently.
                clear_signal_forwarding_target();
                let save_result = offer_profile_save_for_child(
                    pty_proxy.as_mut(),
                    ProfileSaveOffer {
                        policy_explanations: &prompt_policy_explanations,
                        error_observation: &prompt_error_observation,
                        caps: config.caps,
                        command: config.command,
                        compared_profile: config.profile_save_base,
                        sandbox_violations: &visible_sandbox_violations,
                        ignored_denial_paths: config.ignored_denial_paths,
                    },
                );
                // #1804: a failed profile-save prompt must not replace the
                // child's own exit code with a generic nono error.
                return Ok(
                    crate::supervised_runtime::preserve_child_exit_after_profile_save(
                        save_result,
                        reported_exit_code,
                        &mut std::io::stderr(),
                    ),
                );
            }

            Ok(reported_exit_code)
        }
        Err(e) => Err(NonoError::SandboxInit(format!("fork() failed: {}", e))),
    }
}

/// Resolve policy explanations for denied paths by querying `query_path`.
///
/// This runs the same logic as `nono why` but inline, so the diagnostic
/// footer can show group names and fix guidance without asking the user
/// to run a separate command.
fn build_policy_explanations(
    denials: &[nono::diagnostic::DenialRecord],
    sandbox_violations: &[nono::SandboxViolation],
    caps: &nono::CapabilitySet,
) -> Vec<crate::diagnostic::PolicyExplanation> {
    use crate::diagnostic::PolicyExplanation;
    use nono::AccessMode;
    use std::collections::BTreeMap;

    // Merge access modes per path so a path denied for both Read and Write
    // produces a single ReadWrite query. Querying each (path, mode) pair
    // independently would let the first insert win and drop the other mode,
    // yielding an incomplete "Fix:" suggestion.
    let mut paths: BTreeMap<std::path::PathBuf, AccessMode> = BTreeMap::new();

    let merge = |existing: AccessMode, incoming: AccessMode| -> AccessMode {
        if existing == incoming {
            existing
        } else {
            AccessMode::ReadWrite
        }
    };

    for denial in denials {
        paths
            .entry(denial.path.clone())
            .and_modify(|a| *a = merge(*a, denial.access))
            .or_insert(denial.access);
    }

    for violation in sandbox_violations {
        let Some(access) = nono::diagnostic::seatbelt_operation_to_access(&violation.operation)
        else {
            continue;
        };
        let Some(target) = violation.target.as_ref() else {
            continue;
        };
        paths
            .entry(std::path::PathBuf::from(target))
            .and_modify(|a| *a = merge(*a, access))
            .or_insert(access);
    }

    if has_keychain_service_violation(sandbox_violations) {
        if let Some(path) = login_keychain_db_path() {
            paths
                .entry(path)
                .and_modify(|a| *a = merge(*a, AccessMode::Read))
                .or_insert(AccessMode::Read);
        }
    }

    let mut explanations = Vec::new();
    for (path, access) in paths {
        match crate::query_ext::query_path(&path, access, caps, &[]) {
            Ok(crate::query_ext::QueryResult::Denied { reason, .. }) => {
                explanations.push(PolicyExplanation {
                    path,
                    access,
                    reason,
                });
            }
            Ok(crate::query_ext::QueryResult::Allowed { .. }) => {
                // Path is actually allowed by policy — the denial came from
                // a different layer (e.g. Landlock timing). Skip.
            }
            Ok(crate::query_ext::QueryResult::NotSandboxed { .. })
            | Ok(crate::query_ext::QueryResult::Scope { .. })
            | Err(_) => {}
        }
    }

    explanations
}

fn has_keychain_service_violation(violations: &[nono::SandboxViolation]) -> bool {
    violations.iter().any(|violation| {
        violation.operation == "mach-lookup"
            && violation
                .target
                .as_deref()
                .is_some_and(is_keychain_service_name)
    })
}

fn is_keychain_service_name(service: &str) -> bool {
    matches!(
        service,
        "com.apple.SecurityServer"
            | "com.apple.securityd"
            | "com.apple.security.keychaind"
            | "com.apple.secd"
            | "com.apple.security.agent"
    )
}

fn login_keychain_db_path() -> Option<PathBuf> {
    crate::config::validated_home()
        .ok()
        .map(|home| PathBuf::from(home).join("Library/Keychains/login.keychain-db"))
}

/// Write merged session and proxy diagnostics JSON to stderr.
fn emit_merged_diagnostics_json(
    report: &SessionDiagnosticReport,
    proxy_diagnostics: Option<&[nono_proxy::ProxyDiagnostic]>,
) -> Result<()> {
    let proxy_json = proxy_diagnostics
        .filter(|d| !d.is_empty())
        .map(|diagnostics| {
            serde_json::to_string(diagnostics)
                .map_err(|e| NonoError::ConfigParse(format!("proxy diagnostics JSON error: {e}")))
        });
    let proxy_json = match proxy_json {
        Some(Ok(json)) => Some(json),
        Some(Err(e)) => return Err(e),
        None => None,
    };
    let pretty =
        SessionDiagnosticReport::merge_with_proxy_json(&report.to_json()?, proxy_json.as_deref())?;
    print_terminal_safe_stderr(&pretty);
    Ok(())
}

fn should_print_diagnostic_footer(
    no_diagnostics: bool,
    exit_code: i32,
    denials: &[nono::diagnostic::DenialRecord],
    ipc_denials: &[nono::diagnostic::IpcDenialRecord],
    sandbox_violations: &[nono::SandboxViolation],
    error_observation: &crate::diagnostic::ErrorObservation,
) -> bool {
    !no_diagnostics
        && (exit_code != 0
            || !denials.is_empty()
            || !ipc_denials.is_empty()
            || !sandbox_violations.is_empty()
            || error_observation.has_findings())
}

fn filter_suppressed_system_service_violations(
    sandbox_violations: &[nono::SandboxViolation],
    suppressed_operations: &[String],
) -> Vec<nono::SandboxViolation> {
    if suppressed_operations.is_empty() {
        return sandbox_violations.to_vec();
    }

    sandbox_violations
        .iter()
        .filter(|violation| {
            nono::diagnostic::seatbelt_operation_to_access(&violation.operation).is_some()
                || !suppressed_operations.contains(&violation.operation)
        })
        .cloned()
        .collect()
}

fn should_offer_profile_save(
    no_diagnostics: bool,
    exit_code: i32,
    policy_explanations: &[crate::diagnostic::PolicyExplanation],
    error_observation: &crate::diagnostic::ErrorObservation,
    sandbox_violations: &[nono::SandboxViolation],
) -> bool {
    !no_diagnostics
        && (exit_code != 0
            || !policy_explanations.is_empty()
            || !error_observation.path_hints.is_empty()
            || !sandbox_violations.is_empty())
}

/// Close inherited file descriptors, keeping stdin/stdout/stderr and specified FDs.
///
/// `max_fd` must be computed in the parent before fork (get_max_fd may allocate).
fn close_inherited_fds(max_fd: i32, keep_fds: &[i32]) {
    for fd in 3..=max_fd {
        if !keep_fds.contains(&fd) {
            unsafe { libc::close(fd) };
        }
    }
}

/// Get the maximum file descriptor number to iterate over.
fn get_max_fd() -> i32 {
    #[cfg(target_os = "linux")]
    {
        if let Ok(entries) = std::fs::read_dir("/proc/self/fd") {
            let max = entries
                .filter_map(|e| e.ok())
                .filter_map(|e| e.file_name().to_str().and_then(|s| s.parse::<i32>().ok()))
                .max()
                .unwrap_or(1024);
            return max;
        }
    }

    let max = unsafe { libc::sysconf(libc::_SC_OPEN_MAX) };
    if max > 0 {
        std::cmp::min(max as i32, 65536)
    } else {
        1024
    }
}

/// Wait for child process while proxying PTY I/O.
fn wait_for_child_with_pty(
    child: Pid,
    pty: Option<&mut crate::pty_proxy::PtyProxy>,
    startup_timeout: Option<StartupTimeoutConfig<'_>>,
    killed_by_timeout: &mut bool,
) -> Result<WaitStatus> {
    let pty = match pty {
        Some(pty) => pty,
        None => {
            return wait_for_child_with_startup_timeout(child, startup_timeout, killed_by_timeout);
        }
    };
    let startup_deadline = startup_timeout.map(|cfg| (Instant::now() + cfg.timeout, cfg));

    loop {
        let (master_fd, client_fd, attach_fd, resize_fd) = pty.poll_fds();
        let mut pfds = [
            libc::pollfd {
                fd: master_fd,
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: client_fd,
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: attach_fd,
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: resize_fd,
                events: libc::POLLIN,
                revents: 0,
            },
        ];

        let ret = unsafe { libc::poll(pfds.as_mut_ptr(), 4, 200) };

        if ret > 0 {
            if !handle_pty_poll_events(
                pty,
                pfds[0].revents,
                pfds[1].revents,
                pfds[2].revents,
                pfds[3].revents,
                "PTY wait loop",
            ) {
                break;
            }
        } else if ret < 0 {
            let err = std::io::Error::last_os_error();
            if err.kind() != std::io::ErrorKind::Interrupted {
                warn!("poll() error in PTY wait loop: {}", err);
                break;
            }
        }

        let pause_requested = drain_pause_pipe();
        if pause_requested {
            pty.sync_current_terminal_winsize();
        }
        let in_band_detach_requested = pty.take_detach_request();
        handle_pty_detach_request(Some(pty), pause_requested, in_band_detach_requested);
        handle_pty_suspension(Some(pty), child);

        match waitpid(child, Some(WaitPidFlag::WNOHANG)) {
            Ok(WaitStatus::StillAlive) => {
                if let Some((deadline, timeout_cfg)) = startup_deadline {
                    if Instant::now() >= deadline && !pty.is_interactive() {
                        notify_startup_termination_for_child(
                            timeout_cfg,
                            pty.has_visible_output(),
                            Some(pty),
                        );
                        *killed_by_timeout = true;
                        let _ = signal::kill(child, Signal::SIGKILL);
                        let status = wait_for_child(child)?;
                        return Ok(status);
                    }
                }
                continue;
            }
            Ok(WaitStatus::Stopped(_, sig)) => {
                debug!("Child stopped by signal {}, keeping supervisor alive", sig);
                continue;
            }
            Ok(WaitStatus::Continued(_)) => {
                debug!("Child continued, waiting for terminal exit");
                continue;
            }
            Ok(status) => return Ok(status),
            Err(nix::errno::Errno::EINTR) => continue,
            Err(e) => {
                return Err(NonoError::SandboxInit(format!("waitpid() failed: {}", e)));
            }
        }
    }

    wait_for_child(child)
}

fn wait_for_child_with_startup_timeout(
    child: Pid,
    startup_timeout: Option<StartupTimeoutConfig<'_>>,
    killed_by_timeout: &mut bool,
) -> Result<WaitStatus> {
    let startup_deadline = startup_timeout.map(|cfg| (Instant::now() + cfg.timeout, cfg));

    loop {
        match waitpid(child, Some(WaitPidFlag::WNOHANG)) {
            Ok(WaitStatus::StillAlive) => {
                if let Some((deadline, timeout_cfg)) = startup_deadline {
                    if Instant::now() >= deadline {
                        notify_startup_termination_for_child(timeout_cfg, true, None);
                        *killed_by_timeout = true;
                        let _ = signal::kill(child, Signal::SIGKILL);
                        return wait_for_child(child);
                    }
                }
                std::thread::sleep(timeouts::CHILD_POLL_INTERVAL);
            }
            Ok(status) => return Ok(status),
            Err(nix::errno::Errno::EINTR) => continue,
            Err(e) => {
                return Err(NonoError::SandboxInit(format!("waitpid() failed: {}", e)));
            }
        }
    }
}

/// Wait for child process, handling EINTR from signals.
fn wait_for_child(child: Pid) -> Result<WaitStatus> {
    loop {
        match waitpid(child, Some(WaitPidFlag::empty())) {
            Ok(status) => return Ok(status),
            Err(nix::errno::Errno::EINTR) => {
                // Interrupted by signal, retry
                continue;
            }
            Err(e) => {
                return Err(NonoError::SandboxInit(format!("waitpid() failed: {}", e)));
            }
        }
    }
}

/// Set up signal forwarding from parent to child.
///
/// Signals received by the parent are forwarded to the child process.
/// This ensures Ctrl+C, SIGTERM, etc. properly reach the sandboxed command.
///
/// # Process-Global State
///
/// This function uses process-global static storage for the child PID because
/// Unix signal handlers cannot access thread-local or instance-specific state.
/// This means:
///
/// - Only one `execute_supervised` invocation can be active at a time
/// - Concurrent calls from different threads would corrupt the child PID
/// - This is enforced by the thread count check in `execute_supervised`
///
/// This is acceptable because:
/// 1. `execute_supervised` is CLI code, not library code (per DESIGN-supervisor.md)
/// 2. The fork+wait model inherently requires single-threaded execution
/// 3. Library consumers would use `Sandbox::apply()` directly, not the fork machinery
fn setup_signal_forwarding(child: Pid, pty_master_fd: Option<i32>) {
    // ==================== SAFETY INVARIANT ====================
    // This static variable is ONLY safe because execute_supervised()
    // verifies single-threaded execution BEFORE calling this function.
    //
    // DO NOT call this function without first verifying:
    //   get_thread_count() == 1
    //
    // If threading is ever introduced before this point, this code
    // becomes a race condition where signals could be forwarded to
    // the wrong process (or a non-existent one).
    // ===========================================================
    //
    // Why this design:
    // - Unix signal handlers cannot access thread-local storage
    // - Unix signal handlers cannot access instance data
    // - The only safe option is process-global static storage
    // - AtomicI32 ensures atomic reads/writes
    CHILD_PID.store(child.as_raw(), std::sync::atomic::Ordering::SeqCst);
    PTY_MASTER_FD.store(
        pty_master_fd.unwrap_or(-1),
        std::sync::atomic::Ordering::SeqCst,
    );
    create_pause_pipe();

    // Install signal handlers for common signals
    // SAFETY: signal handlers are async-signal-safe (only call kill())
    unsafe {
        for sig in &[
            Signal::SIGINT,
            Signal::SIGTERM,
            Signal::SIGHUP,
            Signal::SIGQUIT,
            Signal::SIGUSR1,
        ] {
            if let Err(e) = signal::signal(*sig, signal::SigHandler::Handler(forward_signal)) {
                debug!("Failed to install handler for {:?}: {}", sig, e);
            }
        }

        if pty_master_fd.is_some() {
            if let Err(e) = signal::signal(
                Signal::SIGWINCH,
                signal::SigHandler::Handler(forward_signal),
            ) {
                debug!("Failed to install SIGWINCH handler: {:?}", e);
            }
        }
    }
}

static CHILD_PID: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);
static PTY_MASTER_FD: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(-1);
static PAUSE_PIPE_WRITE: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(-1);
static PAUSE_PIPE_READ: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(-1);

fn create_pause_pipe() -> i32 {
    let mut fds = [0i32; 2];
    let ret = unsafe { libc::pipe(fds.as_mut_ptr()) };
    if ret != 0 {
        return -1;
    }
    unsafe {
        libc::fcntl(fds[0], libc::F_SETFL, libc::O_NONBLOCK);
        libc::fcntl(fds[1], libc::F_SETFL, libc::O_NONBLOCK);
        libc::fcntl(fds[0], libc::F_SETFD, libc::FD_CLOEXEC);
        libc::fcntl(fds[1], libc::F_SETFD, libc::FD_CLOEXEC);
    }
    PAUSE_PIPE_READ.store(fds[0], std::sync::atomic::Ordering::SeqCst);
    PAUSE_PIPE_WRITE.store(fds[1], std::sync::atomic::Ordering::SeqCst);
    fds[0]
}

fn drain_pause_pipe() -> bool {
    let read_fd = PAUSE_PIPE_READ.load(std::sync::atomic::Ordering::SeqCst);
    if read_fd < 0 {
        return false;
    }
    let mut buf = [0u8; 16];
    let n = unsafe { libc::read(read_fd, buf.as_mut_ptr().cast(), buf.len()) };
    n > 0
}

fn close_pause_pipe() {
    let r = PAUSE_PIPE_READ.swap(-1, std::sync::atomic::Ordering::SeqCst);
    let w = PAUSE_PIPE_WRITE.swap(-1, std::sync::atomic::Ordering::SeqCst);
    if r >= 0 {
        unsafe { libc::close(r) };
    }
    if w >= 0 {
        unsafe { libc::close(w) };
    }
}

extern "C" fn forward_signal(sig: libc::c_int) {
    let child_raw = CHILD_PID.load(std::sync::atomic::Ordering::SeqCst);
    if child_raw > 0 {
        if sig == libc::SIGWINCH {
            let master_fd = PTY_MASTER_FD.load(std::sync::atomic::Ordering::SeqCst);
            if master_fd >= 0 {
                let mut ws: libc::winsize = unsafe { std::mem::zeroed() };
                unsafe {
                    if libc::ioctl(libc::STDOUT_FILENO, libc::TIOCGWINSZ, &mut ws) == 0 {
                        libc::ioctl(master_fd, libc::TIOCSWINSZ, &ws);
                    }
                }
            }
        } else if sig == libc::SIGUSR1 {
            let wfd = PAUSE_PIPE_WRITE.load(std::sync::atomic::Ordering::SeqCst);
            if wfd >= 0 {
                unsafe {
                    libc::write(wfd, b"P".as_ptr().cast(), 1);
                }
            }
        } else {
            unsafe {
                libc::kill(child_raw, sig);
            }
        }
    } else if matches!(
        sig,
        libc::SIGINT | libc::SIGTERM | libc::SIGHUP | libc::SIGQUIT
    ) {
        // No child to forward to (e.g. during the post-exit profile-save prompt).
        // For termination signals, restore the default handler and re-raise so
        // the signal takes its default action (terminating nono) rather than
        // being swallowed. Non-termination signals (SIGWINCH, SIGUSR1) are
        // ignored here — their forwarding targets (PTY master, pause pipe) are
        // already torn down.
        unsafe {
            libc::signal(sig, libc::SIG_DFL);
            libc::raise(sig);
        }
    }
}

fn clear_signal_forwarding_target() {
    CHILD_PID.store(0, std::sync::atomic::Ordering::SeqCst);
    PTY_MASTER_FD.store(-1, std::sync::atomic::Ordering::SeqCst);
    close_pause_pipe();
}

fn detach_client_for_session(pty: &mut crate::pty_proxy::PtyProxy) -> bool {
    pty.detach()
}

fn restore_terminal_after_detach() {
    crate::pty_proxy::write_detach_terminal_reset(libc::STDOUT_FILENO);
    crate::pty_proxy::write_detach_notice(libc::STDERR_FILENO);
}

fn handle_pty_poll_events(
    pty: &mut crate::pty_proxy::PtyProxy,
    master_revents: libc::c_short,
    client_revents: libc::c_short,
    attach_revents: libc::c_short,
    resize_revents: libc::c_short,
    loop_name: &str,
) -> bool {
    if master_revents & libc::POLLIN != 0 && !pty.proxy_master_to_client() {
        debug!("Stopping {loop_name} after PTY master relay failure");
        return false;
    }
    if client_revents & libc::POLLIN != 0 && !pty.proxy_client_to_master() {
        debug!("Stopping {loop_name} after PTY client relay failure");
        return false;
    }
    if attach_revents & libc::POLLIN != 0 {
        pty.try_accept();
    }
    if resize_revents & libc::POLLIN != 0 {
        pty.apply_resize_update();
    }
    true
}

fn handle_pty_detach_request(
    pty: Option<&mut crate::pty_proxy::PtyProxy>,
    pause_requested: bool,
    in_band_detach_requested: bool,
) {
    if pause_requested {
        info!("PTY detach requested via SIGUSR1 control signal");
    }
    if in_band_detach_requested {
        info!("PTY detach requested via in-band key sequence");
    }
    if (pause_requested || in_band_detach_requested) && pty.is_some_and(detach_client_for_session) {
        restore_terminal_after_detach();
    }
}

/// Send `sig` to the PTY's foreground process group, falling back to `child`.
///
/// A shell (bash) running a foreground job (vim) puts that job in its own
/// process group and makes it the PTY's foreground PG. Job-control signals must
/// reach that whole group, not just the immediate child, so we query it via
/// tcgetpgrp on the master fd and signal the negated PGID. On any error we fall
/// back to the bare child.
fn signal_pty_foreground_group(pty: &crate::pty_proxy::PtyProxy, child: Pid, sig: Signal) {
    match nix::unistd::tcgetpgrp(pty.master_fd()) {
        Ok(pgid) => {
            let _ = signal::kill(Pid::from_raw(-pgid.as_raw()), sig);
        }
        Err(_) => {
            let _ = signal::kill(child, sig);
        }
    }
}

/// Handle a Ctrl-Z suspension request intercepted by the PtyProxy.
///
/// The handling depends on whether the PTY foreground group is nono's direct
/// child. A nested job (e.g. vim under `bash -i`) is NOT orphaned — its parent
/// shell is in the same session — so the kernel delivers normal job-control
/// signals: we forward a plain SIGTSTP and let the inner shell suspend/resume
/// it. The direct child is orphaned (setsid() put it in a new session whose
/// parent, nono, is elsewhere), so the kernel drops SIGTSTP and we must drive
/// suspension manually: SIGSTOP, restore the terminal, raise(SIGTSTP) on nono
/// itself, then SIGCONT on resume.
fn handle_pty_suspension(pty: Option<&mut crate::pty_proxy::PtyProxy>, child: Pid) {
    let pty = match pty {
        Some(p) => p,
        None => return,
    };

    if !pty.take_suspension_request() {
        return;
    }

    let fg_pgid = nix::unistd::tcgetpgrp(pty.master_fd()).ok();
    let child_is_foreground = match fg_pgid {
        Some(pgid) => pgid.as_raw() == child.as_raw(),
        None => true,
    };

    // Nested job: forward SIGTSTP and let the inner shell handle it. Do not
    // waitpid() — the stopped job is not our child, and the inner shell is
    // already blocked waiting on it, so waiting here would hang.
    if !child_is_foreground {
        if let Some(pgid) = fg_pgid {
            let _ = signal::kill(Pid::from_raw(-pgid.as_raw()), Signal::SIGTSTP);
        }
        return;
    }

    // Direct child (orphaned PG): SIGSTOP is uncatchable, unlike SIGTSTP which
    // an interactive bash ignores, so it forces the stopped state immediately.
    signal_pty_foreground_group(pty, child, Signal::SIGSTOP);

    loop {
        match waitpid(child, Some(WaitPidFlag::WUNTRACED)) {
            Ok(WaitStatus::Stopped(_, sig)) => {
                debug!("Child stopped by signal {:?} for suspension", sig);
                break;
            }
            Ok(WaitStatus::Exited(..) | WaitStatus::Signaled(..)) => {
                return;
            }
            Err(nix::errno::Errno::EINTR) => continue,
            Err(_) => return,
            _ => {}
        }
    }

    // Save raw settings for restore-on-resume, and preserve the
    // cooked settings for later detach (restore_terminal consumes them).
    let raw_termios = nix::sys::termios::tcgetattr(std::io::stdin()).ok();
    let cooked_termios = pty.saved_termios.clone();

    // Exit the alternate screen so the shell's "[1]+ Stopped" prompt shows on
    // the normal screen, then restore cooked mode.
    pty.leave_screen_for_suspension();
    pty.restore_terminal();

    // Stop nono itself. The shell shows "[1]+  Stopped   nono run ..."
    // When user types 'fg', the shell sends SIGCONT and we resume here.
    unsafe {
        let _ = signal::signal(Signal::SIGTSTP, signal::SigHandler::SigDfl);
    }
    let _ = signal::raise(Signal::SIGTSTP);

    // --- Resumed by SIGCONT from fg ---

    // Restore raw mode for PTY I/O.
    if let Some(termios) = raw_termios {
        let _ = nix::sys::termios::tcsetattr(
            std::io::stdin(),
            nix::sys::termios::SetArg::TCSANOW,
            &termios,
        );
    }
    // Restore cooked settings so detach works correctly later.
    pty.saved_termios = cooked_termios;

    // Re-enter the alternate screen the child was using before resuming it.
    pty.reenter_screen_for_resume();

    signal_pty_foreground_group(pty, child, Signal::SIGCONT);

    // SIGSTOP doesn't give the child a chance to clean up its terminal state.
    // When resumed, TUI apps (opencode, vim, htop) don't know they need to
    // redraw because they missed the TSTP/CONT cycle they normally rely on.
    // Sending SIGWINCH to the foreground group triggers a full redraw in both
    // the shell and any nested TUI.
    signal_pty_foreground_group(pty, child, Signal::SIGWINCH);
}

struct SignalForwardingGuard;

impl Drop for SignalForwardingGuard {
    fn drop(&mut self) {
        clear_signal_forwarding_target();
    }
}
/// Get the current thread count for the process.
///
/// Used to verify single-threaded execution before fork().
/// Returns an error if the count cannot be determined, since fork()
/// safety depends on knowing the exact thread count.
fn get_thread_count() -> Result<usize> {
    #[cfg(target_os = "linux")]
    {
        // On Linux, read /proc/self/status for accurate thread count
        let status = std::fs::read_to_string("/proc/self/status").map_err(|e| {
            NonoError::SandboxInit(format!(
                "Cannot read /proc/self/status for thread count: {e}"
            ))
        })?;
        for line in status.lines() {
            if let Some(count_str) = line.strip_prefix("Threads:") {
                return count_str.trim().parse::<usize>().map_err(|e| {
                    NonoError::SandboxInit(format!("Cannot parse thread count: {e}"))
                });
            }
        }
        Err(NonoError::SandboxInit(
            "Thread count not found in /proc/self/status".to_string(),
        ))
    }

    #[cfg(target_os = "macos")]
    {
        // On macOS, use mach APIs to get thread count
        // SAFETY: These are read-only queries about our own process
        #[allow(deprecated)] // libc recommends mach2 crate, but this is a simple defensive check
        unsafe {
            let task = libc::mach_task_self();
            let mut thread_list: libc::thread_act_array_t = std::ptr::null_mut();
            let mut thread_count: libc::mach_msg_type_number_t = 0;

            // task_threads returns all threads in the task
            let result = libc::task_threads(task, &mut thread_list, &mut thread_count);

            if result == libc::KERN_SUCCESS && !thread_list.is_null() {
                // Deallocate the thread list (required by mach API contract)
                let list_size = thread_count as usize * std::mem::size_of::<libc::thread_act_t>();
                libc::vm_deallocate(task, thread_list as libc::vm_address_t, list_size);
                return Ok(thread_count as usize);
            }
        }
        Err(NonoError::SandboxInit(
            "Cannot determine thread count via mach task_threads API".to_string(),
        ))
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        Err(NonoError::SandboxInit(
            "Cannot determine thread count on this platform".to_string(),
        ))
    }
}

/// Supervisor IPC event loop (non-Linux).
///
/// Polls the supervisor socket and PTY relay fds for activity.
/// Uses `poll(2)` with a 200ms timeout to periodically check child status.
/// Returns the child's wait status and any denial records collected.
#[cfg(not(target_os = "linux"))]
fn run_supervisor_loop(
    child: Pid,
    sock: &mut SupervisorSocket,
    config: &SupervisorConfig<'_>,
    startup_timeout: Option<StartupTimeoutConfig<'_>>,
    mut trust_interceptor: Option<crate::trust_intercept::TrustInterceptor>,
    mut pty: Option<&mut crate::pty_proxy::PtyProxy>,
    killed_by_timeout: &mut bool,
) -> Result<(WaitStatus, Vec<DenialRecord>)> {
    let sock_fd = sock.as_raw_fd();
    let mut denials = Vec::new();
    let mut seen_request_ids = HashSet::new();
    let startup_deadline = startup_timeout.map(|cfg| (Instant::now() + cfg.timeout, cfg));
    // SC1 (Phase 59-02): keep-alive predicate for the URL-open/direct-IPC listener fd.
    //
    // On macOS, the supervisor IPC socket (`sock_fd`) serves as the URL-open and
    // direct-IPC rendezvous. A child may close its IPC connection transiently (e.g.
    // when the open-url helper exits after sending a URL-open request) and then
    // reconnect. The original code broke out of the loop on the first POLLHUP or
    // recv_message error, tearing down supervision prematurely.
    //
    // Fix (mirrors the Linux arm at exec_strategy.rs:2478): set `sock_fd_active =
    // false` (demote the fd in poll to -1 so it is ignored) instead of `break`,
    // when there are still PTY relay fds active. The loop survives on the PTY fds
    // and re-accepts when the child reconnects. When there is no PTY relay, a
    // disconnect on the supervisor socket is still a legitimate termination signal.
    //
    // Narrower-by-default per the fail-secure rule: keep-alive scoped to this single
    // fd only. PTY relay fds retain their existing break/demotion logic (untouched).
    let mut sock_fd_active = true;

    loop {
        let (pty_master, pty_client, pty_attach, pty_resize) =
            pty.as_ref().map_or((-1, -1, -1, -1), |p| p.poll_fds());
        let mut pfds = [
            libc::pollfd {
                fd: if sock_fd_active { sock_fd } else { -1 },
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: pty_master,
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: pty_client,
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: pty_attach,
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: pty_resize,
                events: libc::POLLIN,
                revents: 0,
            },
        ];

        let ret = unsafe { libc::poll(pfds.as_mut_ptr(), 5, 200) };

        if ret > 0 {
            if sock_fd_active && pfds[0].revents & (libc::POLLHUP | libc::POLLERR) != 0 {
                if pty.is_some() {
                    // SC1: PTY relay still active — demote the IPC socket fd instead
                    // of breaking. The loop survives and re-accepts on reconnect.
                    debug!("Supervisor socket closed by child; PTY relay active, keeping supervisor alive");
                    sock_fd_active = false;
                } else {
                    debug!("Supervisor socket closed by child");
                    break;
                }
            }
            if sock_fd_active && pfds[0].revents & libc::POLLIN != 0 {
                match sock.recv_message() {
                    Ok(msg) => {
                        if let Err(e) = handle_supervisor_message(
                            sock,
                            msg,
                            child,
                            config,
                            &mut denials,
                            &mut seen_request_ids,
                            trust_interceptor.as_mut(),
                            pty.as_deref_mut(),
                        ) {
                            warn!("Error handling supervisor message: {}", e);
                        }
                    }
                    Err(e) => {
                        // SC2 / fail-closed: a WouldBlock/TimedOut from recv_message is
                        // a bounded read-timeout firing (partial/stalled frame). Treat it
                        // as a non-fatal keep-alive condition — never grant a capability
                        // on a partial or timed-out request. Only a genuine disconnect
                        // triggers the demote→continue path.
                        let is_timeout = matches!(
                            e.to_string().as_str(),
                            s if s.contains("timed out") || s.contains("WouldBlock") || s.contains("would block")
                        );
                        if is_timeout {
                            debug!("Supervisor socket read timeout (partial frame stall); keeping supervision alive");
                            // Non-fatal: loop continues, sandbox intact, no capability granted.
                        } else if pty.is_some() {
                            // SC1: disconnect error but PTY relay still active — demote.
                            debug!("Error receiving supervisor message: {}; PTY relay active, keeping supervisor alive", e);
                            sock_fd_active = false;
                        } else {
                            debug!("Error receiving supervisor message: {}", e);
                            break;
                        }
                    }
                }
            }

            if let Some(ref mut p) = pty {
                if !handle_pty_poll_events(
                    p,
                    pfds[1].revents,
                    pfds[2].revents,
                    pfds[3].revents,
                    pfds[4].revents,
                    "supervisor loop",
                ) {
                    break;
                }
            }
        } else if ret < 0 {
            let err = std::io::Error::last_os_error();
            if err.kind() != std::io::ErrorKind::Interrupted {
                warn!("poll() error in supervisor loop: {}", err);
                break;
            }
        }

        let pause_requested = drain_pause_pipe();
        if let Some(ref mut p) = pty {
            if pause_requested {
                p.sync_current_terminal_winsize();
            }
        }
        let in_band_detach_requested = pty.as_mut().is_some_and(|p| p.take_detach_request());
        handle_pty_detach_request(
            pty.as_deref_mut(),
            pause_requested,
            in_band_detach_requested,
        );
        handle_pty_suspension(pty.as_deref_mut(), child);

        match waitpid(child, Some(WaitPidFlag::WNOHANG)) {
            Ok(WaitStatus::StillAlive) => {
                if let Some((deadline, timeout_cfg)) = startup_deadline {
                    if Instant::now() >= deadline
                        && !pty.as_ref().is_some_and(|p| p.is_interactive())
                    {
                        notify_startup_termination_for_child(
                            timeout_cfg,
                            pty.as_ref().is_some_and(|p| p.has_visible_output()),
                            pty.as_deref_mut(),
                        );
                        *killed_by_timeout = true;
                        let _ = signal::kill(child, Signal::SIGKILL);
                        return Ok((wait_for_child(child)?, denials));
                    }
                }
                continue;
            }
            Ok(WaitStatus::Stopped(_, sig)) => {
                debug!("Child stopped by signal {}, keeping supervisor alive", sig);
                continue;
            }
            Ok(WaitStatus::Continued(_)) => {
                debug!("Child continued, keeping supervisor alive");
                continue;
            }
            Ok(status) => return Ok((status, denials)),
            Err(nix::errno::Errno::EINTR) => continue,
            Err(nix::errno::Errno::ECHILD) => {
                warn!("Child already reaped in supervisor loop");
                return Ok((WaitStatus::Exited(child, 1), denials));
            }
            Err(e) => {
                return Err(NonoError::SandboxInit(format!(
                    "waitpid() failed in supervisor loop: {}",
                    e
                )));
            }
        }
    }

    let status = wait_for_child(child)?;
    Ok((status, denials))
}

/// Reap descendants that reparented onto this supervisor (a child-subreaper),
/// so short-lived detached processes don't linger as zombies for the session.
///
/// Only terminated children are consumed, so a live child is never affected.
/// If the primary `child` is reaped here, its status is returned rather than
/// dropped.
///
/// # Why this is not a bare `waitpid(-1)` (WR-01)
///
/// `waitpid(-1, WNOHANG)` is process-global: it reaps *any* terminated direct
/// child, including one whose exit status another part of this same process is
/// about to collect through a `std::process::Child` (session hooks, for
/// example). Stealing that status makes libstd's later `wait()` /
/// `wait_with_output()` fail with `ECHILD` — a spurious failure for a
/// subprocess that actually succeeded — and frees the pid for recycling while a
/// live handle still refers to it. The CR-03 fix made this more consequential,
/// not less, by establishing this reaper as the primary exit-detection path.
///
/// So when anything is registered in [`crate::owned_children`], reap by
/// explicit pid instead, skipping registered pids. The registry mutex is held
/// for the whole (non-blocking) pass, and `spawn_owned` holds it across the
/// spawn, so a child can never exist unregistered while this runs.
///
/// The fast path — nothing registered, hence nothing to protect — keeps the
/// cheap process-global wait.
#[cfg(target_os = "linux")]
fn reap_reparented_orphans(child: Pid) -> Option<WaitStatus> {
    let owned = crate::owned_children::lock_owned_pids();
    if owned.is_empty() {
        return reap_any_terminated_child(child);
    }

    let mut primary_status = None;
    for pid in direct_child_pids() {
        if owned.contains(&pid) {
            continue;
        }
        let target = Pid::from_raw(pid);
        loop {
            match waitpid(target, Some(WaitPidFlag::WNOHANG)) {
                Ok(
                    status @ (WaitStatus::Exited(reaped, _) | WaitStatus::Signaled(reaped, _, _)),
                ) => {
                    if reaped == child {
                        primary_status = Some(status);
                    } else {
                        debug!("Reaped reparented orphan {}", reaped);
                    }
                }
                // Still alive, or stopped/continued (not requested, so not
                // reported): nothing to consume for this pid.
                Ok(_) => {}
                Err(nix::errno::Errno::EINTR) => continue,
                // Already gone, or never ours (the /proc snapshot raced).
                Err(nix::errno::Errno::ECHILD) => {}
                Err(e) => debug!("waitpid({}) during orphan reap failed: {}", pid, e),
            }
            break;
        }
    }
    primary_status
}

/// `waitpid(-1, WNOHANG)` drain. Safe only when no in-process
/// `std::process::Child` handle is outstanding — see `reap_reparented_orphans`.
#[cfg(target_os = "linux")]
fn reap_any_terminated_child(child: Pid) -> Option<WaitStatus> {
    loop {
        match waitpid(Some(Pid::from_raw(-1)), Some(WaitPidFlag::WNOHANG)) {
            Ok(status @ (WaitStatus::Exited(pid, _) | WaitStatus::Signaled(pid, _, _))) => {
                if pid == child {
                    return Some(status);
                }
                debug!("Reaped reparented orphan {}", pid);
            }
            // Nothing reapable now; no WUNTRACED/WCONTINUED, so ignore stop/continue.
            Ok(_) => return None,
            Err(nix::errno::Errno::EINTR) => continue,
            Err(nix::errno::Errno::ECHILD) => return None,
            Err(e) => {
                debug!("waitpid(-1) during orphan reap failed: {}", e);
                return None;
            }
        }
    }
}

/// Direct children of this process, as reported by
/// `/proc/self/task/<tid>/children`.
///
/// The union over every thread is required: a task reparented onto a
/// subreaper is attached to whichever of its threads the kernel picked, not
/// necessarily the group leader. Zombies are listed, which is exactly what we
/// need to reap.
///
/// Returns an empty list when `/proc` is unavailable or the kernel was built
/// without `CONFIG_PROC_CHILDREN`. That is fail-safe rather than fail-open:
/// nothing is reaped this pass (orphans linger as zombies for the session, as
/// they did before subreaping existed), and no status is stolen. It only
/// applies while an owned child is outstanding — otherwise the caller takes
/// the `waitpid(-1)` fast path.
#[cfg(target_os = "linux")]
fn direct_child_pids() -> Vec<i32> {
    let mut pids = Vec::new();
    let Ok(tasks) = std::fs::read_dir("/proc/self/task") else {
        debug!("Could not enumerate /proc/self/task; skipping orphan reap pass");
        return pids;
    };
    for task in tasks.flatten() {
        let Ok(contents) = std::fs::read_to_string(task.path().join("children")) else {
            continue;
        };
        pids.extend(
            contents
                .split_ascii_whitespace()
                .filter_map(|tok| tok.parse::<i32>().ok()),
        );
    }
    pids.sort_unstable();
    pids.dedup();
    pids
}

/// Supervisor IPC event loop for capability expansion (Linux).
///
/// Multiplexes between:
/// - seccomp notify fd (openat/openat2 interceptions from the child)
/// - supervisor socket (explicit capability requests from SDK clients)
/// - PTY relay (real terminal <-> PTY master), when present
/// - child process exit via non-blocking `waitpid()`
///
/// When a seccomp notification or a supervisor-socket request requires
/// interactive approval, the relay is paused through
/// `request_approval_with_relay_paused` (pending child output drained,
/// terminal restored to canonical mode) so the user can type a response.
/// After the prompt, raw mode is re-entered and the relay resumes.
///
/// The relay is optional: when `capability_elevation` is off, no PTY is
/// allocated but the supervisor loop still runs for trust interception over
/// the IPC socket.
///
/// Returns the child's wait status and any denial records collected.
#[cfg(target_os = "linux")]
#[allow(clippy::too_many_arguments)]
fn run_supervisor_loop(
    child: Pid,
    sock: &mut SupervisorSocket,
    config: &SupervisorConfig<'_>,
    startup_timeout: Option<StartupTimeoutConfig<'_>>,
    seccomp_fd: Option<&OwnedFd>,
    proxy_seccomp_fd: Option<&OwnedFd>,
    initial_caps: &[supervisor_linux::InitialCapability],
    trust_interceptor: Option<crate::trust_intercept::TrustInterceptor>,
    pty: Option<&mut crate::pty_proxy::PtyProxy>,
    killed_by_timeout: &mut bool,
) -> Result<(
    WaitStatus,
    Vec<DenialRecord>,
    Vec<nono::diagnostic::IpcDenialRecord>,
)> {
    // Budget for recording denied network syscalls individually (#2047 Linux
    // slice; defaults equal the former shared limiter). Enforcement is never
    // throttled, only denial bookkeeping.
    let mut network_throttle = supervisor_linux::NetworkDenialThrottle::new(10, 5);
    let result = run_supervisor_loop_inner(
        child,
        sock,
        config,
        startup_timeout,
        seccomp_fd,
        proxy_seccomp_fd,
        initial_caps,
        trust_interceptor,
        pty,
        killed_by_timeout,
        &mut network_throttle,
    );
    // The loop has several exits (orphan reaping, startup timeout, errors), so
    // report denials that were enforced but not individually recorded here,
    // where every exit passes, rather than at any one of them.
    supervisor_linux::flush_suppressed_network_denials(config, &mut network_throttle);
    result
}

#[cfg(target_os = "linux")]
#[allow(clippy::too_many_arguments)]
fn run_supervisor_loop_inner(
    child: Pid,
    sock: &mut SupervisorSocket,
    config: &SupervisorConfig<'_>,
    startup_timeout: Option<StartupTimeoutConfig<'_>>,
    seccomp_fd: Option<&OwnedFd>,
    proxy_seccomp_fd: Option<&OwnedFd>,
    initial_caps: &[supervisor_linux::InitialCapability],
    mut trust_interceptor: Option<crate::trust_intercept::TrustInterceptor>,
    mut pty: Option<&mut crate::pty_proxy::PtyProxy>,
    killed_by_timeout: &mut bool,
    network_throttle: &mut supervisor_linux::NetworkDenialThrottle,
) -> Result<(
    WaitStatus,
    Vec<DenialRecord>,
    Vec<nono::diagnostic::IpcDenialRecord>,
)> {
    let sock_fd = sock.as_raw_fd();
    let notify_raw_fd = seccomp_fd.map(|fd| fd.as_raw_fd());
    let proxy_notify_raw_fd = proxy_seccomp_fd.map(|fd| fd.as_raw_fd());
    let mut rate_limiter = supervisor_linux::RateLimiter::new(10, 5);
    let mut denials = Vec::new();
    let mut ipc_denials = Vec::new();
    let mut seen_request_ids = HashSet::new();
    let mut sock_fd_active = true;
    let startup_deadline = startup_timeout.map(|cfg| (Instant::now() + cfg.timeout, cfg));

    // Every exit from this function must first drain the notifications still
    // queued on the proxy seccomp-notify fd, or the end-of-run network denial
    // records that feed the denial diagnostic footer and the audit/session
    // denial record are silently dropped (CR-03). Routing every early `return`
    // through one macro (and draining once more before the trailing blocking
    // wait, which is where both `break` paths land) makes that invariant
    // visible at each exit rather than relying on independent copies of the
    // drain call staying in sync — the CR-03 fix added the drain to one path
    // and three siblings kept returning undrained (WR-15).
    //
    // The drain runs BEFORE `$status` is evaluated. That ordering matters for
    // the two exits whose status expression is a blocking `wait_for_child`:
    // draining first responds to any notification the child is currently
    // parked on, so the subsequent wait cannot deadlock against a child
    // blocked in a seccomp notification that nobody is left to answer.
    macro_rules! drained_return {
        ($status:expr) => {{
            drain_pending_network_notifications(
                proxy_notify_raw_fd,
                config,
                &mut *network_throttle,
                &mut denials,
                &mut ipc_denials,
            );
            return Ok(($status, denials, ipc_denials));
        }};
    }

    // WR-15-SUPERVISOR-EXITS-START — DO NOT REMOVE.
    // The regression test `every_supervisor_loop_exit_drains_network_notifications`
    // (tests/resl_supervisor_drain.rs) scans from this sentinel to the matching
    // closing sentinel and rejects any bare `return Ok((` — every early exit
    // must go through `drained_return!`.
    loop {
        let mut pfds: Vec<libc::pollfd> = vec![libc::pollfd {
            fd: if sock_fd_active { sock_fd } else { -1 },
            events: libc::POLLIN,
            revents: 0,
        }];
        let notify_idx = notify_raw_fd.map(|nfd| {
            let idx = pfds.len();
            pfds.push(libc::pollfd {
                fd: nfd,
                events: libc::POLLIN,
                revents: 0,
            });
            idx
        });
        let proxy_notify_idx = proxy_notify_raw_fd.map(|pfd| {
            let idx = pfds.len();
            pfds.push(libc::pollfd {
                fd: pfd,
                events: libc::POLLIN,
                revents: 0,
            });
            idx
        });
        let pty_base_idx = pfds.len();
        let (pty_master, pty_client, pty_attach, pty_resize) =
            pty.as_ref().map_or((-1, -1, -1, -1), |p| p.poll_fds());
        pfds.push(libc::pollfd {
            fd: pty_master,
            events: libc::POLLIN,
            revents: 0,
        });
        pfds.push(libc::pollfd {
            fd: pty_client,
            events: libc::POLLIN,
            revents: 0,
        });
        pfds.push(libc::pollfd {
            fd: pty_attach,
            events: libc::POLLIN,
            revents: 0,
        });
        pfds.push(libc::pollfd {
            fd: pty_resize,
            events: libc::POLLIN,
            revents: 0,
        });

        let ret = unsafe { libc::poll(pfds.as_mut_ptr(), pfds.len() as libc::nfds_t, 200) };

        match ret.cmp(&0) {
            std::cmp::Ordering::Greater => {
                if sock_fd_active && pfds[0].revents & (libc::POLLHUP | libc::POLLERR) != 0 {
                    if notify_raw_fd.is_some() || proxy_notify_raw_fd.is_some() || pty.is_some() {
                        debug!("Supervisor socket closed, continuing for seccomp/proxy/PTY");
                        sock_fd_active = false;
                    } else {
                        debug!("Supervisor socket closed by child");
                        break;
                    }
                }
                if sock_fd_active && pfds[0].revents & libc::POLLIN != 0 {
                    match sock.recv_message() {
                        Ok(msg) => {
                            if let Err(e) = handle_supervisor_message(
                                sock,
                                msg,
                                child,
                                config,
                                &mut denials,
                                &mut seen_request_ids,
                                trust_interceptor.as_mut(),
                                pty.as_deref_mut(),
                            ) {
                                warn!("Error handling supervisor message: {}", e);
                            }
                        }
                        Err(e) => {
                            debug!("Error receiving supervisor message: {}", e);
                            if notify_raw_fd.is_none()
                                && proxy_notify_raw_fd.is_none()
                                && pty.is_none()
                            {
                                break;
                            }
                            sock_fd_active = false;
                        }
                    }
                }

                if let Some(notify_idx) = notify_idx {
                    if pfds[notify_idx].revents & libc::POLLIN != 0 {
                        if let Some(nfd) = notify_raw_fd {
                            if let Err(e) = supervisor_linux::handle_seccomp_notification(
                                nfd,
                                child,
                                config,
                                initial_caps,
                                supervisor_linux::SeccompNotificationState {
                                    rate_limiter: &mut rate_limiter,
                                    denials: &mut denials,
                                    trust_interceptor: trust_interceptor.as_mut(),
                                    pty: pty.as_deref_mut(),
                                },
                            ) {
                                debug!("Error handling seccomp notification: {}", e);
                            }
                        }
                    }
                }

                if let Some(proxy_notify_idx) = proxy_notify_idx {
                    if pfds[proxy_notify_idx].revents & libc::POLLIN != 0 {
                        if let Some(pfd) = proxy_notify_raw_fd {
                            if let Err(e) = supervisor_linux::handle_network_notification(
                                pfd,
                                config,
                                &mut *network_throttle,
                                &mut denials,
                                &mut ipc_denials,
                            ) {
                                debug!("Error handling proxy seccomp notification: {}", e);
                            }
                        }
                    }
                }

                if let Some(ref mut p) = pty {
                    if !handle_pty_poll_events(
                        p,
                        pfds[pty_base_idx].revents,
                        pfds[pty_base_idx + 1].revents,
                        pfds[pty_base_idx + 2].revents,
                        pfds[pty_base_idx + 3].revents,
                        "supervisor loop",
                    ) {
                        break;
                    }
                }
            }
            std::cmp::Ordering::Less => {
                let err = std::io::Error::last_os_error();
                if err.kind() != std::io::ErrorKind::Interrupted {
                    warn!("poll() error in supervisor loop: {}", err);
                    break;
                }
            }
            std::cmp::Ordering::Equal => {}
        }

        let pause_requested = drain_pause_pipe();
        if let Some(ref mut p) = pty {
            if pause_requested {
                p.sync_current_terminal_winsize();
            }
        }
        let in_band_detach_requested = pty.as_mut().is_some_and(|p| p.take_detach_request());
        handle_pty_detach_request(
            pty.as_deref_mut(),
            pause_requested,
            in_band_detach_requested,
        );
        handle_pty_suspension(pty.as_deref_mut(), child);

        // Drain reparented orphans; if the primary child was among them,
        // surface its status directly.
        //
        // `reap_reparented_orphans` calls `waitpid(-1, WNOHANG)`, which reaps
        // ANY terminated direct child — including the tracked primary. Because
        // it runs before the `waitpid(child, WNOHANG)` below, the primary's
        // exit is observed HERE on the normal exit path, not at the `Ok(status)`
        // arm further down. Returning without draining therefore dropped the
        // network seccomp-notify events still queued at child exit on every
        // Linux supervised run with an active `proxy_notify_raw_fd` — i.e. the
        // end-of-run network denial records that feed the denial diagnostic
        // footer and the audit/session denial record. Drain before returning,
        // exactly as the `Ok(status)` and `ECHILD` arms below already do.
        if let Some(status) = reap_reparented_orphans(child) {
            drained_return!(status);
        }

        match waitpid(child, Some(WaitPidFlag::WNOHANG)) {
            Ok(WaitStatus::StillAlive) => {
                if let Some((deadline, timeout_cfg)) = startup_deadline {
                    if Instant::now() >= deadline
                        && !pty.as_ref().is_some_and(|p| p.is_interactive())
                    {
                        notify_startup_termination_for_child(
                            timeout_cfg,
                            pty.as_ref().is_some_and(|p| p.has_visible_output()),
                            pty.as_deref_mut(),
                        );
                        *killed_by_timeout = true;
                        let _ = signal::kill(child, Signal::SIGKILL);
                        // nono just SIGKILLed the child *because it
                        // misbehaved* — this is precisely the run whose queued
                        // network denials are most worth recording, so this
                        // exit must drain like every other (WR-15).
                        drained_return!(wait_for_child(child)?);
                    }
                }
                continue;
            }
            Ok(WaitStatus::Stopped(_, sig)) => {
                debug!("Child stopped by signal {}, keeping supervisor alive", sig);
                continue;
            }
            Ok(WaitStatus::Continued(_)) => {
                debug!("Child continued, keeping supervisor alive");
                continue;
            }
            Ok(status) => drained_return!(status),
            Err(nix::errno::Errno::EINTR) => continue,
            Err(nix::errno::Errno::ECHILD) => {
                warn!("Child already reaped in supervisor loop");
                drained_return!(WaitStatus::Exited(child, 1));
            }
            Err(e) => {
                return Err(NonoError::SandboxInit(format!(
                    "waitpid() failed in supervisor loop: {}",
                    e
                )));
            }
        }
    }

    // Both `break` paths (PTY poll teardown and a non-EINTR `poll()` error)
    // land here. Drain before the blocking wait, not after: the child may be
    // parked on a network notification that nobody is left to answer, and its
    // queued denials would otherwise be discarded with the notify fd (WR-15).
    drain_pending_network_notifications(
        proxy_notify_raw_fd,
        config,
        &mut *network_throttle,
        &mut denials,
        &mut ipc_denials,
    );
    let status = wait_for_child(child)?;
    Ok((status, denials, ipc_denials))
    // WR-15-SUPERVISOR-EXITS-END — DO NOT REMOVE.
}

#[cfg(target_os = "linux")]
fn drain_pending_network_notifications(
    proxy_notify_raw_fd: Option<std::os::fd::RawFd>,
    config: &SupervisorConfig<'_>,
    network_throttle: &mut supervisor_linux::NetworkDenialThrottle,
    denials: &mut Vec<DenialRecord>,
    ipc_denials: &mut Vec<nono::diagnostic::IpcDenialRecord>,
) {
    let Some(fd) = proxy_notify_raw_fd else {
        return;
    };

    loop {
        let mut pfd = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        let ret = unsafe { libc::poll(&mut pfd, 1, 0) };
        if ret <= 0 || pfd.revents & libc::POLLIN == 0 {
            return;
        }
        if let Err(err) = supervisor_linux::handle_network_notification(
            fd,
            config,
            network_throttle,
            denials,
            ipc_denials,
        ) {
            debug!("Error draining pending proxy seccomp notification: {}", err);
            return;
        }
    }
}

/// Reads the request's path using the AIPC-01 shape (target = Some(FilePath{path}))
/// with fallback to the Phase 11 deprecated `path` field. Localizes the
/// deprecation surface to ONE place: once Phase 11 wire-shape is retired,
/// only this helper changes.
fn request_path(request: &nono::CapabilityRequest) -> &std::path::Path {
    use nono::supervisor::HandleTarget;
    match &request.target {
        Some(HandleTarget::FilePath { path }) => path.as_path(),
        _ => {
            #[allow(deprecated)]
            {
                &request.path
            }
        }
    }
}

/// Terminal-relay control used around an interactive approval prompt.
trait PromptRelay {
    /// Release the terminal for a prompt; true when it was paused.
    fn pause_for_prompt(&mut self) -> bool;
    /// Re-enter relay mode after the prompt.
    fn resume_after_prompt(&mut self) -> bool;
}

impl PromptRelay for crate::pty_proxy::PtyProxy {
    fn pause_for_prompt(&mut self) -> bool {
        self.pause_terminal_for_prompt()
    }
    fn resume_after_prompt(&mut self) -> bool {
        self.resume_terminal_after_prompt()
    }
}

fn request_approval_via_relay<R: PromptRelay>(
    backend: &dyn ApprovalBackend,
    request: &nono::CapabilityRequest,
    relay: Option<&mut R>,
) -> Result<ApprovalDecision> {
    // D-02: when there is no relay (or it cannot be paused) the request still
    // goes to the backend, whose own guarded prompt denies if it cannot arm.
    let mut relay = relay;
    if let Some(r) = relay.as_deref_mut() {
        let _ = r.pause_for_prompt();
    }
    let result = backend.request_capability(request);
    // Resume on every exit path, including a backend error.
    if let Some(r) = relay {
        let _ = r.resume_after_prompt();
    }
    result
}

/// Ask the approval backend with the PTY relay paused around the prompt.
///
/// The single place a Unix capability approval is requested: child output is
/// drained and the terminal released before the prompt, and the relay is
/// resumed afterwards whatever the backend returns.
pub(crate) fn request_approval_with_relay_paused(
    backend: &dyn ApprovalBackend,
    request: &nono::CapabilityRequest,
    pty: Option<&mut crate::pty_proxy::PtyProxy>,
) -> Result<ApprovalDecision> {
    request_approval_via_relay(backend, request, pty)
}

/// Handle a single supervisor IPC message.
///
/// Flow:
/// 1. Check protected nono state roots - those paths are rejected immediately
/// 2. Delegate to `ApprovalBackend` for the decision
/// 3. If granted, open the path and send the fd via `SCM_RIGHTS`
/// 4. Send the decision response
/// 5. Record denials for diagnostic footer
#[allow(clippy::too_many_arguments)]
fn handle_supervisor_message(
    sock: &mut SupervisorSocket,
    msg: SupervisorMessage,
    child: Pid,
    config: &SupervisorConfig<'_>,
    denials: &mut Vec<DenialRecord>,
    seen_request_ids: &mut HashSet<String>,
    mut trust_interceptor: Option<&mut crate::trust_intercept::TrustInterceptor>,
    mut pty: Option<&mut crate::pty_proxy::PtyProxy>,
) -> Result<()> {
    match msg {
        SupervisorMessage::Request(request) => {
            // Replay detection and bounded request-id cache (shared with Windows).
            let replay_denial_reason =
                crate::request_ids::check_and_record(seen_request_ids, &request.request_id).err();

            if let Some(reason) = replay_denial_reason {
                record_denial(
                    denials,
                    DenialRecord {
                        path: request_path(&request).to_path_buf(),
                        access: request.access,
                        reason: DenialReason::PolicyBlocked,
                    },
                );
                let response = SupervisorResponse::Decision {
                    request_id: request.request_id,
                    decision: ApprovalDecision::Denied {
                        reason: reason.to_string(),
                    },
                };
                return sock.send_response(&response);
            }
            // Digest from trust verification, used for TOCTOU re-check at open time.
            // Set by the trust interceptor branch when an instruction file is verified.
            let mut verified_digest: Option<String> = None;

            let decision = if let Some(protected_root) =
                crate::protected_paths::overlapping_protected_root(
                    request_path(&request),
                    false,
                    config.protected_roots,
                ) {
                debug!(
                    "Supervisor: path {} blocked by protected root {}",
                    request_path(&request).display(),
                    protected_root.display()
                );
                record_denial(
                    denials,
                    DenialRecord {
                        path: request_path(&request).to_path_buf(),
                        access: request.access,
                        reason: DenialReason::PolicyBlocked,
                    },
                );
                ApprovalDecision::Denied {
                    reason: format!(
                        "Path overlaps protected nono state root '{}': {}",
                        protected_root.display(),
                        request_path(&request).display()
                    ),
                }
            } else if let Some(trust_result) = trust_interceptor
                .as_mut()
                .and_then(|ti| ti.check_path(request_path(&request)))
            {
                // 2. Trust verification for instruction files
                match trust_result {
                    Ok(verified) => {
                        debug!(
                            "Supervisor: instruction file {} verified (publisher: {})",
                            request_path(&request).display(),
                            verified.publisher,
                        );
                        // Stash the verified digest for TOCTOU re-check at open time
                        verified_digest = Some(verified.digest);
                        // Instruction file verified — proceed to approval backend
                        match request_approval_with_relay_paused(
                            config.approval_backend,
                            &request,
                            pty.as_deref_mut(),
                        ) {
                            Ok(d) => {
                                if d.is_denied() {
                                    record_denial(
                                        denials,
                                        DenialRecord {
                                            path: request_path(&request).to_path_buf(),
                                            access: request.access,
                                            reason: DenialReason::UserDenied,
                                        },
                                    );
                                }
                                d
                            }
                            Err(e) => {
                                warn!("Approval backend error: {}", e);
                                record_denial(
                                    denials,
                                    DenialRecord {
                                        path: request_path(&request).to_path_buf(),
                                        access: request.access,
                                        reason: DenialReason::BackendError,
                                    },
                                );
                                ApprovalDecision::Denied {
                                    reason: format!("Approval backend error: {e}"),
                                }
                            }
                        }
                    }
                    Err(reason) => {
                        // Instruction file failed trust verification — auto-deny
                        debug!(
                            "Supervisor: instruction file {} failed trust verification: {}",
                            request_path(&request).display(),
                            reason
                        );
                        record_denial(
                            denials,
                            DenialRecord {
                                path: request_path(&request).to_path_buf(),
                                access: request.access,
                                reason: DenialReason::PolicyBlocked,
                            },
                        );
                        ApprovalDecision::Denied {
                            reason: format!("Instruction file failed trust verification: {reason}"),
                        }
                    }
                }
            } else {
                // 3. Delegate to approval backend (non-instruction files)
                match request_approval_with_relay_paused(config.approval_backend, &request, pty) {
                    Ok(d) => {
                        if d.is_denied() {
                            record_denial(
                                denials,
                                DenialRecord {
                                    path: request_path(&request).to_path_buf(),
                                    access: request.access,
                                    reason: DenialReason::UserDenied,
                                },
                            );
                        }
                        d
                    }
                    Err(e) => {
                        warn!("Approval backend error: {}", e);
                        record_denial(
                            denials,
                            DenialRecord {
                                path: request_path(&request).to_path_buf(),
                                access: request.access,
                                reason: DenialReason::BackendError,
                            },
                        );
                        ApprovalDecision::Denied {
                            reason: format!("Approval backend error: {e}"),
                        }
                    }
                }
            };

            // 3. If approved, open the path and send fd before the response
            if decision.is_approved() {
                match open_path_for_access(
                    request_path(&request),
                    &request.access,
                    config.protected_roots,
                    verified_digest.as_deref(),
                    Some(ProcfsAccessContext::new(child.as_raw() as u32, None)),
                ) {
                    Ok(file) => {
                        if let Err(e) = sock.send_fd(file.as_raw_fd()) {
                            warn!("Failed to send fd: {}", e);
                            let response = SupervisorResponse::Decision {
                                request_id: request.request_id,
                                decision: ApprovalDecision::Denied {
                                    reason: format!("Failed to send file descriptor: {e}"),
                                },
                            };
                            return sock.send_response(&response);
                        }
                    }
                    Err(e) => {
                        warn!("Failed to open path: {}", e);
                        let response = SupervisorResponse::Decision {
                            request_id: request.request_id,
                            decision: ApprovalDecision::Denied {
                                reason: format!("Supervisor failed to open path: {e}"),
                            },
                        };
                        return sock.send_response(&response);
                    }
                }
            }

            // 4. Send decision response.
            //
            // Phase 45 Plan 45-02: the grant payload is now inlined into the
            // ApprovalDecision::Approved variant. For the Unix path the fd is
            // transferred out-of-band via SCM_RIGHTS (above); the inlined
            // ResourceGrant carries the transfer-kind metadata so the child SDK
            // can reconstruct the correct ResourceGrant shape. If the backend
            // returned Approved (any grant kind), we explicitly set the outgoing
            // decision to Approved(sideband_file_descriptor) because the actual
            // transfer mechanism on Unix is always SCM_RIGHTS.
            let decision = if decision.is_approved() {
                ApprovalDecision::Approved(nono::ResourceGrant::sideband_file_descriptor(
                    request.access,
                ))
            } else {
                decision
            };
            let response = SupervisorResponse::Decision {
                request_id: request.request_id,
                decision,
            };
            sock.send_response(&response)?;
        }
        SupervisorMessage::OpenUrl(url_request) => {
            let request_id = url_request.request_id.clone();

            match validate_and_open_url(&url_request.url, config) {
                Ok(()) => {
                    info!("Supervisor: opened URL {} for child", url_request.url);
                    let response = SupervisorResponse::UrlOpened {
                        request_id,
                        success: true,
                        error: None,
                    };
                    sock.send_response(&response)?;
                }
                Err(reason) => {
                    warn!(
                        "Supervisor: URL open denied for {}: {}",
                        url_request.url, reason
                    );
                    let response = SupervisorResponse::UrlOpened {
                        request_id,
                        success: false,
                        error: Some(reason),
                    };
                    sock.send_response(&response)?;
                }
            }
        }
        SupervisorMessage::Terminate { .. } | SupervisorMessage::Detach { .. } => {
            warn!(
                "Supervisor: received Windows-only supervisor message on non-Windows platform; ignoring"
            );
        }
    }

    Ok(())
}

/// Maximum URL length to prevent abuse via oversized URLs.
const MAX_URL_LENGTH: usize = 8192;

/// Validate a URL against the profile's allowed origins, then open it in the user's browser.
///
/// The supervisor (unsandboxed parent) performs this operation so the browser
/// launches outside the sandbox with full access to its own config files.
fn validate_and_open_url(
    url: &str,
    config: &SupervisorConfig<'_>,
) -> std::result::Result<(), String> {
    validate_url(url, config)?;
    open_url_in_browser(url)
}

/// Validate a URL against the profile's allowed origins and scheme rules.
///
/// Returns `Ok(())` if the URL passes all checks. Does not open the browser.
fn validate_url(url: &str, config: &SupervisorConfig<'_>) -> std::result::Result<(), String> {
    // Length check
    if url.len() > MAX_URL_LENGTH {
        return Err(format!(
            "URL exceeds maximum length ({} > {})",
            url.len(),
            MAX_URL_LENGTH
        ));
    }

    // Parse URL to extract origin
    let parsed = url::Url::parse(url).map_err(|e| format!("Invalid URL: {e}"))?;

    let scheme = parsed.scheme();
    let host = parsed.host_str().unwrap_or("");

    // Check localhost first
    let is_localhost = host == "localhost" || host == "127.0.0.1" || host == "::1";
    if is_localhost {
        if scheme != "http" && scheme != "https" {
            return Err(format!(
                "Localhost URL must use http or https scheme, got: {scheme}"
            ));
        }
        if !config.open_url_allow_localhost {
            return Err("Localhost URLs are not allowed by this profile".to_string());
        }
    } else {
        // Non-localhost: must be https
        if scheme != "https" {
            return Err(format!(
                "Only https:// URLs are allowed (got {scheme}://). \
                 file://, javascript:, data:, and other schemes are blocked."
            ));
        }

        // Check against allowed origins
        let url_origin = parsed.origin().unicode_serialization();
        let origin_allowed = config.open_url_origins.contains(&url_origin);

        if !origin_allowed {
            return Err(format!(
                "Origin {url_origin} is not in the profile's open_urls.allow_origins list"
            ));
        }
    }

    Ok(())
}

/// Open a URL in the user's default browser.
///
/// Uses `open` on macOS and `xdg-open` on Linux. Runs in the unsandboxed
/// parent process so the browser has full system access.
fn open_url_in_browser(url: &str) -> std::result::Result<(), String> {
    #[cfg(target_os = "macos")]
    let result = std::process::Command::new("open")
        .arg(url)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();

    #[cfg(target_os = "linux")]
    let result = std::process::Command::new("xdg-open")
        .arg(url)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();

    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let result: std::result::Result<std::process::ExitStatus, std::io::Error> =
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "URL opening not supported on this platform",
        ));

    match result {
        Ok(status) if status.success() => Ok(()),
        Ok(status) => Err(format!("Browser opener exited with status: {status}")),
        Err(e) => Err(format!("Failed to launch browser: {e}")),
    }
}

/// Acquire a copy of file descriptor `child_fd` from process `child` using
/// `pidfd_open` + `pidfd_getfd` (Linux 5.6+).
///
/// Used to receive the proxy seccomp notify fd: the child writes the fd
/// number via `write()` (not `SCM_RIGHTS`, which would be intercepted by the
/// AF_UNIX BPF filter), and the parent calls this to pull the fd across the
/// process boundary without any filter involvement.
#[cfg(target_os = "linux")]
fn acquire_fd_from_child(
    child: nix::unistd::Pid,
    child_fd: std::os::unix::io::RawFd,
) -> Result<std::os::fd::OwnedFd> {
    use std::os::fd::FromRawFd as _;
    let pidfd_raw =
        unsafe { libc::syscall(libc::SYS_pidfd_open, child.as_raw() as libc::pid_t, 0_u32) };
    if pidfd_raw < 0 {
        return Err(NonoError::SandboxInit(format!(
            "pidfd_open failed for child {}: {}",
            child.as_raw(),
            std::io::Error::last_os_error()
        )));
    }
    // SAFETY: pidfd_open returned a fresh owned fd.
    let pidfd = unsafe { std::os::fd::OwnedFd::from_raw_fd(pidfd_raw as i32) };
    let new_fd_raw =
        unsafe { libc::syscall(libc::SYS_pidfd_getfd, pidfd.as_raw_fd(), child_fd, 0_u32) };
    if new_fd_raw < 0 {
        return Err(NonoError::SandboxInit(format!(
            "pidfd_getfd failed for child fd {}: {}",
            child_fd,
            std::io::Error::last_os_error()
        )));
    }
    // SAFETY: pidfd_getfd returned a fresh owned fd duplicated from the child.
    Ok(unsafe { std::os::fd::OwnedFd::from_raw_fd(new_fd_raw as i32) })
}

/// Clear `FD_CLOEXEC` on a file descriptor so it survives `execve()`.
fn clear_close_on_exec(fd: i32) -> Result<()> {
    // SAFETY: `fcntl` is called with a valid fd owned by this process.
    // `fcntl` itself is async-signal-safe (POSIX).
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
    if flags < 0 {
        return Err(NonoError::Io(std::io::Error::last_os_error()));
    }

    let new_flags = flags & !libc::FD_CLOEXEC;
    if new_flags != flags {
        // SAFETY: `fcntl` is called with a valid fd and descriptor flags.
        let rc = unsafe { libc::fcntl(fd, libc::F_SETFD, new_flags) };
        if rc < 0 {
            return Err(NonoError::Io(std::io::Error::last_os_error()));
        }
    }

    Ok(())
}

pub(super) fn record_denial(denials: &mut Vec<DenialRecord>, record: DenialRecord) {
    if denials.len() < MAX_DENIAL_RECORDS {
        denials.push(record);
    }
}

/// Create a temporary directory containing an `open` shim script on macOS.
///
/// The shim intercepts calls to `open` (which the Node.js `open` package
/// uses on macOS) and routes URL arguments through `nono open-url-helper`.
/// Non-URL arguments are passed through to `/usr/bin/open` so that
/// non-browser `open` invocations (e.g. opening files) still work.
///
/// Returns the path to the shim directory, or `None` on failure.
#[cfg(any(target_os = "linux", target_os = "macos"))]
struct BrowserShim {
    #[cfg_attr(target_os = "linux", allow(dead_code))]
    dir: tempfile::TempDir,
    launcher: std::path::PathBuf,
}

#[cfg(target_os = "linux")]
fn create_linux_browser_shim(
    nono_exe: &std::path::Path,
    supervisor_fd: i32,
) -> Option<BrowserShim> {
    use std::os::unix::fs::PermissionsExt;

    let shim_dir = tempfile::Builder::new()
        .prefix("nono-browser-")
        .tempdir()
        .ok()?;
    let shim_dir_path = shim_dir.path();

    let helper_path = shim_dir_path.join("nono-open-url-helper");
    if std::fs::copy(nono_exe, &helper_path).is_err() {
        return None;
    }
    if std::fs::set_permissions(&helper_path, std::fs::Permissions::from_mode(0o755)).is_err() {
        return None;
    }

    let launcher_path = shim_dir_path.join("nono-browser");
    let quoted_helper = shell_quote(&helper_path.display().to_string());
    let script = format!(
        r#"#!/bin/sh
NONO_SUPERVISOR_FD={supervisor_fd} exec {quoted_helper} open-url-helper "$@"
"#
    );

    if std::fs::write(&launcher_path, script).is_err() {
        return None;
    }
    if std::fs::set_permissions(&launcher_path, std::fs::Permissions::from_mode(0o755)).is_err() {
        return None;
    }

    Some(BrowserShim {
        dir: shim_dir,
        launcher: launcher_path,
    })
}

#[cfg(target_os = "macos")]
fn create_open_shim(nono_exe: &std::path::Path, supervisor_fd: i32) -> Option<BrowserShim> {
    use std::os::unix::fs::PermissionsExt;

    let shim_dir = tempfile::Builder::new()
        .prefix("nono-shim-")
        .tempdir()
        .ok()?;
    let shim_dir_path = shim_dir.path();

    // Keep the helper inside the shim directory so it is always readable and
    // executable under the sandbox's temp-dir allowlist, regardless of where
    // the original `nono` binary was launched from.
    let helper_path = shim_dir_path.join("nono-open-url-helper");
    if std::fs::copy(nono_exe, &helper_path).is_err() {
        return None;
    }
    if std::fs::set_permissions(&helper_path, std::fs::Permissions::from_mode(0o755)).is_err() {
        return None;
    }

    let shim_path = shim_dir_path.join("open");
    let quoted_helper = shell_quote(&helper_path.display().to_string());

    // The shim script scans all arguments for the first URL-like value. If one
    // is present, delegate to nono open-url-helper. Otherwise fall through to
    // /usr/bin/open for non-URL uses (opening files, apps, etc.).
    let script = format!(
        r#"#!/bin/sh
# nono URL open shim — intercepts `open` calls for browser URL delegation
url_arg=""
for arg in "$@"; do
    case "$arg" in
        http://*|https://*)
            url_arg="$arg"
            break
            ;;
    esac
done

if [ -n "$url_arg" ]; then
    NONO_SUPERVISOR_FD={supervisor_fd} exec {quoted_helper} open-url-helper "$url_arg"
else
    exec /usr/bin/open "$@"
fi
"#
    );

    if std::fs::write(&shim_path, script).is_err() {
        return None;
    }
    if std::fs::set_permissions(&shim_path, std::fs::Permissions::from_mode(0o755)).is_err() {
        return None;
    }

    Some(BrowserShim {
        dir: shim_dir,
        launcher: shim_path,
    })
}

/// Shell-quote a string for safe embedding in `sh -c` commands.
/// If the string contains no special characters, returns it unchanged.
/// Otherwise wraps it in single quotes, escaping embedded single quotes.
fn shell_quote(s: &str) -> String {
    // If the string is safe as-is, skip quoting
    if !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"/-_.".contains(&b))
    {
        return s.to_string();
    }
    // Single-quote the string, replacing ' with '\'' (end quote, escaped quote, start quote)
    let mut quoted = String::with_capacity(s.len() + 2);
    quoted.push('\'');
    for ch in s.chars() {
        if ch == '\'' {
            quoted.push_str("'\\''");
        } else {
            quoted.push(ch);
        }
    }
    quoted.push('\'');
    quoted
}

/// Generate a unique request ID from timestamp + monotonic counter.
#[cfg(target_os = "linux")]
fn unique_request_id() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0) as u64;
    let seq = COUNTER.fetch_add(1, Ordering::Relaxed);

    // Combine timestamp with monotonic counter for uniqueness
    format!("{:x}-{:x}", nanos, seq)
}

/// Resolve `/proc/self` and `/proc/thread-self` against the sandboxed child.
///
/// Without this rewrite, canonicalizing `/proc/self/...` in the supervisor would
/// resolve to the supervisor's procfs view instead of the child's.
fn resolve_procfs_path_for_child(
    path: &Path,
    procfs_context: Option<ProcfsAccessContext>,
) -> Result<PathBuf> {
    let Some(procfs_context) = procfs_context else {
        return Ok(path.to_path_buf());
    };

    let mut components = path.components();
    if components.next() != Some(Component::RootDir)
        || components.next() != Some(Component::Normal(OsStr::new("proc")))
    {
        return Ok(path.to_path_buf());
    }

    let Some(proc_component) = components.next() else {
        return Ok(path.to_path_buf());
    };

    let mut rewritten = PathBuf::from("/proc");
    match proc_component {
        Component::Normal(part) if part == OsStr::new("self") => {
            rewritten.push(procfs_context.process_pid.to_string());
        }
        Component::Normal(part) if part == OsStr::new("thread-self") => {
            let thread_pid = procfs_context.thread_pid.ok_or_else(|| {
                NonoError::SandboxInit(
                    "Cannot resolve /proc/thread-self without a requesting thread ID".to_string(),
                )
            })?;
            rewritten.push(procfs_context.process_pid.to_string());
            rewritten.push("task");
            rewritten.push(thread_pid.to_string());
        }
        _ => return Ok(path.to_path_buf()),
    }

    for component in components {
        match component {
            Component::Normal(part) => rewritten.push(part),
            Component::CurDir => rewritten.push("."),
            Component::ParentDir => rewritten.push(".."),
            Component::RootDir | Component::Prefix(_) => {}
        }
    }

    Ok(rewritten)
}

/// Enforce the supervisor's procfs deny rules before canonicalization.
///
/// This must run on the resolved procfs path before `canonicalize()`, because
/// procfs links such as `/proc/<pid>/fd/<n>` and `/proc/<pid>/cwd` would
/// otherwise erase their `/proc` provenance during resolution.
fn validate_procfs_access(
    resolved_path: &Path,
    procfs_context: Option<ProcfsAccessContext>,
) -> std::result::Result<(), OpenPathError> {
    const SELF_BLOCKED_PROC_NAMES: &[&str] =
        &["fd", "ns", "pagemap", "exe", "cwd", "root", "mountinfo"];

    let Some(suffix) = resolved_path
        .to_str()
        .and_then(|s| s.strip_prefix("/proc/"))
    else {
        return Ok(());
    };

    let allowed_pid = procfs_context.map(|ctx| ctx.process_pid.to_string());
    let components: Vec<&str> = suffix.split('/').collect();

    if components.is_empty() || !components[0].chars().all(|c| c.is_ascii_digit()) {
        return Ok(());
    }

    let (pid_component, sensitive_component) = if components.len() >= 4
        && components[1] == "task"
        && components[2].chars().all(|c| c.is_ascii_digit())
    {
        (components[0], components.get(3).copied())
    } else {
        (components[0], components.get(1).copied())
    };

    if allowed_pid.as_deref() != Some(pid_component) {
        return Err(OpenPathError::policy_blocked(format!(
            "Access to {} is blocked by policy",
            resolved_path.display(),
        )));
    }

    if let Some(component) = sensitive_component {
        if SELF_BLOCKED_PROC_NAMES.contains(&component) {
            return Err(OpenPathError::policy_blocked(format!(
                "Access to {} is blocked by policy",
                resolved_path.display(),
            )));
        }
    }

    Ok(())
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
#[derive(Debug)]
struct OpenPathError {
    errno: i32,
    message: String,
    policy_blocked: bool,
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
impl OpenPathError {
    fn policy_blocked(message: String) -> Self {
        Self {
            errno: libc::EPERM,
            message,
            policy_blocked: true,
        }
    }

    fn io(message: String, source: &std::io::Error) -> Self {
        Self {
            errno: source.raw_os_error().unwrap_or(libc::EIO),
            message,
            policy_blocked: false,
        }
    }

    fn internal(message: String) -> Self {
        Self {
            errno: libc::EIO,
            message,
            policy_blocked: false,
        }
    }

    fn errno(&self) -> i32 {
        self.errno
    }

    fn is_policy_blocked(&self) -> bool {
        self.policy_blocked
    }
}

impl std::fmt::Display for OpenPathError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for OpenPathError {}

/// Open a filesystem path with the requested access mode.
///
/// Used by the supervisor to open files on behalf of the sandboxed child
/// before passing the fd via `SCM_RIGHTS` or seccomp fd injection.
///
/// # Security
///
/// This function canonicalizes the path and re-checks it against protected
/// nono state roots AFTER resolution. This prevents symlink-based bypasses
/// where a child creates `/tmp/innocent -> ~/.nono` and requests access to the
/// innocuous alias.
///
/// File creation is intentionally disabled (`create(false)`) -- the
/// supervisor only grants access to existing files. File creation should
/// go through the initial capability set, not capability expansion.
fn open_path_for_access(
    path: &Path,
    access: &nono::AccessMode,
    protected_roots: &[PathBuf],
    trust_digest: Option<&str>,
    procfs_context: Option<ProcfsAccessContext>,
) -> std::result::Result<std::fs::File, OpenPathError> {
    let resolved_path = resolve_procfs_path_for_child(path, procfs_context)
        .map_err(|e| OpenPathError::internal(e.to_string()))?;

    validate_procfs_access(&resolved_path, procfs_context)?;

    // Canonicalize to resolve symlinks before opening. This ensures
    // we check and open the real target, not a symlink alias.
    let canonical = std::fs::canonicalize(&resolved_path).map_err(|e| {
        OpenPathError::io(
            format!(
                "Failed to canonicalize {} for access: {}",
                path.display(),
                e
            ),
            &e,
        )
    })?;

    if let Some(protected_root) =
        crate::protected_paths::overlapping_protected_root(&canonical, false, protected_roots)
    {
        return Err(OpenPathError::policy_blocked(format!(
            "Path {} resolves to {} which overlaps protected nono state root '{}'",
            path.display(),
            canonical.display(),
            protected_root.display(),
        )));
    }

    let file = open_canonical_path_no_symlinks(&canonical, access).map_err(|e| {
        OpenPathError::io(
            format!(
                "Failed to open {} for {:?} access: {}",
                canonical.display(),
                access,
                e
            ),
            &e,
        )
    })?;

    // TOCTOU re-verification: if this file was trust-verified, re-compute the
    // digest from the opened fd and compare against the verification-time digest.
    // This closes the window between check_path() (which reads the file by path)
    // and open (which opens a potentially different file if an attacker performed
    // an atomic rename between the two operations).
    if let Some(expected_digest) = trust_digest {
        use sha2::Digest as _;
        use std::io::{Read, Seek};
        let mut hasher = sha2::Sha256::new();
        let mut buf = [0u8; 8192];
        loop {
            let n = (&file).read(&mut buf).map_err(|e| {
                OpenPathError::io(
                    format!(
                        "Failed to read {} for digest re-check: {}",
                        canonical.display(),
                        e,
                    ),
                    &e,
                )
            })?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
        }
        let hash = hasher.finalize();
        let actual_digest: String = hash
            .iter()
            .flat_map(|b| {
                [
                    char::from_digit((u32::from(*b) >> 4) & 0xF, 16).unwrap_or('0'),
                    char::from_digit(u32::from(*b) & 0xF, 16).unwrap_or('0'),
                ]
            })
            .collect();
        if actual_digest != expected_digest {
            return Err(OpenPathError::policy_blocked(format!(
                "Instruction file {} was modified between trust verification and open \
                 (expected digest {}, got {}). Possible TOCTOU attack.",
                path.display(),
                expected_digest,
                actual_digest,
            )));
        }
        // Seek back to start so the child reads from the beginning
        (&file).seek(std::io::SeekFrom::Start(0)).map_err(|e| {
            OpenPathError::io(
                format!(
                    "Failed to seek {} after digest re-check: {}",
                    canonical.display(),
                    e,
                ),
                &e,
            )
        })?;
    }

    Ok(file)
}

/// Open a canonical absolute path by traversing path components using `openat`.
///
/// Every component is opened with `O_NOFOLLOW` to prevent symlink substitution
/// between canonicalization and open time (TOCTOU).
fn open_canonical_path_no_symlinks(
    canonical: &std::path::Path,
    access: &nono::AccessMode,
) -> std::io::Result<std::fs::File> {
    use std::os::unix::ffi::OsStrExt;

    if !canonical.is_absolute() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "canonical path must be absolute",
        ));
    }

    let components: Vec<_> = canonical
        .components()
        .filter_map(|c| match c {
            std::path::Component::Normal(part) => Some(part),
            _ => None,
        })
        .collect();

    if components.is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "cannot open root path",
        ));
    }

    // Start resolution from the real root directory.
    let root = CString::new("/")
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "invalid path"))?;
    let root_fd = unsafe {
        libc::open(
            root.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC,
        )
    };
    if root_fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    let mut dir_fd = unsafe { OwnedFd::from_raw_fd(root_fd) };

    for part in &components[..components.len() - 1] {
        let c_part = CString::new(part.as_bytes())
            .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "invalid path"))?;
        let next_fd = unsafe {
            libc::openat(
                dir_fd.as_raw_fd(),
                c_part.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        };
        if next_fd < 0 {
            return Err(std::io::Error::last_os_error());
        }
        dir_fd = unsafe { OwnedFd::from_raw_fd(next_fd) };
    }

    let flags = match access {
        nono::AccessMode::Read => libc::O_RDONLY,
        nono::AccessMode::Write => libc::O_WRONLY,
        nono::AccessMode::ReadWrite => libc::O_RDWR,
    } | libc::O_NOFOLLOW
        | libc::O_CLOEXEC;

    let leaf = CString::new(components[components.len() - 1].as_bytes())
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "invalid path"))?;
    let file_fd = unsafe { libc::openat(dir_fd.as_raw_fd(), leaf.as_ptr(), flags) };
    if file_fd < 0 {
        return Err(std::io::Error::last_os_error());
    }

    let file_fd = unsafe { OwnedFd::from_raw_fd(file_fd) };
    Ok(std::fs::File::from(file_fd))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct FakeRelay {
        events: std::sync::Arc<std::sync::Mutex<Vec<&'static str>>>,
    }
    impl PromptRelay for FakeRelay {
        fn pause_for_prompt(&mut self) -> bool {
            self.events.lock().expect("lock").push("pause");
            true
        }
        fn resume_after_prompt(&mut self) -> bool {
            self.events.lock().expect("lock").push("resume");
            true
        }
    }

    struct RecordingBackend {
        events: std::sync::Arc<std::sync::Mutex<Vec<&'static str>>>,
        fail: bool,
    }
    impl ApprovalBackend for RecordingBackend {
        fn request_capability(
            &self,
            _req: &nono::supervisor::CapabilityRequest,
        ) -> nono::Result<ApprovalDecision> {
            self.events.lock().expect("lock").push("backend");
            if self.fail {
                Err(nono::NonoError::SandboxInit("boom".to_string()))
            } else {
                Ok(ApprovalDecision::Denied {
                    reason: "test".to_string(),
                })
            }
        }
        fn backend_name(&self) -> &str {
            "recording-test"
        }
    }

    fn test_capability_request() -> nono::CapabilityRequest {
        #[allow(deprecated)]
        nono::CapabilityRequest {
            request_id: "relay-test".to_string(),
            path: PathBuf::from("/tmp/x"),
            access: nono::AccessMode::Read,
            reason: None,
            child_pid: 1,
            session_id: "s".to_string(),
            session_token: String::new(),
            kind: nono::supervisor::types::HandleKind::File,
            target: None,
            access_mask: 0,
        }
    }

    #[test]
    fn approval_pauses_relay() {
        for fail in [false, true] {
            let mut relay = FakeRelay::default();
            let backend = RecordingBackend {
                events: std::sync::Arc::clone(&relay.events),
                fail,
            };
            let result =
                request_approval_via_relay(&backend, &test_capability_request(), Some(&mut relay));
            assert_eq!(result.is_err(), fail);
            let events = relay.events.lock().expect("lock").clone();
            assert_eq!(events, vec!["pause", "backend", "resume"], "fail={fail}");
        }
    }

    #[test]
    fn approval_without_relay_still_asks_backend() {
        let events = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let backend = RecordingBackend {
            events: std::sync::Arc::clone(&events),
            fail: false,
        };
        let result =
            request_approval_via_relay::<FakeRelay>(&backend, &test_capability_request(), None);
        assert!(result.is_ok());
        assert_eq!(*events.lock().expect("lock"), vec!["backend"]);
    }

    #[test]
    fn approvals_route_through_relay_wrapper() {
        let sources = [
            ("exec_strategy.rs", include_str!("exec_strategy.rs")),
            (
                "supervisor_linux.rs",
                include_str!("exec_strategy/supervisor_linux.rs"),
            ),
        ];
        let needle = concat!(".request_", "capability(");
        let mut total = 0;
        for (name, src) in sources {
            let end = src.find("\nmod tests {").unwrap_or(src.len());
            total += src[..end].matches(needle).count();
            if name == "supervisor_linux.rs" {
                assert_eq!(
                    src[..end].matches(needle).count(),
                    0,
                    "direct approval in {name}"
                );
            }
        }
        // Exactly one direct call: inside request_approval_via_relay.
        assert_eq!(total, 1, "approvals must route through the relay wrapper");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn unique_request_id_unique_under_concurrency() {
        use std::collections::HashSet;
        const THREADS: usize = 8;
        const CALLS: usize = 1000;
        let handles: Vec<_> = (0..THREADS)
            .map(|_| {
                std::thread::spawn(|| (0..CALLS).map(|_| unique_request_id()).collect::<Vec<_>>())
            })
            .collect();
        let mut all = HashSet::new();
        for h in handles {
            for id in h.join().expect("thread") {
                assert!(all.insert(id), "duplicate request id");
            }
        }
        assert_eq!(all.len(), THREADS * CALLS);
    }
    use nix::sys::termios::{
        ControlFlags, InputFlags, LocalFlags, OutputFlags, SpecialCharacterIndices,
    };

    fn env_strings(env_c: &[CString]) -> Vec<String> {
        env_c
            .iter()
            .map(|c| c.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn max_crypto_threads_raised_to_12() {
        assert_eq!(MAX_CRYPTO_THREADS, 12);
    }

    #[test]
    fn push_set_vars_appends_new_keys() {
        let mut env_c = vec![CString::new("HOME=/home/x").expect("cstring")];
        let set_vars = vec![("RUST_LOG".to_string(), "debug".to_string())];
        push_set_vars(&mut env_c, &set_vars, &[]);
        assert_eq!(env_strings(&env_c), vec!["HOME=/home/x", "RUST_LOG=debug"]);
    }

    #[test]
    fn push_set_vars_overrides_inherited_host_var_without_duplicating() {
        // An inherited host var with the same key must be replaced, not duplicated.
        let mut env_c = vec![
            CString::new("PRE=1").expect("cstring"),
            CString::new("RUST_LOG=info").expect("cstring"),
            CString::new("POST=2").expect("cstring"),
        ];
        let set_vars = vec![("RUST_LOG".to_string(), "debug".to_string())];
        push_set_vars(&mut env_c, &set_vars, &[]);
        // Exactly one RUST_LOG entry, carrying the set_vars value.
        let entries = env_strings(&env_c);
        assert_eq!(
            entries
                .iter()
                .filter(|e| e.starts_with("RUST_LOG="))
                .count(),
            1
        );
        assert!(entries.contains(&"RUST_LOG=debug".to_string()));
        assert!(entries.contains(&"PRE=1".to_string()));
        assert!(entries.contains(&"POST=2".to_string()));
    }

    #[test]
    fn push_set_vars_skips_keys_overridden_by_env_vars() {
        // A key also set via env_vars (credentials) is skipped entirely, so
        // env_vars wins and there is no duplicate. The inherited host entry is
        // left for env_vars (appended later) to override.
        let mut env_c = vec![CString::new("TOKEN=host").expect("cstring")];
        let set_vars = vec![("TOKEN".to_string(), "from_set_vars".to_string())];
        let env_vars = vec![("TOKEN", "from_credentials")];
        push_set_vars(&mut env_c, &set_vars, &env_vars);
        // set_vars did not push its value...
        let entries = env_strings(&env_c);
        assert!(!entries.contains(&"TOKEN=from_set_vars".to_string()));
        // ...and did not duplicate the key.
        assert_eq!(
            entries.iter().filter(|e| e.starts_with("TOKEN=")).count(),
            1
        );
    }

    #[test]
    fn push_set_vars_does_not_substring_match_other_keys() {
        // PATH must not be removed when set_vars sets PA (prefix-collision guard).
        let mut env_c = vec![CString::new("PATH=/usr/bin").expect("cstring")];
        let set_vars = vec![("PA".to_string(), "x".to_string())];
        push_set_vars(&mut env_c, &set_vars, &[]);
        let entries = env_strings(&env_c);
        assert!(entries.contains(&"PATH=/usr/bin".to_string()));
        assert!(entries.contains(&"PA=x".to_string()));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn test_linux_child_requires_dumpable_only_for_seccomp_driven_features() {
        assert!(!linux_child_requires_dumpable(false, false, false));
        assert!(linux_child_requires_dumpable(true, false, false));
        assert!(linux_child_requires_dumpable(false, true, false));
        assert!(linux_child_requires_dumpable(true, true, false));
        // Phase 112 SEC-03: proc_comm_notify alone also requires dumpable
        // (matches upstream a3243907's extended `child_requires_dumpable`).
        assert!(linux_child_requires_dumpable(false, false, true));
    }

    /// Phase 112 SEC-06 (ac5ccd70, #1401): `reap_reparented_orphans` must reap
    /// any exited direct child that is NOT the tracked primary `child` (logging
    /// and looping past it), while returning `Some(status)` only for the exit
    /// of the tracked `child` itself.
    ///
    /// This does not require actually setting `PR_SET_CHILD_SUBREAPER` /
    /// exercising real reparenting: `waitpid(-1, WNOHANG)` reaps any of the
    /// calling process's own direct children regardless of ancestry depth, so
    /// forking two direct children from the test process is sufficient to
    /// exercise the "reap a non-tracked pid, then reap the tracked pid" path.
    /// Re-exec THIS test binary to run one test alone in a fresh process.
    ///
    /// # Why any of this exists
    ///
    /// `reap_any_terminated_child` loops on `waitpid(-1, WNOHANG)` and DISCARDS
    /// the status of any child that is not its target; `reap_reparented_orphans`
    /// falls through to it whenever the owned-pid set is empty. That is correct
    /// in production — a supervisor SHOULD reap inherited orphans — but Rust
    /// runs unit tests as parallel threads of ONE process, so a test that
    /// reaches that code steals other tests' `std::process::Command` children
    /// and their `wait()` then returns ECHILD. Observed live on
    /// `Test (ubuntu-latest)` as three failures, including a `git worktree add`
    /// reporting `Os { code: 10 }` — which IS ECHILD, and is why that failure
    /// looked unrelated.
    ///
    /// # Why re-exec rather than fork
    ///
    /// Forking and then running the scenario would scope `waitpid(-1)` correctly,
    /// but `reap_reparented_orphans` takes `owned_children`'s `Mutex` on entry.
    /// In a multithreaded test process the child can inherit that mutex already
    /// locked by a thread that no longer exists in the child, and deadlock. A
    /// fresh process has no inherited lock state.
    ///
    /// # Why this is structural
    ///
    /// Every `waitpid(-1)` caller is confined to a process running exactly one
    /// test, so a test added later cannot reintroduce the race — unlike a mutex,
    /// which would have to be taken by all 1700+ tests that might spawn a child.
    ///
    /// Returns `true` when the caller IS the isolated run and should execute the
    /// body; `false` when it was the launcher and the body already ran in the
    /// subprocess.
    // Not `#[cfg(target_os = "linux")]`: this whole file is
    // `#[cfg(not(target_os = "windows"))]`, and the perpetrator class includes
    // tests that compile on macOS too (`reconnect_survival` is `cfg(unix)`,
    // `test_supervisor_loop_runs_without_pty_relay` has no gate at all). Scoping
    // the helper to Linux is what let two of the four go unisolated.
    #[must_use]
    fn run_isolated_in_subprocess(marker: &str, test_path: &str) -> bool {
        if std::env::var_os(marker).is_some() {
            return true;
        }
        let exe = std::env::current_exe().expect("current_exe for isolated re-exec");
        let status = std::process::Command::new(exe)
            .arg("--exact")
            .arg(test_path)
            .arg("--nocapture")
            .arg("--test-threads=1")
            .env(marker, "1")
            .status()
            .expect("spawn isolated test subprocess");
        assert!(
            status.success(),
            "isolated run of `{test_path}` failed: {status} (re-run it directly with \
             {marker}=1 to see the assertion)"
        );
        false
    }

    /// Class guard: EVERY `#[test]` in this file that can reach `waitpid(-1)`
    /// must route through [`run_isolated_in_subprocess`].
    ///
    /// This exists because the first attempt at the ECHILD fix isolated two of
    /// the four members of that class and shipped. The Linux run then failed in
    /// a way that looked like a NEW bug — `spawn isolated test subprocess:
    /// ECHILD` — when in fact an unisolated sibling had reaped the isolated
    /// test's own subprocess. Partial isolation moves the failure instead of
    /// removing it, and it is not visible by reading any single test.
    ///
    /// The guard pins the INVARIANT ("reaches waitpid(-1) => is isolated"), not
    /// a spelling of a signature — deliberately unlike the CR-01 source scan in
    /// `resl_nix_async_signal_safety.rs`, which pinned an exact signature string
    /// and silently went dark for ~2.5 months when that signature changed. A new
    /// member of this class is caught the moment it is added; renaming any of the
    /// three reaching functions changes the class definition and this test's
    /// needles together.
    #[test]
    fn every_waitpid_minus_one_test_is_isolated_in_a_subprocess() {
        let src = include_str!("exec_strategy.rs");

        // Functions whose bodies reach waitpid(-1), directly or transitively.
        const REACHES_WAITPID_ANY: [&str; 3] = [
            "run_supervisor_loop(",
            "reap_reparented_orphans(",
            "reap_any_terminated_child(",
        ];

        let Some(tests_mod) = src.find("\nmod tests {") else {
            panic!("could not locate `mod tests` in exec_strategy.rs");
        };
        let body = &src[tests_mod..];

        let mut offenders: Vec<&str> = Vec::new();
        // Split on the 4-space `fn ` indentation used by every test in this
        // module, so each chunk is one test function's body.
        for chunk in body.split("\n    fn ").skip(1) {
            let Some(name_end) = chunk.find('(') else {
                continue;
            };
            let name = &chunk[..name_end];
            // Only consider actual test functions.
            let reaches = REACHES_WAITPID_ANY
                .iter()
                .any(|needle| chunk.contains(needle));
            if !reaches {
                continue;
            }
            // The guard itself names the needles without calling them.
            if name == "every_waitpid_minus_one_test_is_isolated_in_a_subprocess" {
                continue;
            }
            if !chunk.contains("run_isolated_in_subprocess") {
                offenders.push(name);
            }
        }

        assert!(
            offenders.is_empty(),
            "these tests reach waitpid(-1) but are NOT isolated in a subprocess: {offenders:?}\n\
             \n\
             waitpid(-1) reaps ANY child of the calling process and discards the status of one\n\
             it does not want. Rust runs unit tests as parallel threads of ONE process, so such\n\
             a test steals other tests' std::process::Command children and their wait() returns\n\
             ECHILD. Wrap the body in run_isolated_in_subprocess (see its doc comment)."
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn reap_reparented_orphans_reaps_non_primary_and_returns_status_for_primary() {
        // Isolated: this body calls waitpid(-1) and would otherwise reap other
        // tests' children. See run_isolated_in_subprocess.
        if !run_isolated_in_subprocess(
            "NONO_TEST_ISOLATED_REAPER",
            "exec_strategy::tests::reap_reparented_orphans_reaps_non_primary_and_returns_status_for_primary",
        ) {
            return;
        }

        // Orphan: exits immediately with a distinct code.
        let orphan = match unsafe { fork() } {
            Ok(ForkResult::Child) => {
                // SAFETY: minimal async-signal-safe child; no allocation.
                unsafe { libc::_exit(7) };
            }
            Ok(ForkResult::Parent { child }) => child,
            Err(e) => panic!("fork failed (orphan): {e}"),
        };

        // Primary: sleeps briefly so it is still alive when the orphan is reaped.
        let primary = match unsafe { fork() } {
            Ok(ForkResult::Child) => {
                std::thread::sleep(Duration::from_millis(200));
                // SAFETY: minimal async-signal-safe child; no allocation after sleep.
                unsafe { libc::_exit(42) };
            }
            Ok(ForkResult::Parent { child }) => child,
            Err(e) => panic!("fork failed (primary): {e}"),
        };

        assert_ne!(orphan, primary, "fork() must produce distinct child pids");

        // Give the orphan time to exit while the primary is still sleeping.
        std::thread::sleep(Duration::from_millis(50));

        // First call: only the orphan is reapable yet. It must be drained
        // (logged, looped past) without being mistaken for the primary child.
        let first = reap_reparented_orphans(primary);
        assert!(
            first.is_none(),
            "orphan reap must not be reported as the primary child's status: {first:?}"
        );

        // Wait out the remainder of the primary's sleep, then reap it.
        std::thread::sleep(Duration::from_millis(250));
        let second = reap_reparented_orphans(primary);
        match second {
            Some(WaitStatus::Exited(pid, code)) => {
                assert_eq!(pid, primary, "reaped pid must be the tracked primary child");
                assert_eq!(code, 42, "primary child's exit code must be surfaced");
            }
            other => panic!("expected primary child's exit status, got {other:?}"),
        }
    }

    #[test]
    fn test_exec_strategy_default_is_supervised() {
        assert_eq!(ExecStrategy::default(), ExecStrategy::Supervised);
    }

    #[test]
    fn test_configure_startup_prompt_termios_restores_cooked_input() {
        let mut termios = unsafe { std::mem::zeroed::<nix::sys::termios::Termios>() };
        termios.input_flags = InputFlags::IGNBRK | InputFlags::INLCR | InputFlags::IGNCR;
        termios.output_flags = OutputFlags::empty();
        termios.local_flags = LocalFlags::empty();
        termios.control_flags = ControlFlags::CSIZE | ControlFlags::PARENB;
        termios.control_chars[SpecialCharacterIndices::VMIN as usize] = 0;
        termios.control_chars[SpecialCharacterIndices::VTIME as usize] = 9;

        crate::terminal_prompt::configure_line_input(&mut termios);

        assert!(termios
            .input_flags
            .contains(InputFlags::ICRNL | InputFlags::IXON));
        assert!(!termios
            .input_flags
            .intersects(InputFlags::IGNBRK | InputFlags::INLCR | InputFlags::IGNCR));
        assert!(termios.output_flags.contains(OutputFlags::OPOST));
        assert!(termios.local_flags.contains(
            LocalFlags::ECHO
                | LocalFlags::ECHONL
                | LocalFlags::ICANON
                | LocalFlags::ISIG
                | LocalFlags::IEXTEN
        ));
        assert!(!termios.control_flags.contains(ControlFlags::PARENB));
        assert!(termios.control_flags.contains(ControlFlags::CS8));
        assert_eq!(
            termios.control_chars[SpecialCharacterIndices::VMIN as usize],
            1
        );
        assert_eq!(
            termios.control_chars[SpecialCharacterIndices::VTIME as usize],
            0
        );
    }

    #[test]
    fn test_session_diagnostic_report_matches_denial_sources() {
        let denials = vec![DenialRecord {
            path: PathBuf::from("/tmp/secret.txt"),
            access: nono::AccessMode::Read,
            reason: DenialReason::UserDenied,
        }];
        let ipc_denials = vec![nono::IpcDenialRecord::new(
            "/run/user/1000/bus".to_string(),
            "connect".to_string(),
            "no matching unix_socket capability".to_string(),
            Some(nono::NonoRemediation::GrantUnixSocket {
                path: PathBuf::from("/run/user/1000/bus"),
                bind: false,
            }),
        )];
        let violations = vec![nono::SandboxViolation {
            operation: "file-read-data".to_string(),
            target: Some("/etc/hosts".to_string()),
        }];

        let report = SessionDiagnosticReport::from_session(1, denials, ipc_denials, violations);

        assert_eq!(report.exit_code, 1);
        assert_eq!(
            report.denials.len(),
            2,
            "filesystem violations merge into denials"
        );
        assert_eq!(report.ipc_denials.len(), 1);
        assert_eq!(report.violations.len(), 1);
        assert_eq!(report.diagnostics.len(), 3);
        assert_eq!(
            report
                .diagnostics
                .iter()
                .filter(|d| d.code == nono::NonoDiagnosticCode::SandboxDeniedPath)
                .count(),
            2,
            "expected path diagnostics for logged denial and filesystem violation"
        );
        assert!(report
            .diagnostics
            .iter()
            .any(|d| d.code == nono::NonoDiagnosticCode::SandboxDeniedUnixSocket));
        assert!(report
            .denials
            .iter()
            .any(|d| d.path == Path::new("/tmp/secret.txt")));
        assert!(report
            .denials
            .iter()
            .any(|d| d.path == Path::new("/etc/hosts")));
    }

    #[test]
    fn test_diagnostic_footer_triggers_on_successful_sandbox_violation() {
        let violations = vec![nono::SandboxViolation {
            operation: "file-read-data".to_string(),
            target: Some("/tmp/secret.txt".to_string()),
        }];
        let denials = Vec::new();
        let observation = crate::diagnostic::ErrorObservation::default();

        assert!(should_print_diagnostic_footer(
            false,
            0,
            &denials,
            &[],
            &violations,
            &observation,
        ));
        assert!(!should_print_diagnostic_footer(
            true,
            0,
            &denials,
            &[],
            &violations,
            &observation,
        ));
    }

    #[test]
    fn test_profile_save_prompt_triggers_on_policy_explanation_with_zero_exit() {
        let explanations = vec![crate::diagnostic::PolicyExplanation {
            path: PathBuf::from("/tmp/secret.txt"),
            access: nono::AccessMode::Read,
            reason: "path_not_granted".to_string(),
        }];
        let observation = crate::diagnostic::ErrorObservation::default();

        assert!(should_offer_profile_save(
            false,
            0,
            &explanations,
            &observation,
            &[],
        ));
    }

    #[test]
    fn test_profile_save_prompt_triggers_on_user_preferences_violation_with_zero_exit() {
        let explanations = Vec::new();
        let observation = crate::diagnostic::ErrorObservation::default();
        let violations = vec![nono::SandboxViolation {
            operation: "user-preference-read".to_string(),
            target: Some("kcfpreferencesanyapplication".to_string()),
        }];

        assert!(should_offer_profile_save(
            false,
            0,
            &explanations,
            &observation,
            &violations,
        ));
    }

    #[test]
    fn test_suppressed_system_service_violations_do_not_offer_profile_save() {
        let explanations = Vec::new();
        let observation = crate::diagnostic::ErrorObservation::default();
        let violations = vec![nono::SandboxViolation {
            operation: "forbidden-exec-sugid".to_string(),
            target: None,
        }];
        let suppressed = vec!["forbidden-exec-sugid".to_string()];
        let visible = filter_suppressed_system_service_violations(&violations, &suppressed);

        assert!(visible.is_empty());
        assert!(!should_offer_profile_save(
            false,
            0,
            &explanations,
            &observation,
            &visible,
        ));
    }

    #[test]
    fn test_keychain_mach_violation_adds_profile_save_explanation() {
        let _env_lock = crate::test_env::ENV_LOCK.lock().expect("env lock");
        let temp_home = tempfile::TempDir::new().expect("temp home");
        let home = temp_home.path().canonicalize().expect("canonical home");
        let _env =
            crate::test_env::EnvVarGuard::set_all(&[("HOME", home.to_str().expect("home path"))]);
        let keychain = home.join("Library/Keychains/login.keychain-db");
        std::fs::create_dir_all(keychain.parent().expect("keychain parent")).expect("mkdir");
        std::fs::write(&keychain, b"db").expect("write keychain fixture");

        let violations = vec![nono::SandboxViolation {
            operation: "mach-lookup".to_string(),
            target: Some("com.apple.SecurityServer".to_string()),
        }];

        let explanations = build_policy_explanations(&[], &violations, &nono::CapabilitySet::new());

        let explanation = explanations
            .iter()
            .find(|explanation| explanation.path == keychain)
            .expect("keychain explanation");
        assert_eq!(explanation.access, nono::AccessMode::Read);
        #[cfg(target_os = "macos")]
        assert_eq!(explanation.reason, "sensitive_path");
    }

    #[test]
    fn test_profile_save_prompt_preserves_nonzero_exit_behavior() {
        let explanations = Vec::new();
        let observation = crate::diagnostic::ErrorObservation::default();

        assert!(should_offer_profile_save(
            false,
            1,
            &explanations,
            &observation,
            &[],
        ));
        assert!(!should_offer_profile_save(
            true,
            1,
            &explanations,
            &observation,
            &[],
        ));
    }

    #[test]
    fn test_exec_strategy_variants() {
        assert_ne!(ExecStrategy::Direct, ExecStrategy::Supervised);
    }

    #[test]
    fn test_dangerous_env_vars_linker_injection() {
        assert!(is_dangerous_env_var("LD_PRELOAD"));
        assert!(is_dangerous_env_var("LD_LIBRARY_PATH"));
        assert!(is_dangerous_env_var("LD_AUDIT"));
        assert!(is_dangerous_env_var("DYLD_INSERT_LIBRARIES"));
        assert!(is_dangerous_env_var("DYLD_LIBRARY_PATH"));
        assert!(is_dangerous_env_var("DYLD_FRAMEWORK_PATH"));
    }

    #[test]
    fn test_dangerous_env_vars_shell_injection() {
        assert!(is_dangerous_env_var("BASH_ENV"));
        assert!(is_dangerous_env_var("ENV"));
        assert!(is_dangerous_env_var("CDPATH"));
        assert!(is_dangerous_env_var("GLOBIGNORE"));
        assert!(is_dangerous_env_var("BASH_FUNC_foo%%"));
        assert!(is_dangerous_env_var("PROMPT_COMMAND"));
    }

    #[test]
    fn test_dangerous_env_vars_interpreter_injection() {
        assert!(is_dangerous_env_var("PYTHONSTARTUP"));
        assert!(is_dangerous_env_var("PYTHONPATH"));
        assert!(is_dangerous_env_var("NODE_OPTIONS"));
        assert!(is_dangerous_env_var("NODE_PATH"));
        assert!(is_dangerous_env_var("PERL5OPT"));
        assert!(is_dangerous_env_var("PERL5LIB"));
        assert!(is_dangerous_env_var("RUBYOPT"));
        assert!(is_dangerous_env_var("RUBYLIB"));
        assert!(is_dangerous_env_var("GEM_PATH"));
        assert!(is_dangerous_env_var("GEM_HOME"));
    }

    #[test]
    fn test_dangerous_env_vars_jvm_dotnet_go() {
        assert!(is_dangerous_env_var("JAVA_TOOL_OPTIONS"));
        assert!(is_dangerous_env_var("_JAVA_OPTIONS"));
        assert!(is_dangerous_env_var("DOTNET_STARTUP_HOOKS"));
        assert!(is_dangerous_env_var("GOFLAGS"));
    }

    #[test]
    fn test_dangerous_env_vars_shell_ifs() {
        assert!(is_dangerous_env_var("IFS"));
    }

    #[test]
    fn test_exec_strategy_supervised_selection() {
        let strategy = ExecStrategy::Supervised;
        assert_eq!(strategy, ExecStrategy::Supervised);
        assert_ne!(ExecStrategy::Supervised, ExecStrategy::Direct);
    }

    #[test]
    fn test_safe_env_vars_allowed() {
        assert!(!is_dangerous_env_var("HOME"));
        // PATH is dangerous on Windows (executable-resolution hijacking, D-09) but a
        // normal inheritable var on Unix (different threat model) — see is_dangerous_env_var.
        #[cfg(not(target_os = "windows"))]
        assert!(!is_dangerous_env_var("PATH"));
        assert!(!is_dangerous_env_var("SHELL"));
        assert!(!is_dangerous_env_var("TERM"));
        assert!(!is_dangerous_env_var("LANG"));
        assert!(!is_dangerous_env_var("USER"));
        assert!(!is_dangerous_env_var("TMPDIR"));
        assert!(!is_dangerous_env_var("EDITOR"));
        assert!(!is_dangerous_env_var("XDG_CONFIG_HOME"));
        assert!(!is_dangerous_env_var("CARGO_HOME"));
        assert!(!is_dangerous_env_var("RUST_LOG"));
        assert!(!is_dangerous_env_var("SSH_AUTH_SOCK"));
    }

    #[test]
    fn test_record_denial_is_capped() {
        let mut denials = Vec::new();
        for _ in 0..(MAX_DENIAL_RECORDS + 10) {
            record_denial(
                &mut denials,
                DenialRecord {
                    path: "/tmp/test".into(),
                    access: nono::AccessMode::Read,
                    reason: DenialReason::PolicyBlocked,
                },
            );
        }
        assert_eq!(denials.len(), MAX_DENIAL_RECORDS);
    }

    #[test]
    fn test_resolve_procfs_self_for_child() {
        let path = resolve_procfs_path_for_child(
            Path::new("/proc/self/maps"),
            Some(ProcfsAccessContext::new(4242, Some(4343))),
        );
        assert_eq!(path.ok(), Some(PathBuf::from("/proc/4242/maps")));
    }

    #[test]
    fn test_resolve_procfs_thread_self_for_child() {
        let path = resolve_procfs_path_for_child(
            Path::new("/proc/thread-self/maps"),
            Some(ProcfsAccessContext::new(4242, Some(4343))),
        );
        assert_eq!(path.ok(), Some(PathBuf::from("/proc/4242/task/4343/maps")));
    }

    #[test]
    fn test_resolve_procfs_thread_self_requires_thread_context() {
        let result = resolve_procfs_path_for_child(
            Path::new("/proc/thread-self/maps"),
            Some(ProcfsAccessContext::new(4242, None)),
        );
        assert!(result.is_err());
    }

    #[test]
    fn test_validate_procfs_access_allows_child_sensitive_proc_path() {
        let result = validate_procfs_access(
            Path::new("/proc/4242/maps"),
            Some(ProcfsAccessContext::new(4242, Some(4343))),
        );
        assert!(result.is_ok());
    }

    #[test]
    fn test_validate_procfs_access_blocks_foreign_sensitive_proc_path() {
        let result = validate_procfs_access(
            Path::new("/proc/1/maps"),
            Some(ProcfsAccessContext::new(4242, Some(4343))),
        );
        assert!(result.is_err());
    }

    #[test]
    fn test_validate_procfs_access_allows_child_task_sensitive_proc_path() {
        let result = validate_procfs_access(
            Path::new("/proc/4242/task/9999/maps"),
            Some(ProcfsAccessContext::new(4242, Some(4343))),
        );
        assert!(result.is_ok());
    }

    #[test]
    fn test_validate_procfs_access_blocks_foreign_proc_fd_path() {
        let result = validate_procfs_access(
            Path::new("/proc/1/fd/3"),
            Some(ProcfsAccessContext::new(4242, Some(4343))),
        );
        assert!(result.is_err());
    }

    #[test]
    fn test_validate_procfs_access_blocks_child_proc_fd_path() {
        let result = validate_procfs_access(
            Path::new("/proc/4242/fd/3"),
            Some(ProcfsAccessContext::new(4242, Some(4343))),
        );
        assert!(result.is_err());
    }

    #[test]
    fn test_validate_procfs_access_blocks_foreign_proc_cwd_path_before_canonicalization() {
        let result = validate_procfs_access(
            Path::new("/proc/1/cwd"),
            Some(ProcfsAccessContext::new(4242, Some(4343))),
        );
        assert!(result.is_err());
    }

    /// Verify that the supervisor loop runs and exits cleanly without a PTY relay.
    ///
    /// This tests the `capability_elevation = false` code path where no PTY is
    /// allocated but the supervisor loop must still service the IPC socket for
    /// trust interception. The child fork closes its socket end and exits,
    /// causing the loop to see POLLHUP and return.
    ///
    /// # SC1 scope note (Phase 59-02)
    ///
    /// The SC1 keep-alive fix (sock_fd_active demote-don't-break) ONLY applies
    /// when a PTY relay is active (`pty.is_some()`). This test passes `pty: None`
    /// and therefore models the **no-PTY path** where a child disconnect
    /// legitimately terminates the supervisor loop. The assertion (`code == 42`)
    /// is intentionally preserved: this is the correct break-on-close behavior
    /// for the no-relay path. The `reconnect_survival` test below covers the PTY
    /// keep-alive path introduced by SC1.
    #[test]
    fn test_supervisor_loop_runs_without_pty_relay() {
        // Isolated: reaches run_supervisor_loop -> waitpid(-1). See
        // run_isolated_in_subprocess. This one was MISSED in the first pass and
        // the Linux run caught it: it reaped the isolated subprocess belonging to
        // test_supervisor_loop_proxy_only_notify_no_deadlock, so ECHILD reappeared at
        // that test's own launcher. Isolating a subset of this class is worse than
        // useless -- it moves the failure rather than removing it.
        if !run_isolated_in_subprocess(
            "NONO_TEST_ISOLATED_SUPERVISOR_NO_PTY",
            "exec_strategy::tests::test_supervisor_loop_runs_without_pty_relay",
        ) {
            return;
        }

        use std::os::unix::net::UnixStream;

        struct DenyAll;
        impl ApprovalBackend for DenyAll {
            fn request_capability(
                &self,
                _req: &nono::supervisor::CapabilityRequest,
            ) -> nono::Result<ApprovalDecision> {
                Ok(ApprovalDecision::Denied {
                    reason: "test".to_string(),
                })
            }
            fn backend_name(&self) -> &str {
                "deny-all-test"
            }
        }

        let (parent_stream, child_stream) = UnixStream::pair()
            .map_err(|e| format!("socketpair: {e}"))
            .expect("socketpair failed in test");

        let backend = DenyAll;
        let sup_cfg = SupervisorConfig {
            protected_roots: &[],
            approval_backend: &backend,
            session_id: "test-session",
            attach_initial_client: false,
            detach_sequence: None,
            open_url_origins: &[],
            open_url_allow_localhost: false,
            audit_recorder: None,
            network_audit_events: None,
            redaction_policy: &nono::ScrubPolicy::secure_default(),
            allow_launch_services_active: false,
            #[cfg(target_os = "linux")]
            proxy_port: 0,
            #[cfg(target_os = "linux")]
            proxy_bind_ports: Vec::new(),
            #[cfg(target_os = "linux")]
            proxy_bind_port_ranges: Vec::new(),
            #[cfg(target_os = "linux")]
            proxy_connect_ports: Vec::new(),
            #[cfg(target_os = "linux")]
            proxy_connect_port_ranges: Vec::new(),
            #[cfg(target_os = "linux")]
            unix_socket_allowlist: &[],
            #[cfg(target_os = "linux")]
            linux_network_notify_mode: LinuxNetworkNotifyMode::ProxyOnly,
            #[cfg(target_os = "linux")]
            proc_comm_notify: false,
        };

        // Fork a child that closes its socket end and exits immediately.
        // SAFETY: We are in a test; the child does minimal work and _exit()s.
        match unsafe { fork() } {
            Ok(ForkResult::Child) => {
                drop(child_stream);
                drop(parent_stream);
                unsafe { libc::_exit(42) };
            }
            Ok(ForkResult::Parent { child }) => {
                drop(child_stream);
                let mut sock = SupervisorSocket::from_stream(parent_stream);

                // Run supervisor loop with relay: None (the capability_elevation=false path).
                // It should poll the socket, see POLLHUP when child exits, and return.
                #[cfg(target_os = "linux")]
                let result = run_supervisor_loop(
                    child,
                    &mut sock,
                    &sup_cfg,
                    None, // no startup timeout
                    None, // no seccomp
                    None, // no proxy seccomp
                    &[],  // no initial caps
                    None, // no trust interceptor
                    None, // no PTY relay — this is what we're testing
                    &mut false,
                );

                #[cfg(not(target_os = "linux"))]
                let result = run_supervisor_loop(
                    child, &mut sock, &sup_cfg, None, // no startup timeout
                    None, // no trust interceptor
                    None, // no PTY relay
                    &mut false,
                );

                #[cfg(target_os = "linux")]
                let (status, denials, ipc_denials) = result
                    .map_err(|e| format!("supervisor loop: {e}"))
                    .expect("supervisor loop failed");

                #[cfg(not(target_os = "linux"))]
                let (status, denials) = result
                    .map_err(|e| format!("supervisor loop: {e}"))
                    .expect("supervisor loop failed");

                assert!(denials.is_empty(), "no denials expected");
                #[cfg(target_os = "linux")]
                assert!(ipc_denials.is_empty(), "no IPC denials expected");

                // Child exited with code 42
                match status {
                    WaitStatus::Exited(_, code) => assert_eq!(code, 42),
                    other => panic!("unexpected wait status: {other:?}"),
                }
            }
            Err(e) => panic!("fork failed: {e}"),
        }
    }

    /// SC1 (Phase 59-02): Verify the supervisor loop keeps alive (demote-not-break)
    /// when the IPC socket closes but a PTY relay is still active.
    ///
    /// This test drives the `sock_fd_active` keep-alive predicate introduced by
    /// the SC1 fix in `run_supervisor_loop` (non-Linux arm uses `pty.is_some()`;
    /// Linux arm uses `seccomp || proxy || pty.is_some()`).
    ///
    /// Pattern:
    /// 1. Fork a child that immediately closes its IPC socket fd (simulating the
    ///    URL-open helper exit) but stays alive for ~350ms before exiting.
    /// 2. Run `run_supervisor_loop` with `pty: Some(...)` so the keep-alive
    ///    predicate is satisfied.
    /// 3. Assert the loop does NOT return before the child has exited (the child's
    ///    350ms sleep guarantees the loop must survive at least one poll tick after
    ///    the IPC fd is demoted).
    /// 4. Assert exit code 0 (child completed its sleep and exited normally).
    ///
    /// Without the SC1 fix, the loop would `break` immediately on POLLHUP/disconnect
    /// and `wait_for_child` would return as soon as the child exits ~350ms later.
    /// With the fix, the loop demotes the IPC fd (sock_fd_active = false) and keeps
    /// polling; the child exit is detected via `waitpid(WNOHANG)`.
    #[cfg(unix)]
    #[test]
    fn reconnect_survival() {
        // Isolated: reaches run_supervisor_loop -> waitpid(-1). See
        // run_isolated_in_subprocess.
        if !run_isolated_in_subprocess(
            "NONO_TEST_ISOLATED_RECONNECT_SURVIVAL",
            "exec_strategy::tests::reconnect_survival",
        ) {
            return;
        }

        use nix::pty::openpty;
        use std::os::unix::net::UnixStream;
        use std::time::Instant;

        struct DenyAll;
        impl ApprovalBackend for DenyAll {
            fn request_capability(
                &self,
                _req: &nono::supervisor::CapabilityRequest,
            ) -> nono::Result<ApprovalDecision> {
                Ok(ApprovalDecision::Denied {
                    reason: "test".to_string(),
                })
            }
            fn backend_name(&self) -> &str {
                "deny-all-test"
            }
        }

        // Create a PTY pair so we can pass pty: Some(...) to run_supervisor_loop.
        // The PTY slave is immediately dropped after the fork so it doesn't
        // interfere with the test timing; the master stays open so the PtyProxy
        // has a valid fd to poll.
        let pty_result = openpty(None, None).expect("openpty() must succeed on Unix");
        let pty_master = pty_result.master; // OwnedFd, ownership transferred to PtyProxy below
        let pty_slave = pty_result.slave;
        // Drop the slave immediately — it was only needed to satisfy openpty's
        // contract (a PTY master must be paired with a slave). We don't connect
        // the slave to any process; the master will be idle (no POLLIN).
        drop(pty_slave);

        // Use a unique session ID to avoid colliding with any running nono sessions.
        let session_id = format!("test-reconnect-survival-{}", std::process::id());

        // Transfer ownership of the master fd to PtyProxy.
        let pty_proxy_result = crate::pty_proxy::PtyProxy::new(
            pty_master, // OwnedFd: ownership transferred here
            &session_id,
            false, // no initial terminal client
            None,  // default detach sequence
        );

        let mut pty_proxy = match pty_proxy_result {
            Ok(p) => p,
            Err(e) => {
                // If PtyProxy construction fails (e.g. no home dir in CI), skip.
                eprintln!("reconnect_survival: skipping — PtyProxy::new failed: {e}");
                return;
            }
        };

        let (parent_stream, child_stream) = UnixStream::pair().expect("socketpair failed");

        let backend = DenyAll;
        let sup_cfg = SupervisorConfig {
            protected_roots: &[],
            approval_backend: &backend,
            session_id: &session_id,
            attach_initial_client: false,
            detach_sequence: None,
            open_url_origins: &[],
            open_url_allow_localhost: false,
            audit_recorder: None,
            network_audit_events: None,
            redaction_policy: &nono::ScrubPolicy::secure_default(),
            allow_launch_services_active: false,
            #[cfg(target_os = "linux")]
            proxy_port: 0,
            #[cfg(target_os = "linux")]
            proxy_bind_ports: Vec::new(),
            #[cfg(target_os = "linux")]
            proxy_bind_port_ranges: Vec::new(),
            #[cfg(target_os = "linux")]
            proxy_connect_ports: Vec::new(),
            #[cfg(target_os = "linux")]
            proxy_connect_port_ranges: Vec::new(),
            #[cfg(target_os = "linux")]
            unix_socket_allowlist: &[],
            #[cfg(target_os = "linux")]
            linux_network_notify_mode: LinuxNetworkNotifyMode::ProxyOnly,
            #[cfg(target_os = "linux")]
            proc_comm_notify: false,
        };

        let t0 = Instant::now();

        // SAFETY: We are in a test; the child does minimal work and _exit()s.
        // The child immediately drops the IPC socket (simulating a URL-open helper
        // that has sent its request and exited), then sleeps for 350ms before
        // calling _exit(0). The supervisor loop MUST survive the IPC close and
        // only return after waitpid detects the child exit.
        match unsafe { fork() } {
            Ok(ForkResult::Child) => {
                // Close the parent's stream (not inherited, just drop).
                drop(parent_stream);
                // Close the child's IPC socket immediately — this is the SC1 trigger.
                drop(child_stream);
                // Sleep > one poll tick (200ms) so the parent loop has time to
                // observe the POLLHUP and decide: demote (SC1 fix) or break (bug).
                // SAFETY: nanosleep is async-signal-safe.
                unsafe {
                    let ts = libc::timespec {
                        tv_sec: 0,
                        tv_nsec: 350_000_000,
                    };
                    libc::nanosleep(&ts, std::ptr::null_mut());
                    libc::_exit(0)
                };
            }
            Ok(ForkResult::Parent { child }) => {
                drop(child_stream);
                let mut sock = SupervisorSocket::from_stream(parent_stream);

                // Set the read timeout exactly as production does (SC2).
                //
                // Production gates this call to Linux (see the SC2 block in
                // run_with_supervisor: `#[cfg(target_os = "linux")]`, commit
                // c3cf3855 / Phase 68-02 D1). macOS rejects
                // setsockopt(SO_RCVTIMEO) with EINVAL on AF_UNIX SOCK_STREAM
                // socketpairs (Darwin kernel limitation) and instead relies on
                // the poll(200ms) supervisor loop for bounded IPC behavior.
                // The test must mirror production: only Linux sets the timeout.
                #[cfg(target_os = "linux")]
                sock.set_read_timeout(Some(crate::timeouts::supervisor_ipc_read_timeout()))
                    .expect("set_read_timeout must succeed");

                #[cfg(target_os = "linux")]
                let result = run_supervisor_loop(
                    child,
                    &mut sock,
                    &sup_cfg,
                    None, // no startup timeout
                    None, // no seccomp — rely on pty.is_some() for keep-alive
                    None, // no proxy seccomp
                    &[],  // no initial caps
                    None, // no trust interceptor
                    Some(&mut pty_proxy),
                    &mut false,
                );

                #[cfg(not(target_os = "linux"))]
                let result = run_supervisor_loop(
                    child,
                    &mut sock,
                    &sup_cfg,
                    None,                 // no startup timeout
                    None,                 // no trust interceptor
                    Some(&mut pty_proxy), // SC1: pty is Some → demote-not-break
                    &mut false,
                );

                let elapsed = t0.elapsed();

                #[cfg(target_os = "linux")]
                let (status, denials, _ipc_denials) = result
                    .map_err(|e| format!("supervisor loop: {e}"))
                    .expect("supervisor loop failed");

                #[cfg(not(target_os = "linux"))]
                let (status, denials) = result
                    .map_err(|e| format!("supervisor loop: {e}"))
                    .expect("supervisor loop failed");

                assert!(denials.is_empty(), "no denials expected");

                // The loop must have waited for the child to complete its 350ms
                // sleep before returning. If it returned in < 200ms, the SC1 fix
                // is not active and the loop broke on the IPC POLLHUP.
                assert!(
                    elapsed >= std::time::Duration::from_millis(200),
                    "supervisor loop should have survived the IPC disconnect and waited \
                     for the child to exit (elapsed: {}ms < 200ms); SC1 keep-alive not active",
                    elapsed.as_millis()
                );

                match status {
                    WaitStatus::Exited(_, code) => assert_eq!(code, 0, "child should exit 0"),
                    other => panic!("unexpected wait status: {other:?}"),
                }
            }
            Err(e) => panic!("fork failed: {e}"),
        }
    }

    /// Verify that the supervisor loop does not deadlock for a ProxyOnly config
    /// when no proxy notify fd ever arrives.
    ///
    /// Contract (UNIXP-03, upstream #1631): on native Linux, ProxyOnly ALWAYS
    /// installs the seccomp notify filter (`seccomp_proxy_fallback` is true),
    /// including on Landlock V4+ kernels, so the supervisor normally receives a
    /// proxy notify fd. The loop must still start and exit cleanly when the
    /// child exits before that fd is delivered (it must never block in an
    /// unconditional recv). The child here exits without sending one.
    #[cfg(target_os = "linux")]
    #[test]
    fn test_supervisor_loop_proxy_only_notify_no_deadlock() {
        // Isolated: run_supervisor_loop reaches reap_reparented_orphans and so
        // waitpid(-1). This test was BOTH victim and perpetrator -- its own child
        // was reaped by the concurrent reaper test (its CI failure was
        // "waitpid() failed: ECHILD"), while it could equally steal from others.
        // Isolating only one of the two would leave the third-party victim
        // (dynamic_tokens' `git worktree add`) still exposed.
        if !run_isolated_in_subprocess(
            "NONO_TEST_ISOLATED_SUPERVISOR_LOOP",
            "exec_strategy::tests::test_supervisor_loop_proxy_only_notify_no_deadlock",
        ) {
            return;
        }

        use std::os::unix::net::UnixStream;

        struct DenyAll;
        impl ApprovalBackend for DenyAll {
            fn request_capability(
                &self,
                _req: &nono::supervisor::CapabilityRequest,
            ) -> nono::Result<ApprovalDecision> {
                Ok(ApprovalDecision::Denied {
                    reason: "test".to_string(),
                })
            }
            fn backend_name(&self) -> &str {
                "deny-all-test"
            }
        }

        let (parent_stream, child_stream) = UnixStream::pair()
            .map_err(|e| format!("socketpair: {e}"))
            .expect("socketpair failed in test");

        let backend = DenyAll;
        // ProxyOnly mode with proxy_port set; the child exits before delivering a
        // proxy notify fd (post-#1631 V4+ ProxyOnly installs the notify filter).
        let sup_cfg = SupervisorConfig {
            protected_roots: &[],
            approval_backend: &backend,
            session_id: "test-proxy-v4",
            attach_initial_client: false,
            detach_sequence: None,
            open_url_origins: &[],
            open_url_allow_localhost: false,
            audit_recorder: None,
            network_audit_events: None,
            redaction_policy: &nono::ScrubPolicy::secure_default(),
            allow_launch_services_active: false,
            #[cfg(target_os = "linux")]
            proxy_port: 8080,
            #[cfg(target_os = "linux")]
            proxy_bind_ports: Vec::new(),
            #[cfg(target_os = "linux")]
            proxy_bind_port_ranges: Vec::new(),
            #[cfg(target_os = "linux")]
            proxy_connect_ports: Vec::new(),
            #[cfg(target_os = "linux")]
            proxy_connect_port_ranges: Vec::new(),
            #[cfg(target_os = "linux")]
            unix_socket_allowlist: &[],
            #[cfg(target_os = "linux")]
            linux_network_notify_mode: LinuxNetworkNotifyMode::ProxyOnly,
            #[cfg(target_os = "linux")]
            proc_comm_notify: false,
        };

        match unsafe { fork() } {
            Ok(ForkResult::Child) => {
                // Child: close socket and exit. Does NOT send a proxy notify fd.
                drop(child_stream);
                drop(parent_stream);
                unsafe { libc::_exit(0) };
            }
            Ok(ForkResult::Parent { child }) => {
                drop(child_stream);
                let mut sock = SupervisorSocket::from_stream(parent_stream);

                // Run supervisor loop with NO proxy seccomp fd.
                // If the bug from before were present (unconditional recv_fd),
                // this would deadlock because the child never sends a second fd.
                let result = run_supervisor_loop(
                    child,
                    &mut sock,
                    &sup_cfg,
                    None, // no startup timeout
                    None, // no openat seccomp
                    None, // no proxy notify fd was delivered
                    &[],  // no initial caps
                    None, // no trust interceptor
                    None, // no PTY relay
                    &mut false,
                );

                let (status, denials, ipc_denials) = result
                    .map_err(|e| format!("supervisor loop: {e}"))
                    .expect("supervisor loop should not deadlock");
                assert!(denials.is_empty());
                assert!(ipc_denials.is_empty());

                match status {
                    WaitStatus::Exited(_, code) => assert_eq!(code, 0),
                    other => panic!("unexpected wait status: {other:?}"),
                }
            }
            Err(e) => panic!("fork failed: {e}"),
        }
    }

    struct TestDenyBackend;
    impl ApprovalBackend for TestDenyBackend {
        fn request_capability(
            &self,
            _req: &nono::supervisor::CapabilityRequest,
        ) -> nono::Result<ApprovalDecision> {
            Ok(ApprovalDecision::Denied {
                reason: "test".to_string(),
            })
        }
        fn backend_name(&self) -> &str {
            "test-deny"
        }
    }

    #[test]
    fn test_validate_url_allowed_origin() {
        let backend = TestDenyBackend;
        let origins = vec!["https://claude.ai".to_string()];
        let config = SupervisorConfig {
            protected_roots: &[],
            approval_backend: &backend,
            session_id: "test",
            attach_initial_client: false,
            detach_sequence: None,
            open_url_origins: &origins,
            open_url_allow_localhost: false,
            audit_recorder: None,
            network_audit_events: None,
            redaction_policy: &nono::ScrubPolicy::secure_default(),
            allow_launch_services_active: false,
            #[cfg(target_os = "linux")]
            proxy_port: 0,
            #[cfg(target_os = "linux")]
            proxy_bind_ports: Vec::new(),
            #[cfg(target_os = "linux")]
            proxy_bind_port_ranges: Vec::new(),
            #[cfg(target_os = "linux")]
            proxy_connect_ports: Vec::new(),
            #[cfg(target_os = "linux")]
            proxy_connect_port_ranges: Vec::new(),
            #[cfg(target_os = "linux")]
            unix_socket_allowlist: &[],
            #[cfg(target_os = "linux")]
            linux_network_notify_mode: LinuxNetworkNotifyMode::ProxyOnly,
            #[cfg(target_os = "linux")]
            proc_comm_notify: false,
        };

        // Allowed origin: validation passes
        let result = validate_url("https://claude.ai/oauth/authorize?state=xyz", &config);
        assert!(result.is_ok(), "Expected validation to pass: {result:?}");

        // Disallowed origin: must fail validation
        let result = validate_url("https://evil.example.com/phishing", &config);
        assert!(result.is_err());
        assert!(result
            .as_ref()
            .err()
            .map(|e| e.contains("not in the profile"))
            .unwrap_or(false));
    }

    #[test]
    fn test_validate_url_blocks_non_https() {
        let backend = TestDenyBackend;
        let config = SupervisorConfig {
            protected_roots: &[],
            approval_backend: &backend,
            session_id: "test",
            attach_initial_client: false,
            detach_sequence: None,
            open_url_origins: &[],
            open_url_allow_localhost: false,
            audit_recorder: None,
            network_audit_events: None,
            redaction_policy: &nono::ScrubPolicy::secure_default(),
            allow_launch_services_active: false,
            #[cfg(target_os = "linux")]
            proxy_port: 0,
            #[cfg(target_os = "linux")]
            proxy_bind_ports: Vec::new(),
            #[cfg(target_os = "linux")]
            proxy_bind_port_ranges: Vec::new(),
            #[cfg(target_os = "linux")]
            proxy_connect_ports: Vec::new(),
            #[cfg(target_os = "linux")]
            proxy_connect_port_ranges: Vec::new(),
            #[cfg(target_os = "linux")]
            unix_socket_allowlist: &[],
            #[cfg(target_os = "linux")]
            linux_network_notify_mode: LinuxNetworkNotifyMode::ProxyOnly,
            #[cfg(target_os = "linux")]
            proc_comm_notify: false,
        };

        let result = validate_url("file:///etc/passwd", &config);
        assert!(result.is_err());
        assert!(result
            .as_ref()
            .err()
            .map(|e| e.contains("Only https://"))
            .unwrap_or(false));

        let result = validate_url("javascript:alert(1)", &config);
        assert!(result.is_err());
    }

    #[test]
    fn test_validate_url_localhost() {
        let backend = TestDenyBackend;
        let config_allow = SupervisorConfig {
            protected_roots: &[],
            approval_backend: &backend,
            session_id: "test",
            attach_initial_client: false,
            detach_sequence: None,
            open_url_origins: &[],
            open_url_allow_localhost: true,
            audit_recorder: None,
            network_audit_events: None,
            redaction_policy: &nono::ScrubPolicy::secure_default(),
            allow_launch_services_active: false,
            #[cfg(target_os = "linux")]
            proxy_port: 0,
            #[cfg(target_os = "linux")]
            proxy_bind_ports: Vec::new(),
            #[cfg(target_os = "linux")]
            proxy_bind_port_ranges: Vec::new(),
            #[cfg(target_os = "linux")]
            proxy_connect_ports: Vec::new(),
            #[cfg(target_os = "linux")]
            proxy_connect_port_ranges: Vec::new(),
            #[cfg(target_os = "linux")]
            unix_socket_allowlist: &[],
            #[cfg(target_os = "linux")]
            linux_network_notify_mode: LinuxNetworkNotifyMode::ProxyOnly,
            #[cfg(target_os = "linux")]
            proc_comm_notify: false,
        };
        let config_deny = SupervisorConfig {
            protected_roots: &[],
            approval_backend: &backend,
            session_id: "test",
            attach_initial_client: false,
            detach_sequence: None,
            open_url_origins: &[],
            open_url_allow_localhost: false,
            audit_recorder: None,
            network_audit_events: None,
            redaction_policy: &nono::ScrubPolicy::secure_default(),
            allow_launch_services_active: false,
            #[cfg(target_os = "linux")]
            proxy_port: 0,
            #[cfg(target_os = "linux")]
            proxy_bind_ports: Vec::new(),
            #[cfg(target_os = "linux")]
            proxy_bind_port_ranges: Vec::new(),
            #[cfg(target_os = "linux")]
            proxy_connect_ports: Vec::new(),
            #[cfg(target_os = "linux")]
            proxy_connect_port_ranges: Vec::new(),
            #[cfg(target_os = "linux")]
            unix_socket_allowlist: &[],
            #[cfg(target_os = "linux")]
            linux_network_notify_mode: LinuxNetworkNotifyMode::ProxyOnly,
            #[cfg(target_os = "linux")]
            proc_comm_notify: false,
        };

        // Localhost denied when not allowed
        let result = validate_url("http://localhost:8080/callback", &config_deny);
        assert!(result.is_err());
        assert!(result
            .as_ref()
            .err()
            .map(|e| e.contains("not allowed"))
            .unwrap_or(false));

        // Localhost allowed when configured
        let result = validate_url("http://localhost:8080/callback", &config_allow);
        assert!(
            result.is_ok(),
            "Expected localhost validation to pass: {result:?}"
        );
    }

    #[test]
    fn test_validate_url_max_length() {
        let backend = TestDenyBackend;
        let config = SupervisorConfig {
            protected_roots: &[],
            approval_backend: &backend,
            session_id: "test",
            attach_initial_client: false,
            detach_sequence: None,
            open_url_origins: &[],
            open_url_allow_localhost: false,
            audit_recorder: None,
            network_audit_events: None,
            redaction_policy: &nono::ScrubPolicy::secure_default(),
            allow_launch_services_active: false,
            #[cfg(target_os = "linux")]
            proxy_port: 0,
            #[cfg(target_os = "linux")]
            proxy_bind_ports: Vec::new(),
            #[cfg(target_os = "linux")]
            proxy_bind_port_ranges: Vec::new(),
            #[cfg(target_os = "linux")]
            proxy_connect_ports: Vec::new(),
            #[cfg(target_os = "linux")]
            proxy_connect_port_ranges: Vec::new(),
            #[cfg(target_os = "linux")]
            unix_socket_allowlist: &[],
            #[cfg(target_os = "linux")]
            linux_network_notify_mode: LinuxNetworkNotifyMode::ProxyOnly,
            #[cfg(target_os = "linux")]
            proc_comm_notify: false,
        };

        let long_url = format!("https://example.com/{}", "a".repeat(MAX_URL_LENGTH));
        let result = validate_url(&long_url, &config);
        assert!(result.is_err());
        assert!(result
            .as_ref()
            .err()
            .map(|e| e.contains("maximum length"))
            .unwrap_or(false));
    }

    #[test]
    fn test_shell_quote_simple_path() {
        assert_eq!(shell_quote("/usr/bin/nono"), "/usr/bin/nono");
    }

    #[test]
    fn test_shell_quote_path_with_spaces() {
        assert_eq!(shell_quote("/opt/my app/nono"), "'/opt/my app/nono'");
    }

    #[test]
    fn test_shell_quote_path_with_single_quote() {
        assert_eq!(shell_quote("/opt/it's/nono"), "'/opt/it'\\''s/nono'");
    }

    #[test]
    fn test_shell_quote_empty_string() {
        assert_eq!(shell_quote(""), "''");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn test_create_linux_browser_shim_installs_launcher_and_helper() {
        let exe = std::env::current_exe().expect("current_exe");
        let shim = create_linux_browser_shim(&exe, 42).expect("create shim");

        assert!(shim.launcher.exists(), "browser launcher should exist");
        assert_eq!(
            shim.launcher.parent(),
            Some(shim.dir.path()),
            "launcher should live inside shim dir"
        );

        let script = std::fs::read_to_string(&shim.launcher).expect("read shim");
        assert!(
            script.contains("nono-open-url-helper"),
            "launcher should reference the copied helper"
        );
        assert!(
            script.contains("NONO_SUPERVISOR_FD=42"),
            "launcher should export the supervisor fd only for helper execution"
        );
        assert!(
            script.contains("open-url-helper \"$@\""),
            "launcher should exec the copied helper"
        );
    }

    #[test]
    fn test_clear_close_on_exec_clears_flag() {
        use std::os::fd::AsRawFd;
        use std::os::unix::net::UnixStream;

        let (a, _b) = UnixStream::pair().expect("socketpair");
        let fd = a.as_raw_fd();

        let before = unsafe { libc::fcntl(fd, libc::F_GETFD) };
        assert!(before >= 0, "F_GETFD before failed");
        assert_ne!(before & libc::FD_CLOEXEC, 0, "fd should start CLOEXEC");

        clear_close_on_exec(fd).expect("clear cloexec");

        let after = unsafe { libc::fcntl(fd, libc::F_GETFD) };
        assert!(after >= 0, "F_GETFD after failed");
        assert_eq!(after & libc::FD_CLOEXEC, 0, "fd should not be CLOEXEC");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn test_create_open_shim_installs_helper_in_shim_dir() {
        let exe = std::env::current_exe().expect("current_exe");
        let shim = create_open_shim(&exe, 42).expect("create shim");

        assert!(shim.launcher.exists(), "open shim should exist");

        let script = std::fs::read_to_string(&shim.launcher).expect("read shim");
        assert!(
            script.contains("for arg in \"$@\"; do"),
            "shim should scan all arguments for a URL"
        );
        assert!(
            script.contains("nono-open-url-helper"),
            "shim should reference the copied helper"
        );
        assert!(
            script.contains("NONO_SUPERVISOR_FD=42"),
            "shim should export the supervisor fd only for helper execution"
        );
        assert!(
            script.contains("open-url-helper \"$url_arg\""),
            "shim should exec the copied helper"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn test_should_install_macos_open_shim_respects_launch_services_flag() {
        struct TestBackend;
        impl ApprovalBackend for TestBackend {
            fn request_capability(
                &self,
                _req: &nono::supervisor::CapabilityRequest,
            ) -> nono::Result<ApprovalDecision> {
                Ok(ApprovalDecision::Denied {
                    reason: "test".to_string(),
                })
            }
            fn backend_name(&self) -> &str {
                "test"
            }
        }

        let backend = TestBackend;
        let config = SupervisorConfig {
            protected_roots: &[],
            approval_backend: &backend,
            session_id: "test",
            attach_initial_client: false,
            detach_sequence: None,
            open_url_origins: &[],
            open_url_allow_localhost: false,
            audit_recorder: None,
            network_audit_events: None,
            redaction_policy: &nono::ScrubPolicy::secure_default(),
            allow_launch_services_active: true,
            #[cfg(target_os = "linux")]
            proxy_port: 0,
            #[cfg(target_os = "linux")]
            proxy_bind_ports: Vec::new(),
            #[cfg(target_os = "linux")]
            proxy_bind_port_ranges: Vec::new(),
            #[cfg(target_os = "linux")]
            proxy_connect_ports: Vec::new(),
            #[cfg(target_os = "linux")]
            proxy_connect_port_ranges: Vec::new(),
            #[cfg(target_os = "linux")]
            unix_socket_allowlist: &[],
            #[cfg(target_os = "linux")]
            linux_network_notify_mode: LinuxNetworkNotifyMode::ProxyOnly,
            #[cfg(target_os = "linux")]
            proc_comm_notify: false,
        };

        assert!(
            !should_install_macos_open_shim(Some(&config)),
            "launch services sessions should skip the macOS open shim"
        );
        assert!(
            !should_install_macos_open_shim(None),
            "without supervisor config, the helper should not install the macOS open shim"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn test_open_shim_drop_cleans_up_directory() {
        // create_open_shim copies its `nono_exe` arg into the shim dir. Pass a tiny
        // stand-in file rather than current_exe(): copying the multi-hundred-MB debug
        // TEST binary is a flaky failure point under CI load/disk, and this test only
        // exercises shim-dir creation + cleanup-on-drop (the helper is never executed
        // here), so a small dummy file is sufficient and deterministic.
        let fake_exe = tempfile::Builder::new()
            .prefix("nono-fake-exe-")
            .tempfile()
            .expect("create fake exe");
        std::fs::write(fake_exe.path(), b"#!/bin/sh\nexit 0\n").expect("write fake exe");
        let shim = create_open_shim(fake_exe.path(), 42).expect("create shim");
        let dir = shim.dir.path().to_path_buf();

        assert!(dir.exists(), "shim dir should exist before drop");
        drop(shim);
        assert!(!dir.exists(), "shim dir should be removed on drop");
    }

    // ── CR-01 regression guard: af_unix_send_filter_action gate logic ───────
    //
    // These tests assert the gate logic for the send-family seccomp filter
    // selection. They do NOT require Linux kernel execution — they test the
    // pure decision function used by both child and parent. Regression
    // prevention for the CR-01 over-blocking bug where `!is_pathname()` was
    // used instead of `is_pathname() && !has_grants`, causing the static-EPERM
    // filter to install in the default Off mode and break UDP/DNS in supervised
    // runs.
    #[cfg(target_os = "linux")]
    mod af_unix_send_filter_action_tests {
        use super::super::{af_unix_send_filter_action, AfUnixSendFilterAction};
        use crate::profile::LinuxAfUnixMediation;

        // CR-01 regression guard: Off mode must NEVER install a filter.
        // This is the exact scenario that was broken: default supervised runs
        // (no proxy, no pathname mediation) were installing the static-EPERM
        // filter and blocking all UDP sends.
        #[test]
        fn off_mode_no_proxy_no_grants_installs_nothing() {
            assert_eq!(
                af_unix_send_filter_action(false, LinuxAfUnixMediation::Off, false),
                AfUnixSendFilterAction::NoFilter,
                "Off mode with no grants must install nothing (CR-01 regression guard)"
            );
        }

        // Off mode with grants present should also install nothing.
        // Grants are ignored when mediation is Off — Off means "no AF_UNIX filter".
        #[test]
        fn off_mode_no_proxy_with_grants_installs_nothing() {
            assert_eq!(
                af_unix_send_filter_action(false, LinuxAfUnixMediation::Off, true),
                AfUnixSendFilterAction::NoFilter,
                "Off mode with grants must still install nothing"
            );
        }

        // Pathname mode with grants → USER_NOTIF filter (notify fd exchanged).
        #[test]
        fn pathname_mode_with_grants_installs_user_notif() {
            assert_eq!(
                af_unix_send_filter_action(false, LinuxAfUnixMediation::Pathname, true),
                AfUnixSendFilterAction::UserNotify,
                "Pathname + grants must use USER_NOTIF filter"
            );
        }

        // Pathname mode with no grants → static EPERM filter (no notify fd).
        // This is the D-01 no-grant path: closes the SOCK_DGRAM bypass.
        #[test]
        fn pathname_mode_no_grants_installs_static_eperm() {
            assert_eq!(
                af_unix_send_filter_action(false, LinuxAfUnixMediation::Pathname, false),
                AfUnixSendFilterAction::StaticEperm,
                "Pathname + no grants must use static-EPERM filter (no notify fd)"
            );
        }

        // Proxy fallback → always USER_NOTIF, regardless of mediation or grants.
        #[test]
        fn proxy_fallback_always_user_notif() {
            assert_eq!(
                af_unix_send_filter_action(true, LinuxAfUnixMediation::Off, false),
                AfUnixSendFilterAction::UserNotify,
                "Proxy fallback must always use USER_NOTIF (Off, no grants)"
            );
            assert_eq!(
                af_unix_send_filter_action(true, LinuxAfUnixMediation::Pathname, false),
                AfUnixSendFilterAction::UserNotify,
                "Proxy fallback must always use USER_NOTIF (Pathname, no grants)"
            );
            assert_eq!(
                af_unix_send_filter_action(true, LinuxAfUnixMediation::Pathname, true),
                AfUnixSendFilterAction::UserNotify,
                "Proxy fallback must always use USER_NOTIF (Pathname, with grants)"
            );
            assert_eq!(
                af_unix_send_filter_action(true, LinuxAfUnixMediation::Off, true),
                AfUnixSendFilterAction::UserNotify,
                "Proxy fallback must always use USER_NOTIF (Off, with grants)"
            );
        }

        // Exhaustive table-driven coverage: all (proxy, mediation, grants) triples.
        // Ensures no unintended action for any combination.
        #[test]
        fn exhaustive_gate_table() {
            let cases: &[(bool, LinuxAfUnixMediation, bool, AfUnixSendFilterAction)] = &[
                // (proxy_fallback, mediation, has_grants, expected)
                (
                    false,
                    LinuxAfUnixMediation::Off,
                    false,
                    AfUnixSendFilterAction::NoFilter,
                ),
                (
                    false,
                    LinuxAfUnixMediation::Off,
                    true,
                    AfUnixSendFilterAction::NoFilter,
                ),
                (
                    false,
                    LinuxAfUnixMediation::Pathname,
                    false,
                    AfUnixSendFilterAction::StaticEperm,
                ),
                (
                    false,
                    LinuxAfUnixMediation::Pathname,
                    true,
                    AfUnixSendFilterAction::UserNotify,
                ),
                (
                    true,
                    LinuxAfUnixMediation::Off,
                    false,
                    AfUnixSendFilterAction::UserNotify,
                ),
                (
                    true,
                    LinuxAfUnixMediation::Off,
                    true,
                    AfUnixSendFilterAction::UserNotify,
                ),
                (
                    true,
                    LinuxAfUnixMediation::Pathname,
                    false,
                    AfUnixSendFilterAction::UserNotify,
                ),
                (
                    true,
                    LinuxAfUnixMediation::Pathname,
                    true,
                    AfUnixSendFilterAction::UserNotify,
                ),
            ];
            for (proxy, med, grants, expected) in cases {
                assert_eq!(
                    af_unix_send_filter_action(*proxy, *med, *grants),
                    *expected,
                    "gate mismatch: proxy={proxy} mediation={med:?} has_grants={grants}"
                );
            }
        }
    }
}
