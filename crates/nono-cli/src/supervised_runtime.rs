use crate::audit_attestation::{prepare_audit_signer, AuditSigner};
use crate::audit_integrity::AuditRecorder;
#[cfg(not(target_os = "windows"))]
use crate::launch_runtime::ProxyLaunchOptions;
use crate::launch_runtime::{
    NetworkIntent, ResourceLimits, RollbackLaunchOptions, SessionLaunchOptions, TrustLaunchOptions,
};
#[cfg(not(target_os = "windows"))]
use crate::protected_paths;
use crate::rollback_runtime::{
    create_audit_state, finalize_supervised_exit, initialize_audit_snapshots,
    initialize_rollback_state, warn_if_rollback_flags_ignored, AuditState, FinalizeFailures,
    RollbackExitContext,
};
use crate::{
    exec_strategy, output, pty_proxy, session, terminal_approval, trust_intercept,
    DETACHED_SESSION_ID_ENV,
};
use nono::{CapabilitySet, Result};
use std::io::Write;
use std::sync::Mutex;

/// Exit code reported when session finalization (audit record or rollback
/// snapshot) fails after the child exited 0.
///
/// 74 is sysexits `EX_IOERR`. It deliberately avoids nono's own exits
/// (0/1/2), 126 (exec failure), 128+N (signals), the fork's helper binaries
/// (1/2/3/4/42), the Windows timeout status 0x102 (258) and negative or large
/// NTSTATUS-style values.
pub(crate) const FINALIZATION_FAILURE_EXIT_CODE: i32 = 74;

/// Map the child's exit code to the code nono reports when finalization failed.
///
/// The finalization code replaces the reported code ONLY when the child
/// exited 0; a non-zero child code always wins.
#[must_use]
pub(crate) const fn exit_code_after_finalization_failure(child_exit_code: i32) -> i32 {
    if child_exit_code == 0 {
        FINALIZATION_FAILURE_EXIT_CODE
    } else {
        child_exit_code
    }
}

/// Run `finalize`; on failure print one loud line per failed step to `w`
/// (never gated on `--silent`) and return the code nono must report.
///
/// Each line is labelled by its [`FinalizeStage`], so only audit failures say
/// "session unrecorded" and a rollback snapshot failure says so explicitly
/// (WR-02). The exit-code rule is the same for every stage: a failed
/// finalization never lets a child exit of 0 be reported as success.
pub(crate) fn finalize_with_reported_exit(
    child_exit: i32,
    w: &mut dyn Write,
    finalize: impl FnOnce() -> std::result::Result<(), FinalizeFailures>,
) -> i32 {
    match finalize() {
        Ok(()) => child_exit,
        Err(failures) => {
            let reported = exit_code_after_finalization_failure(child_exit);
            for failure in &failures {
                output::print_session_finalization_failure(
                    w,
                    failure.stage.label(),
                    &failure.error,
                    child_exit,
                    reported,
                );
            }
            reported
        }
    }
}

/// Shared finalization wrapper for the Unix and Windows supervised paths.
///
/// Both exec strategies go through this one function so the exit-code rule
/// cannot drift between platforms.
pub(crate) fn finalize_reporting_exit_code(ctx: RollbackExitContext<'_>) -> i32 {
    finalize_reporting_exit_code_to(ctx, &mut std::io::stderr())
}

fn finalize_reporting_exit_code_to(ctx: RollbackExitContext<'_>, w: &mut dyn Write) -> i32 {
    let child = ctx.exit_code;
    finalize_with_reported_exit(child, w, || finalize_supervised_exit(ctx))
}

/// Preserve the child's exit code when the run-time profile save prompt fails.
#[cfg(not(target_os = "windows"))]
pub(crate) fn preserve_child_exit_after_profile_save(
    result: Result<()>,
    child_exit: i32,
    w: &mut dyn Write,
) -> i32 {
    if let Err(err) = result {
        output::print_profile_save_failure(w, &err);
    }
    child_exit
}

struct SessionRuntimeState {
    started: String,
    short_session_id: String,
    session_guard: Option<session::SessionGuard>,
    pty_pair: Option<pty_proxy::PtyPair>,
}

pub(crate) struct SupervisedRuntimeContext<'a> {
    pub(crate) config: &'a exec_strategy::ExecConfig<'a>,
    pub(crate) caps: &'a CapabilitySet,
    pub(crate) command: &'a [String],
    pub(crate) capability_elevation: bool,
    pub(crate) session: &'a SessionLaunchOptions,
    pub(crate) rollback: &'a RollbackLaunchOptions,
    pub(crate) trust: &'a TrustLaunchOptions,
    /// Upstream 72bcfd66: changed from &'a ProxyLaunchOptions to &'a NetworkIntent.
    pub(crate) network: &'a NetworkIntent,
    pub(crate) proxy_handle: Option<&'a nono_proxy::server::ProxyHandle>,
    /// AUD-03 SHA-256 portion (upstream 02ee0bd1): canonical path + SHA-256
    /// of the launched binary, computed in `execution_runtime` before
    /// sandbox apply. `None` for Direct/Monitor strategies.
    pub(crate) executable_identity: Option<&'a nono::undo::ExecutableIdentity>,
    pub(crate) audit_signer: Option<&'a AuditSigner>,
    pub(crate) redaction_policy: &'a nono::ScrubPolicy,
    pub(crate) silent: bool,
    /// Resource limits (CPU / memory / timeout / process-count) populated from
    /// `ExecutionFlags.resource_limits`. On Windows, consumed via
    /// `apply_resource_limits` (Job Objects, Plan 16-01). On Unix, enforced
    /// via cgroup v2 on Linux and setrlimit on macOS (Phase 25-01); passed
    /// directly into `execute_supervised` as kernel-level enforcement parameters.
    pub(crate) resource_limits: &'a ResourceLimits,
    /// Plan 18.1-03 G-06: the loaded profile (if any) that resolves the
    /// per-handle-type AIPC allowlist widening. `None` means no profile →
    /// the Windows supervisor uses the hard-coded D-05 defaults only. This
    /// enables `nono run --profile <widened>` to actually consume the
    /// widened `capabilities.aipc` allowlist end-to-end at request-dispatch
    /// time. Unused on non-Windows per D-21 (kept non-cfg-gated so the
    /// cross-platform caller `execution_runtime.rs` does not need a
    /// conditional struct-literal).
    pub(crate) loaded_profile: Option<&'a crate::profile::Profile>,
}

fn build_supervisor_session_id(audit_state: Option<&AuditState>) -> String {
    audit_state
        .map(|state| state.session_id.clone())
        .unwrap_or_else(|| {
            format!(
                "supervised-{}-{}",
                std::process::id(),
                chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
            )
        })
}

fn create_trust_interceptor(
    trust: &TrustLaunchOptions,
) -> Option<trust_intercept::TrustInterceptor> {
    if !trust.interception_active {
        return None;
    }

    match trust.policy.clone() {
        Some(policy) => {
            match trust_intercept::TrustInterceptor::new(policy, trust.scan_root.clone()) {
                Ok(interceptor) => Some(interceptor),
                Err(e) => {
                    tracing::warn!("Trust interceptor pattern compilation failed: {e}");
                    eprintln!(
                        "  WARNING: Runtime instruction file verification disabled (pattern error: {e})"
                    );
                    None
                }
            }
        }
        None => None,
    }
}

/// Determine whether the supervised session should allocate a ConPTY/PTY pair.
///
/// Non-Windows: allocate when detached-start is requested (so the supervisor owns
/// a PTY the child writes into for `nono attach`) or when the caller asked for an
/// interactive PTY (`nono shell`).
///
/// Windows: allocate only for interactive sessions (`nono shell`). Detached supervisors
/// on Windows must not allocate a `PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE` because combining
/// it with `DETACHED_PROCESS` causes console-application grandchildren to exit with
/// `STATUS_DLL_INIT_FAILED (0xC0000142)`. See `.planning/debug/resolved/windows-supervised-exec-cascade.md`.
///
/// Windows + Low-IL broker opt-in (`prefers_low_il_broker`, from
/// `profile.windows_low_il_broker`): do NOT allocate a ConPTY even for an
/// interactive shell. Debug session `nono-shell-claude-hang` (G1, confirmed
/// 2026-05-28) proved that under the Low-IL broker the ConPTY is never attached
/// to any process (the `BrokerLaunch` PTY arm sets neither
/// `PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE` nor `STARTF_USESTDHANDLES`), so the
/// Low-IL PowerShell and its grandchildren attach to nono.exe's REAL console
/// served by a Medium-IL conhost. Every fresh Low-IL grandchild (`claude`,
/// `cmd /c echo`, `node`) then HANGS in cross-IL console-client registration.
/// Skipping PTY allocation routes the whole Low-IL tree through pipe stdio
/// (`WindowsTokenArm::BrokerLaunchNoPty` + broker `--no-pty`
/// `STARTF_USESTDHANDLES`), the PROVEN-WORKING `nono run` no-PTY wiring:
/// grandchildren inherit PIPE std handles → no console-subsystem registration
/// → no cross-IL conhost barrier. Operator-accepted cost: loss of raw-mode TUI
/// (claude renders degraded / non-TUI under `nono shell` on Windows). The
/// Low-IL NO_WRITE_UP token shape is UNCHANGED — only the stdio binding differs
/// (same security analysis as Phase 51 T-51B-02).
fn should_allocate_pty(session: &SessionLaunchOptions, prefers_low_il_broker: bool) -> bool {
    if cfg!(target_os = "windows") {
        // Low-IL broker opt-in: pipe stdio for the whole tree, no ConPTY.
        session.interactive_pty && !prefers_low_il_broker
    } else {
        session.detached_start || session.interactive_pty
    }
}

fn create_session_runtime_state(
    command: &[String],
    caps: &CapabilitySet,
    session: &SessionLaunchOptions,
    audit_state: Option<&AuditState>,
    resource_limits: &crate::launch_runtime::ResourceLimits,
    redaction_policy: &nono::ScrubPolicy,
    prefers_low_il_broker: bool,
) -> Result<SessionRuntimeState> {
    let started = chrono::Local::now().to_rfc3339();
    let short_session_id = std::env::var(DETACHED_SESSION_ID_ENV)
        .ok()
        .filter(|id| !id.is_empty())
        .unwrap_or_else(session::generate_session_id);
    let session_record = session::SessionRecord {
        session_id: short_session_id.clone(),
        name: Some(
            session
                .session_name
                .clone()
                .unwrap_or_else(session::generate_random_name),
        ),
        supervisor_pid: std::process::id(),
        child_pid: 0,
        started: started.clone(),
        started_epoch: session::current_process_start_epoch(),
        status: session::SessionStatus::Running,
        attachment: if session.detached_start {
            session::SessionAttachment::Detached
        } else {
            session::SessionAttachment::Attached
        },
        exit_code: None,
        command: nono::scrub_argv_with_policy(command, redaction_policy),
        profile: session.profile_name.clone(),
        workdir: std::env::current_dir().unwrap_or_default(),
        network: match caps.network_mode() {
            nono::NetworkMode::Blocked => "blocked".to_string(),
            nono::NetworkMode::AllowAll => "allowed".to_string(),
            nono::NetworkMode::ProxyOnly { port, .. } => format!("proxy (localhost:{port})"),
        },
        job_object_name: if cfg!(target_os = "windows") {
            Some(format!(r"Local\nono-session-{}", short_session_id))
        } else {
            None
        },
        rollback_session: audit_state.map(|state| state.session_id.clone()),
        limits: session::ResourceLimitsRecord::from_resource_limits(resource_limits),
    };
    let session_guard = Some(session::SessionGuard::new(session_record)?);
    let pty_pair = if should_allocate_pty(session, prefers_low_il_broker) {
        Some(pty_proxy::open_pty()?)
    } else {
        None
    };

    Ok(SessionRuntimeState {
        started,
        short_session_id,
        session_guard,
        pty_pair,
    })
}

pub(crate) fn execute_supervised_runtime(ctx: SupervisedRuntimeContext<'_>) -> Result<i32> {
    let SupervisedRuntimeContext {
        config,
        caps,
        command,
        capability_elevation,
        session,
        rollback,
        trust,
        network,
        proxy_handle,
        executable_identity,
        audit_signer: _audit_signer_ctx,
        redaction_policy,
        silent,
        resource_limits,
        loaded_profile,
    } = ctx;
    // audit_signer is computed locally from rollback.audit_sign_key (fork pattern).
    // _audit_signer_ctx from ctx is reserved for future API surface alignment.
    let _ = _audit_signer_ctx;
    // capability_elevation only feeds the Windows supervisor support computation.
    #[cfg(not(target_os = "windows"))]
    let _ = capability_elevation;

    // Debug session `nono-shell-claude-hang` (Option D′): the Low-IL broker
    // opt-in (`profile.windows_low_il_broker`, threaded through
    // `config.prefers_low_il_broker`) suppresses ConPTY allocation on Windows so
    // an interactive `nono shell` routes the whole Low-IL tree through pipe stdio.
    // Consumed below by `create_session_runtime_state` (the PTY-allocation gate)
    // and the Windows `SupervisorConfig.interactive_shell` selection (the
    // supervisor then splits PTY vs pipe on `self.pty.is_some()`). The `prefers_low_il_broker` field exists only on the Windows
    // `ExecConfig`, so the read is `cfg`-gated; on non-Windows it is always
    // `false` (the field — and the whole Low-IL broker concept — does not exist
    // there). The non-Windows `create_session_runtime_state` still receives the
    // value but its `cfg!(target_os = "windows")` branch never reads it.
    #[cfg(target_os = "windows")]
    let prefers_low_il_broker = config.prefers_low_il_broker;
    #[cfg(not(target_os = "windows"))]
    let prefers_low_il_broker = false;
    #[cfg(not(target_os = "windows"))]
    let _ = &prefers_low_il_broker;

    // Plan 18.1-03 G-06 wiring: UNION the hard-coded D-05 defaults with the
    // loaded profile's `capabilities.aipc` widening. No profile → pure
    // default (byte-identical to pre-fix behavior). `?` propagates
    // `NonoError::ProfileParse` if an unknown widening token reaches
    // runtime re-validation (should be prevented by
    // `validate_profile_aipc_tokens` at parse time — belt-and-braces
    // idempotent revalidation). The result is cheap to clone and is
    // consumed by the Windows `SupervisorConfig` literal below.
    let aipc_allowlist = match loaded_profile {
        Some(profile) => profile.resolve_aipc_allowlist()?,
        None => crate::profile::AipcResolvedAllowlist::default(),
    };
    // Silence unused warning on non-Windows where the field is not consumed
    // yet (D-21 Windows-only). The resolution call above still runs for its
    // `?` validation side-effect — cheap and consistent across platforms.
    #[cfg(not(target_os = "windows"))]
    let _ = &aipc_allowlist;

    // Resource limits are now kernel-enforced on Linux (cgroup v2) and macOS
    // (setrlimit). The old "not enforced on linux/macos" warnings were removed
    // in Phase 25 Plan 01; enforcement is wired via apply_resource_limits_unix
    // inside execute_supervised. On Windows, apply_resource_limits inside
    // spawn_windows_child applies the kernel limits.

    output::print_applying_sandbox(silent);

    let audit_state = create_audit_state(
        rollback.requested,
        rollback.disabled,
        rollback.audit_disabled,
        rollback.destination.as_ref(),
    )?;
    warn_if_rollback_flags_ignored(rollback, silent);

    // Plan 22-05a Decision 5 minimal scope: instantiate the audit-integrity
    // recorder when --audit-integrity is set and an audit session was created.
    // The recorder lives for the lifetime of the supervised execution; its
    // session_started event is emitted here, the session_ended event +
    // finalize() are triggered in `finalize_supervised_exit` (called from
    // exec_strategy). Capability-decision and URL-open hooks are deferred to
    // follow-up cherry-picks (4ec61c29..9db06336). Mutex follows upstream
    // 4f9552ec to permit future concurrent emissions from the supervisor IPC
    // dispatcher without revisiting the ownership shape.
    // Phase 23 D-01: promote `Mutex<AuditRecorder>` to
    // `Arc<Mutex<AuditRecorder>>` so the recorder can cross the Windows
    // capability-pipe thread boundary (per 23-PATTERNS.md § 3b).
    // Cross-platform consumers see only the additional `Arc` wrapper
    // (D-21 invariance preserved).
    // Upstream 6472011: use new_with_policy to attach the redaction_policy
    // to the recorder for argv scrubbing before event persistence.
    let audit_recorder = if rollback.audit_integrity {
        audit_state
            .as_ref()
            .map(|state| {
                AuditRecorder::new_with_policy(state.session_dir.clone(), redaction_policy.clone())
                    .map(|r| std::sync::Arc::new(Mutex::new(r)))
            })
            .transpose()?
    } else {
        None
    };
    #[cfg(not(target_os = "windows"))]
    let supervisor_network_audit_events = audit_state
        .as_ref()
        .map(|_| std::sync::Mutex::new(Vec::<nono::undo::NetworkAuditEvent>::new()));

    // Plan 22-05a Task 7 (upstream 6ecade2e): when --audit-sign-key is set,
    // resolve the URI through the keystore (fail-closed if missing) and
    // hand the signer to `finalize_supervised_exit` via RollbackExitContext.
    let audit_signer: Option<crate::audit_attestation::AuditSigner> =
        match rollback.audit_sign_key.as_deref() {
            Some(key_ref) if rollback.audit_integrity => prepare_audit_signer(Some(key_ref))?,
            _ => None,
        };
    let (rollback_state, rollback_status) =
        initialize_rollback_state(rollback, caps, audit_state.as_ref(), silent)?;

    // Upstream 4ec61c29: when rollback is not active but audit is, compute
    // a pre-execution merkle root so the audit trail has a cryptographic
    // commitment to filesystem state. The captured state is finalized via
    // `compute_merkle_root()` at session end inside `finalize_supervised_exit`.
    // Note: fork's `initialize_rollback_state` returns `(Option<state>, RollbackStatus)`
    // (vs upstream's `Option<state>`), so the gating uses `rollback_state.is_none()`
    // on the tuple's first element.
    let audit_snapshot_state = if rollback_state.is_none() {
        match audit_state.as_ref() {
            Some(state) => initialize_audit_snapshots(caps, state)?,
            None => None,
        }
    } else {
        None
    };

    // Shared Arc so both the synchronous Unix path (takes &dyn) and the
    // Windows capability pipe server thread (takes Arc<dyn +Send+Sync>)
    // can use the same backend instance. Plan 11-02 wires this on Windows.
    let approval_backend: std::sync::Arc<terminal_approval::TerminalApproval> =
        std::sync::Arc::new(terminal_approval::TerminalApproval);
    let supervisor_session_id = build_supervisor_session_id(audit_state.as_ref());
    // Upstream 72bcfd66: extract ProxyLaunchOptions from NetworkIntent once,
    // then use proxy_opts for field access throughout (replaces direct proxy.* access).
    #[cfg(not(target_os = "windows"))]
    let proxy_opts: Option<&ProxyLaunchOptions> = network.proxy_options();
    #[cfg(not(target_os = "windows"))]
    let protected_roots = protected_paths::ProtectedRoots::from_defaults()?;
    #[cfg(target_os = "linux")]
    let proxy_ports = proxy_port_lists(caps);
    #[cfg(not(target_os = "windows"))]
    let supervisor_cfg = exec_strategy::SupervisorConfig {
        protected_roots: protected_roots.as_paths(),
        approval_backend: approval_backend.as_ref(),
        session_id: &supervisor_session_id,
        attach_initial_client: !session.detached_start,
        detach_sequence: session.detach_sequence.as_deref(),
        open_url_origins: proxy_opts
            .map(|p| p.open_url_origins.as_slice())
            .unwrap_or(&[]),
        open_url_allow_localhost: proxy_opts
            .map(|p| p.open_url_allow_localhost)
            .unwrap_or(false),
        audit_recorder: audit_recorder.as_deref(),
        network_audit_events: supervisor_network_audit_events.as_ref(),
        redaction_policy,
        allow_launch_services_active: proxy_opts
            .map(|p| p.allow_launch_services_active)
            .unwrap_or(false),
        #[cfg(target_os = "linux")]
        proxy_port: match caps.network_mode() {
            nono::NetworkMode::ProxyOnly { port, .. } => *port,
            _ => 0,
        },
        #[cfg(target_os = "linux")]
        proxy_bind_ports: proxy_ports.bind_ports,
        #[cfg(target_os = "linux")]
        proxy_bind_port_ranges: proxy_ports.bind_ranges,
        #[cfg(target_os = "linux")]
        proxy_connect_ports: proxy_ports.connect_ports,
        #[cfg(target_os = "linux")]
        proxy_connect_port_ranges: proxy_ports.connect_ranges,
        #[cfg(target_os = "linux")]
        unix_socket_allowlist: caps.unix_socket_capabilities(),
        #[cfg(target_os = "linux")]
        linux_network_notify_mode: if config.seccomp_proxy_fallback {
            exec_strategy::LinuxNetworkNotifyMode::ProxyOnly
        } else {
            exec_strategy::LinuxNetworkNotifyMode::AfUnixOnly
        },
        #[cfg(target_os = "linux")]
        proc_comm_notify: config.proc_comm_notify,
    };
    #[cfg(target_os = "windows")]
    let supervisor_cfg = exec_strategy::SupervisorConfig {
        session_id: &supervisor_session_id,
        requested_features: nono::Sandbox::windows_supervisor_support(
            nono::WindowsSupervisorContext {
                rollback_snapshots: rollback.requested && !rollback.disabled,
                proxy_filtering: network.is_proxy_active(),
                runtime_capability_expansion: capability_elevation,
                runtime_trust_interception: trust.interception_active,
            },
        )
        .requested_feature_labels(),
        support: nono::Sandbox::windows_supervisor_support(nono::WindowsSupervisorContext {
            rollback_snapshots: rollback.requested && !rollback.disabled,
            proxy_filtering: network.is_proxy_active(),
            runtime_capability_expansion: capability_elevation,
            runtime_trust_interception: trust.interception_active,
        }),
        // Plan 11-02: the Windows `SupervisorConfig.approval_backend` is an
        // owned `Arc<dyn ApprovalBackend + Send + Sync>` that the capability
        // pipe server thread clones into itself. `TerminalApproval` on
        // Windows now opens `\\.\CONIN$` (plan 11-02 Task 1) and
        // fail-secure denies when no console is attached.
        approval_backend: approval_backend.clone()
            as std::sync::Arc<dyn nono::ApprovalBackend + Send + Sync>,
        // `interactive_shell` stays true for any foreground `nono shell`
        // (PTY or pipe). The supervisor's `start_streaming` then splits on
        // whether a ConPTY was actually allocated:
        //   * PTY present  → `start_interactive_terminal_io` (classic ConPTY relay).
        //   * PTY absent   → `start_interactive_pipe_io` (Option D′ pipe relay:
        //                     stdout echo + foreground stdin pump + data pipe).
        // Debug session `nono-shell-claude-hang` (Option D′): under the Low-IL
        // broker opt-in `should_allocate_pty` returns false even for an
        // interactive shell, so the no-PTY branch services the
        // `BrokerLaunchNoPty` anonymous-pipe stdio. Keeping `interactive_shell`
        // true (rather than clearing it) means the foreground stdin pump still
        // runs so the sandboxed REPL is interactive. `prefers_low_il_broker` is
        // read above only to gate PTY allocation; it does not feed this flag.
        interactive_shell: session.interactive_pty && !session.detached_start,
        session_token: config.session_token.as_deref(),
        cap_pipe_rendezvous_path: config.cap_pipe_rendezvous_path.as_deref(),
        // Debug session `supervisor-pipe-access-denied`: thread the same
        // per-session restricting SID that `launch.rs` feeds into
        // `CreateRestrictedToken(..., WRITE_RESTRICTED, ..., &session_sid, ...)`
        // through to the capability pipe server's DACL so the child's
        // second-pass access check succeeds.
        session_sid: config.session_sid.clone(),
        // Debug session `appcontainer-cap-pipe-unreachable` FIX 2: thread the
        // per-run AppContainer package SID through to the capability pipe
        // server so the pipe DACL and rendezvous-file read grant admit the
        // AppContainer child's principal.
        package_sid: config.package_sid.clone(),
        // Phase 18.1 Plan 18.1-03 G-06: live profile-resolved allowlist.
        // UNION of hard-coded D-05 defaults with the loaded profile's
        // `capabilities.aipc` widening (via `Profile::resolve_aipc_allowlist`).
        // `None` profile → pure defaults (byte-identical pre-fix behavior).
        // The dispatcher's per-kind helpers consult this at mask / role /
        // direction validation time. End-to-end wiring closes G-06 and
        // resolves Plan 18-03 Deferred Issue #1.
        aipc_allowlist: aipc_allowlist.clone(),
    };

    let trust_interceptor = create_trust_interceptor(trust);
    let session_runtime = create_session_runtime_state(
        command,
        caps,
        session,
        audit_state.as_ref(),
        resource_limits,
        redaction_policy,
        prefers_low_il_broker,
    )?;
    let SessionRuntimeState {
        started,
        short_session_id,
        mut session_guard,
        pty_pair,
    } = session_runtime;

    // Plan 22-05a Decision 5 minimal scope: emit the session_started event
    // before handing off to `execute_supervised`. The matching session_ended
    // event is emitted from `finalize_supervised_exit` once the child has
    // exited (see `RollbackExitContext.audit_recorder`).
    if let Some(recorder_mutex) = audit_recorder.as_ref() {
        let mut recorder = recorder_mutex
            .lock()
            .map_err(|_| nono::NonoError::Snapshot("Audit recorder lock poisoned".to_string()))?;
        recorder.record_session_started(started.clone(), command.to_vec())?;
    }

    let exit_code = {
        let mut on_fork = |child_pid: u32| {
            if let Some(ref mut guard) = session_guard {
                guard.set_child_pid(child_pid);
            }
        };
        #[cfg(not(target_os = "windows"))]
        {
            exec_strategy::execute_supervised(
                config,
                Some(&supervisor_cfg),
                trust_interceptor,
                Some(&mut on_fork),
                pty_pair,
                Some(&short_session_id),
                audit_state,
                rollback_state,
                rollback_status,
                audit_recorder.as_ref(),
                audit_snapshot_state,
                executable_identity.cloned(),
                audit_signer.as_ref(),
                proxy_handle,
                command,
                &started,
                silent,
                rollback.prompt_disabled,
                // Phase 25-01: kernel-level resource enforcement (Linux cgroup v2, macOS setrlimit).
                #[cfg(any(target_os = "linux", target_os = "macos"))]
                resource_limits,
                #[cfg(any(target_os = "linux", target_os = "macos"))]
                &short_session_id,
            )?
        }
        #[cfg(target_os = "windows")]
        {
            exec_strategy::execute_supervised(
                config,
                Some(&supervisor_cfg),
                trust_interceptor,
                Some(&mut on_fork),
                pty_pair,
                Some(&short_session_id),
                audit_state,
                rollback_state,
                rollback_status,
                audit_recorder.as_ref(),
                audit_snapshot_state,
                executable_identity.cloned(),
                audit_signer.as_ref(),
                proxy_handle,
                command,
                &started,
                silent,
                rollback.prompt_disabled,
                resource_limits,
            )?
        }
    };
    if let Some(ref mut guard) = session_guard {
        guard.set_exited(exit_code);
    }
    // Note: fork delegates `finalize_supervised_exit` to `execute_supervised`
    // (it's called from inside exec_strategy.rs / exec_strategy_windows/mod.rs
    // where the `audit_snapshot_state` is threaded via RollbackExitContext).
    // Upstream a0222be2 placed the finalize call here; in the fork the
    // audit_snapshot_state is forwarded through `execute_supervised` instead.

    Ok(exit_code)
}

/// The four seccomp ProxyOnly port lists derived from a [`CapabilitySet`].
#[cfg(target_os = "linux")]
#[derive(Debug, PartialEq, Eq)]
struct ProxyPortLists {
    bind_ports: Vec<u16>,
    bind_ranges: Vec<(u16, u16)>,
    connect_ports: Vec<u16>,
    connect_ranges: Vec<(u16, u16)>,
}

/// Map a [`CapabilitySet`] to the seccomp ProxyOnly bind/connect port lists.
#[cfg(target_os = "linux")]
fn proxy_port_lists(caps: &CapabilitySet) -> ProxyPortLists {
    let mut bind_ports = match caps.network_mode() {
        nono::NetworkMode::ProxyOnly { bind_ports, .. } => bind_ports.clone(),
        _ => Vec::new(),
    };
    // D-21: a discrete --open-port must also be bindable. Order-stable union.
    for &p in caps.localhost_ports() {
        if !bind_ports.contains(&p) {
            bind_ports.push(p);
        }
    }
    ProxyPortLists {
        bind_ports,
        bind_ranges: caps.localhost_port_ranges().to_vec(),
        connect_ports: caps.localhost_ports().to_vec(),
        connect_ranges: caps.localhost_port_ranges().to_vec(),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::rollback_runtime::{FinalizeError, FinalizeStage};
    use nono::NonoError;

    #[cfg(target_os = "linux")]
    #[test]
    fn proxy_port_lists_extend_bind_with_discrete_localhost_ports() {
        let caps = CapabilitySet::new()
            .proxy_only_with_bind(8080, vec![3000, 5432])
            .allow_localhost_port(5432)
            .allow_localhost_port(6379);
        let lists = proxy_port_lists(&caps);
        // Order-stable union, deduplicated.
        assert_eq!(lists.bind_ports, vec![3000, 5432, 6379]);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn proxy_port_lists_fill_connect_fields() {
        let caps = CapabilitySet::new()
            .proxy_only(8080)
            .allow_localhost_port(5432)
            .allow_localhost_port_range(7000, 7010)
            .unwrap();
        let lists = proxy_port_lists(&caps);
        assert_eq!(lists.connect_ports, vec![5432]);
        assert_eq!(lists.connect_ranges, vec![(7000, 7010)]);
        assert_eq!(lists.bind_ranges, vec![(7000, 7010)]);
    }

    fn audit_failure(msg: &str) -> FinalizeFailures {
        vec![FinalizeError::new(
            FinalizeStage::Audit,
            NonoError::Snapshot(msg.into()),
        )]
    }

    fn make_session(detached: bool, interactive: bool) -> SessionLaunchOptions {
        SessionLaunchOptions {
            detached_start: detached,
            interactive_pty: interactive,
            ..SessionLaunchOptions::default()
        }
    }

    #[test]
    fn interactive_sessions_always_allocate_pty() {
        // prefers_low_il_broker = false: classic ConPTY path (Unix + non-claude
        // Windows profiles).
        assert!(should_allocate_pty(&make_session(false, true), false));
        assert!(should_allocate_pty(&make_session(true, true), false));
    }

    #[test]
    fn non_detached_non_interactive_never_allocates_pty() {
        assert!(!should_allocate_pty(&make_session(false, false), false));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_detached_supervisor_does_not_allocate_pty() {
        // Detached + non-interactive on Windows must skip PTY allocation to avoid
        // PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE + DETACHED_PROCESS → 0xC0000142.
        assert!(!should_allocate_pty(&make_session(true, false), false));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_low_il_broker_interactive_skips_pty() {
        // Debug session `nono-shell-claude-hang` (Option D′): the Low-IL broker
        // opt-in suppresses ConPTY allocation even for an interactive `nono
        // shell`, so the whole Low-IL tree runs on pipe stdio
        // (`BrokerLaunchNoPty`) and grandchildren never hang in cross-IL
        // console-client registration with the Medium-IL conhost.
        assert!(!should_allocate_pty(&make_session(false, true), true));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_non_low_il_interactive_still_allocates_pty() {
        // Regression guard: non-opted-in Windows profiles keep the classic
        // ConPTY interactive path (no behavior change for them).
        assert!(should_allocate_pty(&make_session(false, true), false));
    }

    #[cfg(not(target_os = "windows"))]
    #[test]
    fn unix_detached_supervisor_allocates_pty() {
        // Unix supervisors still open a PTY in detached mode so attach-side clients
        // can read child output through the supervisor's PTY pair.
        assert!(should_allocate_pty(&make_session(true, false), false));
    }

    #[cfg(not(target_os = "windows"))]
    #[test]
    fn unix_ignores_prefers_low_il_broker() {
        // `prefers_low_il_broker` is Windows-only-meaningful; on Unix the PTY
        // decision is unchanged regardless of its value.
        assert!(should_allocate_pty(&make_session(false, true), true));
        assert!(should_allocate_pty(&make_session(true, false), true));
    }

    #[test]
    fn finalization_failure_downgrades_only_a_clean_exit() {
        assert_eq!(exit_code_after_finalization_failure(0), 74);
        assert_eq!(exit_code_after_finalization_failure(1), 1);
        assert_eq!(exit_code_after_finalization_failure(7), 7);
        assert_eq!(exit_code_after_finalization_failure(137), 137);
        assert_eq!(
            exit_code_after_finalization_failure(-1073741819),
            -1073741819
        );
        assert_eq!(exit_code_after_finalization_failure(258), 258);
    }

    #[test]
    fn finalization_failure_child_zero_returns_74_and_prints_line() {
        let mut buf: Vec<u8> = Vec::new();
        let code = finalize_with_reported_exit(0, &mut buf, || Err(audit_failure("x")));
        assert_eq!(code, 74);
        let out = String::from_utf8_lossy(&buf).to_string();
        assert!(out.contains("session unrecorded"), "got: {out}");
        assert!(out.contains("74"), "got: {out}");
    }

    #[test]
    fn finalization_failure_child_three_returns_3_and_prints_line() {
        let mut buf: Vec<u8> = Vec::new();
        let code = finalize_with_reported_exit(3, &mut buf, || Err(audit_failure("x")));
        assert_eq!(code, 3);
        let out = String::from_utf8_lossy(&buf).to_string();
        assert!(out.contains("session unrecorded"), "got: {out}");
        assert!(out.contains('3'), "got: {out}");
    }

    #[test]
    fn finalization_success_returns_child_code_and_prints_nothing() {
        let mut buf: Vec<u8> = Vec::new();
        assert_eq!(finalize_with_reported_exit(0, &mut buf, || Ok(())), 0);
        assert_eq!(finalize_with_reported_exit(9, &mut buf, || Ok(())), 9);
        assert!(buf.is_empty());
    }

    #[test]
    fn finalization_line_is_printed_even_when_silent() {
        // The formatter has no `silent` parameter by construction; the line
        // content is therefore independent of --silent.
        let line = output::format_session_finalization_failure(
            FinalizeStage::Audit.label(),
            &NonoError::Snapshot("boom".into()),
            0,
            74,
        );
        assert!(line.contains("session unrecorded"), "got: {line}");
        assert!(line.contains("boom"), "got: {line}");
    }

    fn poisoned_recorder(dir: &std::path::Path) -> Mutex<AuditRecorder> {
        let recorder = Mutex::new(AuditRecorder::new(dir.to_path_buf()).unwrap());
        std::thread::scope(|s| {
            let _ = s
                .spawn(|| {
                    let _guard = recorder.lock().unwrap();
                    panic!("poison the audit recorder");
                })
                .join();
        });
        assert!(recorder.is_poisoned());
        recorder
    }

    fn ctx_with<'a>(
        recorder: &'a Mutex<AuditRecorder>,
        policy: &'a nono::ScrubPolicy,
        command: &'a [String],
        exit_code: i32,
    ) -> RollbackExitContext<'a> {
        RollbackExitContext {
            audit_state: None,
            rollback_state: None,
            rollback_status: nono::undo::RollbackStatus::Skipped,
            audit_recorder: Some(recorder),
            audit_snapshot_state: None,
            audit_tracked_paths: vec![],
            supervisor_network_audit_events: None,
            audit_integrity_enabled: true,
            proxy_handle: None,
            executable_identity: None,
            audit_signer: None,
            redaction_policy: policy,
            started: "2026-01-01T00:00:00Z",
            ended: "2026-01-01T00:00:01Z",
            command,
            exit_code,
            silent: true,
            rollback_prompt_disabled: true,
        }
    }

    #[test]
    fn poisoned_recorder_makes_real_finalize_fail() {
        let dir = tempfile::tempdir().unwrap();
        let recorder = poisoned_recorder(dir.path());
        let policy = nono::ScrubPolicy::secure_default();
        let command = vec!["true".to_string()];
        let res = finalize_supervised_exit(ctx_with(&recorder, &policy, &command, 0));
        assert!(res.is_err());
    }

    #[test]
    fn real_wrapper_child_zero_with_poisoned_recorder_returns_74() {
        let dir = tempfile::tempdir().unwrap();
        let recorder = poisoned_recorder(dir.path());
        let policy = nono::ScrubPolicy::secure_default();
        let command = vec!["true".to_string()];
        let mut buf: Vec<u8> = Vec::new();
        let code =
            finalize_reporting_exit_code_to(ctx_with(&recorder, &policy, &command, 0), &mut buf);
        assert_eq!(code, 74);
        assert!(String::from_utf8_lossy(&buf).contains("session unrecorded"));
    }

    #[test]
    fn real_wrapper_child_three_with_poisoned_recorder_returns_3_and_prints_line() {
        let dir = tempfile::tempdir().unwrap();
        let recorder = poisoned_recorder(dir.path());
        let policy = nono::ScrubPolicy::secure_default();
        let command = vec!["true".to_string()];
        let mut buf: Vec<u8> = Vec::new();
        let code =
            finalize_reporting_exit_code_to(ctx_with(&recorder, &policy, &command, 3), &mut buf);
        assert_eq!(code, 3);
        assert!(String::from_utf8_lossy(&buf).contains("session unrecorded"));
    }

    /// Rollback state whose final incremental snapshot fails: the baseline
    /// fits the byte budget, then a file written "during the session" pushes
    /// the walk over it.
    fn failing_rollback_state(
        dir: &std::path::Path,
    ) -> crate::rollback_runtime::RollbackRuntimeState {
        let tracked = dir.join("tracked");
        std::fs::create_dir_all(&tracked).unwrap();
        std::fs::write(tracked.join("small.txt"), b"x").unwrap();
        let snap_dir = dir.join("snap");
        std::fs::create_dir_all(&snap_dir).unwrap();
        let filter = nono::undo::ExclusionFilter::new(
            nono::undo::ExclusionConfig {
                use_gitignore: false,
                exclude_patterns: Vec::new(),
                exclude_globs: Vec::new(),
                force_include: Vec::new(),
            },
            &tracked,
        )
        .unwrap();
        let mut manager = nono::undo::SnapshotManager::new(
            snap_dir,
            vec![tracked.clone()],
            filter,
            nono::undo::WalkBudget {
                max_entries: 0,
                max_bytes: 64,
            },
        )
        .unwrap();
        let baseline = manager.create_baseline().unwrap();
        std::fs::write(tracked.join("big.bin"), vec![0u8; 4096]).unwrap();
        (
            manager,
            baseline,
            vec![tracked],
            std::collections::HashSet::new(),
        )
    }

    fn rollback_ctx<'a>(
        audit_state: Option<&'a AuditState>,
        rollback_state: crate::rollback_runtime::RollbackRuntimeState,
        policy: &'a nono::ScrubPolicy,
        command: &'a [String],
    ) -> RollbackExitContext<'a> {
        RollbackExitContext {
            audit_state,
            rollback_state: Some(rollback_state),
            rollback_status: nono::undo::RollbackStatus::Available,
            audit_recorder: None,
            audit_snapshot_state: None,
            audit_tracked_paths: vec![],
            supervisor_network_audit_events: None,
            audit_integrity_enabled: false,
            proxy_handle: None,
            executable_identity: None,
            audit_signer: None,
            redaction_policy: policy,
            started: "2026-01-01T00:00:00Z",
            ended: "2026-01-01T00:00:01Z",
            command,
            exit_code: 0,
            silent: true,
            rollback_prompt_disabled: true,
        }
    }

    /// WR-02: a rollback snapshot failure with audit disabled must say so,
    /// not claim "audit finalization failed, session unrecorded".
    #[test]
    fn rollback_snapshot_failure_is_not_reported_as_audit_failure() {
        let dir = tempfile::tempdir().unwrap();
        let policy = nono::ScrubPolicy::secure_default();
        let command = vec!["true".to_string()];
        let ctx = rollback_ctx(None, failing_rollback_state(dir.path()), &policy, &command);
        let mut buf: Vec<u8> = Vec::new();
        let code = finalize_reporting_exit_code_to(ctx, &mut buf);
        let out = String::from_utf8_lossy(&buf).to_string();
        assert_eq!(code, 74, "a failed finalization never reports success");
        assert!(
            out.contains("rollback snapshot failed"),
            "rollback failure not named: {out}"
        );
        assert!(
            out.contains("Rollback budget exceeded"),
            "underlying error dropped: {out}"
        );
        assert!(
            !out.contains("audit finalization failed") && !out.contains("session unrecorded"),
            "rollback failure mislabelled as an audit failure: {out}"
        );
    }

    /// WR-02: with audit active, a rollback snapshot failure must not stop the
    /// audit session record from being written, and the record must say that
    /// rollback is unavailable.
    #[test]
    fn rollback_snapshot_failure_still_writes_audit_session_record() {
        let dir = tempfile::tempdir().unwrap();
        let audit_dir = dir.path().join("audit");
        std::fs::create_dir_all(&audit_dir).unwrap();
        let audit_state = AuditState {
            session_id: "wr02-session".to_string(),
            session_dir: audit_dir.clone(),
            rollback_dir: None,
        };
        let policy = nono::ScrubPolicy::secure_default();
        let command = vec!["true".to_string()];
        let ctx = rollback_ctx(
            Some(&audit_state),
            failing_rollback_state(dir.path()),
            &policy,
            &command,
        );
        let mut buf: Vec<u8> = Vec::new();
        let code = finalize_reporting_exit_code_to(ctx, &mut buf);
        let out = String::from_utf8_lossy(&buf).to_string();
        assert_eq!(code, 74);
        assert!(out.contains("rollback snapshot failed"), "got: {out}");
        assert!(
            !out.contains("session unrecorded"),
            "the audit record was written, so the session is not unrecorded: {out}"
        );
        let meta = nono::undo::SnapshotManager::load_session_metadata(&audit_dir);
        assert!(
            meta.is_ok(),
            "audit session.json was not written after a rollback failure: {meta:?}"
        );
        let meta = meta.unwrap();
        assert_eq!(meta.session_id, "wr02-session");
        assert!(
            !meta.rollback_status.is_available(),
            "rollback must be recorded as unavailable: {:?}",
            meta.rollback_status
        );
    }

    fn collect_rs(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                collect_rs(&path, out);
            } else if path.extension().is_some_and(|e| e == "rs") {
                out.push(path);
            }
        }
    }

    #[test]
    fn no_raw_finalize_call_outside_wrapper() {
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = Vec::new();
        collect_rs(&src, &mut files);
        let mut offenders = Vec::new();
        for f in files {
            let name = f.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if name == "rollback_runtime.rs" || name == "supervised_runtime.rs" {
                continue;
            }
            let text = std::fs::read_to_string(&f).unwrap();
            if text.contains("finalize_supervised_exit(") {
                offenders.push(f.display().to_string());
            }
        }
        assert!(offenders.is_empty(), "raw finalize calls in: {offenders:?}");
    }

    #[cfg(not(target_os = "windows"))]
    #[test]
    fn profile_save_failure_preserves_child_exit_code() {
        let mut buf: Vec<u8> = Vec::new();
        let code = preserve_child_exit_after_profile_save(
            Err(NonoError::Snapshot("save failed".into())),
            5,
            &mut buf,
        );
        assert_eq!(code, 5);
        assert!(String::from_utf8_lossy(&buf).contains("save failed"));
        let mut buf2: Vec<u8> = Vec::new();
        assert_eq!(
            preserve_child_exit_after_profile_save(Ok(()), 0, &mut buf2),
            0
        );
        assert!(buf2.is_empty());
    }
}
