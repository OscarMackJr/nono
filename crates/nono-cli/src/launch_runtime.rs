#![cfg_attr(target_os = "windows", allow(dead_code))]

use crate::cli::RunArgs;
use crate::config;
use crate::proxy_runtime::prepare_proxy_launch_options;
use crate::sandbox_prepare::{
    print_allow_launch_services_warning, validate_block_net_conflicts,
    validate_deny_domain_requires_allow_domain, PreparedSandbox,
};
use crate::{
    exec_strategy, instruction_deny, profile, session, trust_scan, DETACHED_SESSION_ID_ENV,
};
use colored::Colorize;
use nono::{AccessMode, FsCapability, NonoError, Result};
use std::collections::HashMap;
use std::ffi::OsString;
use std::path::PathBuf;
use tracing::{info, warn};

pub(crate) fn rollback_base_exclusions() -> Vec<String> {
    [
        ".git",
        ".hg",
        ".svn",
        "target",
        "node_modules",
        "__pycache__",
        ".venv",
        ".DS_Store",
    ]
    .iter()
    .map(|entry| String::from(*entry))
    .collect()
}

pub(crate) struct LaunchPlan {
    pub(crate) program: OsString,
    pub(crate) cmd_args: Vec<OsString>,
    pub(crate) caps: crate::validated_caps::ValidatedCaps,
    pub(crate) loaded_secrets: Vec<nono::LoadedSecret>,
    /// Plan 18.1-03 G-06: the loaded profile (if any) carried forward from
    /// `PreparedSandbox` so the Windows supervisor construction path can
    /// resolve `capabilities.aipc` widening via
    /// `Profile::resolve_aipc_allowlist`. `None` when the run has no
    /// `--profile` argument; the supervisor falls back to hard-coded
    /// defaults in that case. On non-Windows platforms this field is
    /// currently unread (Windows-only wiring per D-21); kept cross-platform
    /// to avoid a `cfg` split in shared plumbing.
    pub(crate) loaded_profile: Option<profile::Profile>,
    pub(crate) flags: ExecutionFlags,
}

#[derive(Clone, Default)]
pub(crate) struct SessionLaunchOptions {
    pub(crate) detached_start: bool,
    pub(crate) session_id: String,
    pub(crate) session_name: Option<String>,
    pub(crate) profile_name: Option<String>,
    pub(crate) detach_sequence: Option<Vec<u8>>,
    pub(crate) interactive_pty: bool,
}

#[derive(Clone, Default)]
pub(crate) struct RollbackLaunchOptions {
    pub(crate) requested: bool,
    pub(crate) disabled: bool,
    pub(crate) prompt_disabled: bool,
    pub(crate) audit_disabled: bool,
    /// `--audit-integrity` flag: enable Merkleized append-only audit ledger
    /// (hash-chain + Merkle root). When true and `audit_state` is created,
    /// `supervised_runtime` instantiates an `AuditRecorder` that emits
    /// `session_started`/`session_ended` events into
    /// `<session_dir>/audit-events.ndjson`. Plan 22-05a Decision 5 minimal
    /// scope: capability-decision and URL-open hooks land in follow-up
    /// cherry-picks (4ec61c29..9db06336).
    pub(crate) audit_integrity: bool,
    /// `--audit-sign-key <KEY_REF>`: when `Some`, the supervisor signs the
    /// audit-integrity Merkle root + chain head + session id and writes
    /// `<session_dir>/audit-attestation.bundle`. Plan 22-05a Task 7
    /// (upstream `6ecade2e`).
    pub(crate) audit_sign_key: Option<String>,
    pub(crate) destination: Option<PathBuf>,
    pub(crate) track_all: bool,
    pub(crate) skip_dirs: Vec<String>,
    pub(crate) include: Vec<String>,
    pub(crate) exclude_patterns: Vec<String>,
    pub(crate) exclude_globs: Vec<String>,
}

#[derive(Clone, Default)]
pub(crate) struct TrustLaunchOptions {
    pub(crate) scan_root: PathBuf,
    pub(crate) policy: Option<nono::trust::TrustPolicy>,
    pub(crate) scan_performed: bool,
    pub(crate) interception_active: bool,
    pub(crate) protected_paths: Vec<PathBuf>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct ProxyLaunchOptions {
    pub(crate) active: bool,
    pub(crate) network_profile: Option<String>,
    pub(crate) allow_domain: Vec<crate::profile::AllowDomainEntry>,
    /// Raw `deny_domain` entries (profile + `--deny-domain`), evaluated
    /// before the allowlist. Composes with (never weakens) `allow_domain`.
    /// Deliberately NOT a factor in whether the proxy activates — see the
    /// `would_activate` doc comment in `proxy_runtime.rs` (ADR-108
    /// Consequence (c)).
    pub(crate) deny_domain: Vec<String>,
    /// Raw `no_proxy` entries from `profile.network.no_proxy` (no CLI flag).
    /// Validated in `proxy_runtime::build_proxy_config_from_flags` — both
    /// against `allow_domain`'s literal entries (`validate_proxy_launch_no_proxy_conflicts`)
    /// and against the group-name-expanded host list
    /// (`validate_expanded_proxy_no_proxy_conflicts`) — before proxy activation (D-06).
    pub(crate) no_proxy: Vec<String>,
    pub(crate) credentials: Vec<String>,
    pub(crate) custom_credentials: HashMap<String, profile::CustomCredentialDef>,
    pub(crate) upstream_proxy: Option<String>,
    pub(crate) upstream_bypass: Vec<String>,
    pub(crate) allow_bind_ports: Vec<u16>,
    pub(crate) proxy_port: Option<u16>,
    pub(crate) open_url_origins: Vec<String>,
    pub(crate) open_url_allow_localhost: bool,
    pub(crate) allow_launch_services_active: bool,
    /// When `true`, the proxy denies any host not explicitly allowed rather
    /// than falling back to allow-all. Set when the user combined proxy
    /// features with `--block-net` or profile `network.block`.
    /// Upstream 72bcfd66 (#1225): renamed from `network_block` to match its
    /// actual meaning (deny unlisted hosts, not block-all-net).
    pub(crate) strict_filter: bool,

    /// Enable HTTP/2 ALPN negotiation for upstream proxy connections.
    /// Set from `--allow-http2` or profile `network.allow_http2`.
    /// Upstream cdeeb5b9 (#983): absorbed.
    pub(crate) enable_h2: bool,

    /// Per-credential endpoint restrictions from `--allow-endpoint SERVICE:METHOD:PATH`.
    ///
    /// Each entry is `(service_prefix, EndpointRule)`. Applied in
    /// `build_proxy_config_from_flags` to add extra endpoint rules to the
    /// matching credential route's `endpoint_rules` list.
    /// Upstream 46bcfbb9 (#1127): absorbed.
    pub(crate) endpoint_restrictions: Vec<(String, nono_proxy::config::EndpointRule)>,

    /// `true` when `nono run --no-audit` was given: the proxy then allocates
    /// no in-memory network audit log (`ProxyConfig.enable_network_audit =
    /// false`, D-26 / upstream #1682). `false` (the `Default`) keeps audit on,
    /// the fail-secure choice.
    pub(crate) audit_disabled: bool,
}

/// Resolved network intent, derived from CLI flags and profile before any
/// proxy is started. This is the single source of truth for which network
/// mode the sandbox will run in.
///
/// Variants are ordered by decreasing restriction:
/// - `BlockAll` — OS sandbox denies all outbound connections.
/// - `ProxyFiltered` — outbound connections are gated through the nono proxy.
/// - `Unrestricted` — no network restriction.
///
/// Upstream 72bcfd66 (#1225): introduced to replace the `ProxyOnly { port: 0 }`
/// placeholder pattern. Placed in launch_runtime.rs (fork deviation from upstream's
/// placement) to avoid a circular dependency between sandbox_prepare.rs and
/// launch_runtime.rs — ADR-98 deviation note in SUMMARY.
#[derive(Clone, Debug, Default)]
pub(crate) enum NetworkIntent {
    /// `--allow-net` or default when no network flags are given: no restriction.
    #[default]
    Unrestricted,
    /// `--block-net` or profile `network.block` with no active proxy override:
    /// outbound connections are denied by the OS sandbox.
    BlockAll,
    /// Proxy-activating features are configured (credentials, network profile,
    /// allow-domain, etc.). The proxy starts only if the options are active.
    ProxyFiltered(Box<ProxyLaunchOptions>),
}

impl NetworkIntent {
    /// True when the intent is `ProxyFiltered` and the proxy options are active.
    pub(crate) fn is_proxy_active(&self) -> bool {
        matches!(self, Self::ProxyFiltered(opts) if opts.active)
    }

    /// Return the underlying `ProxyLaunchOptions` when the intent is `ProxyFiltered`.
    pub(crate) fn proxy_options(&self) -> Option<&ProxyLaunchOptions> {
        match self {
            Self::ProxyFiltered(opts) => Some(opts),
            _ => None,
        }
    }
}

/// Optional resource caps applied to the sandboxed agent tree.
/// All fields are `None` by default; `Some(_)` opts into enforcement on that dimension.
///
/// - **Windows:** kernel-enforced via Job Object (CPU, memory, process-count via
///   `SetInformationJobObject`; timeout via supervisor-side `TerminateJobObject`).
///   See `exec_strategy_windows::launch::apply_resource_limits`.
/// - **Linux:** kernel-enforced via cgroup v2 delegated hierarchy (see
///   `exec_strategy::apply_resource_limits_unix` → `supervisor_linux::cgroup::CgroupSession`).
///   Requires cgroup v2 + systemd delegation; fails fast on cgroup v1 hosts with
///   `NonoError::UnsupportedKernelFeature { feature: "cgroup_v2", hint }`
///   (Phase 37 D-05; hint points the user at the `cgroup_no_v1=all` boot flag).
/// - **macOS:** kernel-enforced for memory + max_processes via
///   `setrlimit(RLIMIT_AS, RLIMIT_NPROC)` in a `pre_exec` hook.
///   `--cpu-percent` is rejected at clap parse time (no per-process CPU-quota
///   equivalent on macOS; see `cli.rs::parse_cpu_percent`).
///   `--timeout` enforced via supervisor-side `Instant` deadline +
///   `kill(pgrp, SIGKILL)` watchdog.
#[derive(Clone, Default, Debug, PartialEq, Eq)]
pub(crate) struct ResourceLimits {
    /// CPU percentage cap (1..=100). `JOB_OBJECT_CPU_RATE_CONTROL_ENABLE | HARD_CAP`.
    pub(crate) cpu_percent: Option<u16>,
    /// Job-wide memory cap in bytes. `JOB_OBJECT_LIMIT_JOB_MEMORY`.
    pub(crate) memory_bytes: Option<u64>,
    /// Wall-clock timeout. Enforced via supervisor timer + `TerminateJobObject`.
    pub(crate) timeout: Option<std::time::Duration>,
    /// Active-process count cap (1..=65535). `JOB_OBJECT_LIMIT_ACTIVE_PROCESS`.
    pub(crate) max_processes: Option<u32>,
}

impl ResourceLimits {
    /// Extract the four resource-limit fields from [`RunArgs`] into a [`ResourceLimits`].
    pub(crate) fn from_run_args(run_args: &RunArgs) -> Self {
        Self {
            cpu_percent: run_args.cpu_percent,
            memory_bytes: run_args.memory,
            timeout: run_args.timeout,
            max_processes: run_args.max_processes,
        }
    }

    /// Returns true when no resource limit is set. Used by `apply_resource_limits`
    /// to short-circuit the no-op path.
    pub(crate) fn is_empty(&self) -> bool {
        self.cpu_percent.is_none()
            && self.memory_bytes.is_none()
            && self.timeout.is_none()
            && self.max_processes.is_none()
    }
}

#[derive(Clone)]
pub(crate) struct ExecutionFlags {
    pub(crate) strategy: exec_strategy::ExecStrategy,
    pub(crate) workdir: PathBuf,
    pub(crate) no_diagnostics: bool,
    pub(crate) diagnostics_json: bool,
    pub(crate) silent: bool,
    pub(crate) capability_elevation: bool,
    /// Phase 41 Plan 09 (REQ-CI-01 SC#4 gap closure, Gap 2): the field is
    /// set in `ExecutionFlags::defaults` on every platform but read only
    /// inside `#[cfg(target_os = "windows")]` blocks at
    /// `execution_runtime.rs:411`, `exec_strategy_windows/mod.rs:669,743`,
    /// `exec_strategy_windows/supervisor.rs:373,434`. Use the inverse of
    /// the precedent at lines 180 + 185 (which gate on `target_os = "windows"`
    /// because those fields are Unix-read): this field is Windows-read, so
    /// the dead-code gate must fire on the inverse target set.
    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    pub(crate) interactive_shell: bool,
    #[cfg(target_os = "linux")]
    pub(crate) wsl2_proxy_policy: crate::profile::Wsl2ProxyPolicy,
    #[cfg(target_os = "linux")]
    pub(crate) af_unix_mediation: crate::profile::LinuxAfUnixMediation,
    /// Phase 112 SEC-03 (adapted from upstream a3243907, #1284): true when
    /// NVIDIA GPU support needs supervisor-mediated writes to
    /// `/proc/<tgid>/task/<tid>/comm`. Forwarded from
    /// `PreparedSandbox.proc_comm_notify`.
    #[cfg(target_os = "linux")]
    pub(crate) proc_comm_notify: bool,
    pub(crate) bypass_protection_paths: Vec<PathBuf>,
    pub(crate) deny_paths: Vec<PathBuf>,
    pub(crate) ignored_denial_paths: Vec<PathBuf>,
    pub(crate) suppressed_system_service_operations: Vec<String>,
    /// Plan 34-08a Task 3 (D-20 manual replay of upstream `1b412a7`):
    /// allow-list of environment variable names forwarded from
    /// `PreparedSandbox.allowed_env_vars`. Consumed by the Unix
    /// `ExecConfig.allowed_env_vars` field in execute_direct /
    /// execute_supervised. Windows execution path uses
    /// `exec_strategy_windows` and does not consume this field.
    #[cfg_attr(target_os = "windows", allow(dead_code))]
    pub(crate) allowed_env_vars: Option<Vec<String>>,
    /// Plan 34-08a Task 4 (D-20 replay of v0.52.0 `3657c935`): deny-list
    /// of environment variable names forwarded from
    /// `PreparedSandbox.denied_env_vars`. Consumed by `ExecConfig.denied_env_vars`.
    #[cfg_attr(target_os = "windows", allow(dead_code))]
    pub(crate) denied_env_vars: Option<Vec<String>>,
    pub(crate) session: SessionLaunchOptions,
    pub(crate) rollback: RollbackLaunchOptions,
    pub(crate) trust: TrustLaunchOptions,
    /// Resolved network intent (upstream 72bcfd66 #1225: replaces `proxy: ProxyLaunchOptions`).
    pub(crate) network: NetworkIntent,
    pub(crate) redaction_policy: nono::ScrubPolicy,
    pub(crate) resource_limits: ResourceLimits,
    /// Expanded `environment.set_vars` (key, expanded-value), `None` if absent.
    pub(crate) set_vars: Option<Vec<(String, String)>>,
    pub(crate) startup_timeout_secs: Option<u64>,
    /// Phase 58: session lifecycle hooks to execute before/after the sandboxed
    /// child. Runtime dispatch is platform-specific (`hook_runtime.rs` on Unix,
    /// `hook_runtime_windows.rs` on Windows) but the field is cross-platform so
    /// profiles round-trip cleanly on all platforms.
    pub(crate) session_hooks: crate::profile::SessionHooks,
    /// Phase 92 Plan 03: decoded override audit metadata from `--override-audit`.
    ///
    /// `Some` when nono-py has verified a signed policy override and passed
    /// trusted audit metadata via the `--override-audit <base64url-json>` flag.
    /// `None` for all standard invocations (MUT-05: byte-for-byte unchanged path).
    ///
    /// Decoded from base64url-no-pad JSON in `prepare_run_launch_plan`;
    /// consumed by `execute_sandboxed`'s AUD-04 pre-spawn gate to commit
    /// a `PolicyOverrideApplied` event to the HMAC chain before any spawn.
    pub(crate) override_audit: Option<crate::cli::OverrideAuditMeta>,
    /// Phase 126.1: the validated agent-key launch request (`nono run` on
    /// Windows with an agent profile and `--purpose`); `None` for ordinary runs.
    pub(crate) agent: Option<crate::profile::agent::AgentLaunchRequest>,
}

impl ExecutionFlags {
    pub(crate) fn defaults(silent: bool) -> Result<Self> {
        Ok(Self {
            strategy: exec_strategy::ExecStrategy::Supervised,
            workdir: std::env::current_dir()
                .map_err(|e| NonoError::SandboxInit(format!("Failed to get cwd: {e}")))?,
            no_diagnostics: false,
            diagnostics_json: false,
            silent,
            capability_elevation: false,
            interactive_shell: false,
            #[cfg(target_os = "linux")]
            wsl2_proxy_policy: crate::profile::Wsl2ProxyPolicy::Error,
            #[cfg(target_os = "linux")]
            af_unix_mediation: crate::profile::LinuxAfUnixMediation::Off,
            #[cfg(target_os = "linux")]
            proc_comm_notify: false,
            bypass_protection_paths: Vec::new(),
            deny_paths: Vec::new(),
            ignored_denial_paths: Vec::new(),
            suppressed_system_service_operations: Vec::new(),
            allowed_env_vars: None,
            denied_env_vars: None,
            session: SessionLaunchOptions::default(),
            rollback: RollbackLaunchOptions::default(),
            trust: TrustLaunchOptions {
                scan_root: std::env::current_dir()
                    .map_err(|e| NonoError::SandboxInit(format!("Failed to get cwd: {e}")))?,
                ..TrustLaunchOptions::default()
            },
            network: NetworkIntent::default(),
            redaction_policy: nono::ScrubPolicy::secure_default(),
            resource_limits: ResourceLimits::default(),
            set_vars: None,
            startup_timeout_secs: None,
            // Phase 58: default to no session hooks.
            session_hooks: crate::profile::SessionHooks::default(),
            // Phase 92: no override audit by default (MUT-05: standard path unchanged).
            override_audit: None,
            agent: None,
        })
    }
}

pub(crate) fn prepare_run_launch_plan(
    run_args: RunArgs,
    program: OsString,
    cmd_args: Vec<OsString>,
    silent: bool,
    internal_supervisor: bool,
) -> Result<LaunchPlan> {
    let detach_sequence = load_configured_detach_sequence()?;
    let redaction_policy = load_configured_redaction_policy()?;
    // Capture resource-limit fields BEFORE `run_args.sandbox` moves out of `run_args`
    // below — `RunArgs` is partially consumed by moving `sandbox`, and the resource-
    // limit fields are still owned by `run_args` at this point. `ResourceLimits`
    // takes `&RunArgs` so the borrow ends before the moves below.
    let resource_limits = ResourceLimits::from_run_args(&run_args);
    // Phase 37 D-12: thread `--no-auto-pull` into the profile resolver via
    // `ResolveContext` BEFORE `run_args.sandbox` and `run_args.profile_resolver`
    // are moved out of `run_args` below.
    let resolve_ctx = crate::profile::ResolveContext {
        no_auto_pull: run_args.profile_resolver.no_auto_pull,
        allow_agent: true,
        // Plan 21 (B-WR-10): a launcher, so the profile-origin rule applies.
        inspection: false,
    };
    // Phase 126.1 D-13: refuse --purpose off Windows before any other work.
    crate::profile::agent::agent_platform_check(cfg!(windows), run_args.purpose.is_some())?;
    let args = run_args.sandbox;
    let no_diagnostics = run_args.no_diagnostics;
    let diagnostics_json = run_args.diagnostics_json;
    let rollback = run_args.rollback;
    let no_rollback_prompt = run_args.no_rollback_prompt;
    let no_audit = run_args.no_audit;
    let audit_integrity = run_args.audit_integrity && !run_args.no_audit_integrity;
    let audit_sign_key = run_args.audit_sign_key.clone();
    let trust_override = run_args.trust_override;
    let startup_timeout_secs = run_args.startup_timeout_secs;

    let mut prepared =
        crate::sandbox_prepare::prepare_sandbox_with_context(&args, silent, &resolve_ctx)?;
    // Phase 126.1: validate the agent launch (purpose, detached, platform)
    // before anything else is built. The validated request rides in
    // `ExecutionFlags::agent` for plan 126.1-10; no key is minted here.
    // Plan 18 (B-CR-01): the detached input is the detached SHAPE (flag,
    // internal supervisor, or NONO_DETACHED_LAUNCH present), shared with the
    // dry-run site through `resolve_run_agent_launch`.
    let agent_request = crate::profile::agent::resolve_run_agent_launch(
        prepared
            .loaded_profile
            .as_ref()
            .and_then(|p| p.agent.as_ref()),
        run_args.purpose.as_deref(),
        run_args.detached,
        internal_supervisor,
    )?;
    // Plan 25 (R2-B-WR-04): the agent profile must not lie where this session's
    // child can write. Same function as the dry-run site; before any mint.
    crate::profile::agent::validate_agent_profile_location(
        prepared.loaded_profile.as_ref(),
        &prepared.caps,
        &resolve_requested_workdir(args.workspace.as_ref().or(args.workdir.as_ref())),
    )?;
    // Plan 27 (R2-B-CR-03): no other credential reference may name the user
    // key's source. Same function as the dry-run site; before any mint.
    if let Some(request) = agent_request.as_ref() {
        crate::profile::agent::refuse_user_key_reuse(
            &request.agent,
            prepared.loaded_profile.as_ref(),
            &args,
            audit_sign_key.as_deref(),
        )?;
    }
    // D-17: profile redaction extras widen the run's scrub policy.
    let redaction_policy =
        apply_profile_redaction(redaction_policy, prepared.loaded_profile.as_ref())?;
    validate_block_net_conflicts(&args, &prepared)?;
    // D-04: mandatory second call site alongside command_runtime.rs's
    // dry-run branch — this is the real (non-dry-run) `nono run` launch
    // path. Runs before `prepare_proxy_launch_options` (called later in
    // this function) can ever be reached with a deny-only configuration.
    validate_deny_domain_requires_allow_domain(&args, &prepared)?;
    validate_rollback_destination(run_args.rollback_dest.as_ref(), &prepared)?;

    if prepared.allow_launch_services_active {
        print_allow_launch_services_warning(silent);
    }

    if run_args.capability_elevation {
        prepared.capability_elevation = true;
    }

    // On WSL2, seccomp user notification returns EBUSY (microsoft/WSL#9548).
    // Disable features that depend on it and warn the user.
    #[cfg(target_os = "linux")]
    if nono::is_wsl2() && prepared.capability_elevation {
        let banner_showed_wsl2_link = nono::Sandbox::detect_abi()
            .ok()
            .is_some_and(|abi| !abi.has_network() || !abi.has_ioctl_dev() || !abi.has_scoping());
        if banner_showed_wsl2_link {
            eprintln!("  [nono] WSL2: capability elevation disabled");
        } else {
            eprintln!(
                "  [nono] WSL2: capability elevation disabled \
                 (https://nono.sh/docs/cli/internals/wsl2)"
            );
        }
        prepared.capability_elevation = false;
    }

    // D-06: workspace takes priority over workdir as the child CWD.
    let effective_workdir = args.workspace.as_ref().or(args.workdir.as_ref());
    let scan_root = resolve_requested_workdir(effective_workdir);
    let trust = prepare_trust_launch_options(
        &mut prepared,
        scan_root.clone(),
        trust_override,
        &run_args.skip_dir,
        silent,
    )?;

    #[cfg(target_os = "linux")]
    if prepared.capability_elevation {
        prepared.caps.revalidate_in_place(|caps| {
            caps.set_extensions_enabled(true);
            Ok(())
        })?;
    }

    let mut network = prepare_proxy_launch_options(&args, &prepared, silent)?;
    if no_audit {
        if let NetworkIntent::ProxyFiltered(ref mut proxy) = network {
            proxy.audit_disabled = true;
        }
    }
    let rollback_options = prepare_rollback_launch_options(
        &run_args.rollback_exclude,
        run_args.rollback_all,
        &run_args.skip_dir,
        &run_args.rollback_include,
        &prepared,
    );

    let strategy = select_exec_strategy(
        rollback,
        network.is_proxy_active(),
        prepared.capability_elevation,
        trust.interception_active,
        run_args.detached,
    );

    Ok(LaunchPlan {
        program,
        cmd_args,
        caps: prepared.caps,
        loaded_secrets: prepared.secrets,
        // Plan 18.1-03 G-06: carry the loaded profile forward so the
        // Windows supervisor resolves AIPC widening from it.
        loaded_profile: prepared.loaded_profile,
        flags: ExecutionFlags {
            strategy,
            // D-06: workspace is the single source of truth for the child CWD;
            // it takes priority over workdir when both are provided.
            workdir: resolve_requested_workdir(args.workspace.as_ref().or(args.workdir.as_ref())),
            no_diagnostics,
            diagnostics_json,
            silent,
            capability_elevation: prepared.capability_elevation,
            interactive_shell: false,
            #[cfg(target_os = "linux")]
            wsl2_proxy_policy: prepared.wsl2_proxy_policy,
            #[cfg(target_os = "linux")]
            af_unix_mediation: prepared.af_unix_mediation,
            #[cfg(target_os = "linux")]
            proc_comm_notify: prepared.proc_comm_notify,
            bypass_protection_paths: prepared.bypass_protection_paths,
            deny_paths: prepared.deny_paths,
            ignored_denial_paths: prepared.ignored_denial_paths,
            suppressed_system_service_operations: prepared.suppressed_system_service_operations,
            allowed_env_vars: prepared.allowed_env_vars,
            denied_env_vars: prepared.denied_env_vars,
            session: SessionLaunchOptions {
                detached_start: run_args.detached,
                session_id: std::env::var(DETACHED_SESSION_ID_ENV)
                    .ok()
                    .filter(|id| !id.is_empty())
                    .unwrap_or_else(session::generate_session_id),
                session_name: run_args.name,
                profile_name: args.profile.clone(),
                detach_sequence,
                interactive_pty: false,
            },
            rollback: RollbackLaunchOptions {
                requested: rollback,
                disabled: run_args.no_rollback,
                prompt_disabled: no_rollback_prompt,
                audit_disabled: no_audit,
                audit_integrity,
                audit_sign_key,
                destination: run_args.rollback_dest,
                ..rollback_options
            },
            trust,
            network,
            redaction_policy,
            resource_limits,
            set_vars: prepared.set_vars,
            startup_timeout_secs,
            // Phase 58: wire session_hooks from PreparedSandbox into
            // ExecutionFlags. Source: upstream daa55c8 launch_runtime.rs.
            session_hooks: prepared.session_hooks,
            // Phase 92: decode --override-audit base64url-JSON into OverrideAuditMeta.
            // DECODE-ONCE: the raw string from SandboxArgs is decoded here so that
            // execute_sandboxed always receives Option<OverrideAuditMeta> (the typed
            // struct), never Option<String>. Decoding errors abort before spawn.
            override_audit: args
                .override_audit
                .as_deref()
                .map(|b64| {
                    use base64::Engine as _;
                    let json = base64::engine::general_purpose::URL_SAFE_NO_PAD
                        .decode(b64.as_bytes())
                        .map_err(|e| {
                            NonoError::SandboxInit(format!(
                                "override-audit: base64 decode failed: {e}"
                            ))
                        })?;
                    serde_json::from_slice::<crate::cli::OverrideAuditMeta>(&json).map_err(|e| {
                        NonoError::SandboxInit(format!("override-audit: JSON parse failed: {e}"))
                    })
                })
                .transpose()?,
            agent: agent_request,
        },
    })
}

pub(crate) fn load_configured_detach_sequence() -> Result<Option<Vec<u8>>> {
    Ok(config::user::load_user_config()?
        .and_then(|user_config| user_config.ui.detach_sequence)
        .map(|sequence| sequence.bytes().to_vec()))
}

pub(crate) fn load_configured_redaction_policy() -> Result<nono::ScrubPolicy> {
    config::user::load_user_config()?.map_or_else(
        || Ok(nono::ScrubPolicy::secure_default()),
        |user_config| user_config.redaction.to_scrub_policy(),
    )
}

/// User-config redaction policy widened by the prepared profile's extras.
pub(crate) fn load_redaction_policy_for_profile(
    profile: Option<&profile::Profile>,
) -> Result<nono::ScrubPolicy> {
    apply_profile_redaction(load_configured_redaction_policy()?, profile)
}

/// Apply profile-level `diagnostics.redaction.extra_env_vars` to a scrub
/// policy. Profiles can only widen redaction; malformed patterns are fatal.
pub(crate) fn apply_profile_redaction(
    policy: nono::ScrubPolicy,
    profile: Option<&profile::Profile>,
) -> Result<nono::ScrubPolicy> {
    let mut policy = policy;
    if let Some(profile) = profile {
        for pattern in &profile.diagnostics.redaction.extra_env_vars {
            policy.add_env_var_pattern(pattern)?;
        }
    }
    Ok(policy)
}

fn prepare_trust_launch_options(
    prepared: &mut PreparedSandbox,
    scan_root: PathBuf,
    trust_override: bool,
    skip_dirs: &[String],
    silent: bool,
) -> Result<TrustLaunchOptions> {
    if trust_override {
        if !silent {
            eprintln!(
                "  {}",
                "WARNING: --trust-override active, skipping instruction file verification."
                    .yellow()
            );
        }
        return Ok(TrustLaunchOptions {
            scan_root,
            scan_performed: false,
            ..TrustLaunchOptions::default()
        });
    }

    let trust_policy = trust_scan::load_scan_policy(&scan_root, false, skip_dirs)?;
    let result = trust_scan::run_pre_exec_scan(&scan_root, &trust_policy, silent, skip_dirs)?;
    if !result.results.is_empty() {
        info!(
            "Trust scan: {} verified, {} blocked, {} warned ({} total files)",
            result.verified,
            result.blocked,
            result.warned,
            result.results.len()
        );
    }
    if !result.should_proceed() {
        return Err(NonoError::TrustVerification {
            path: String::new(),
            reason: "instruction files failed trust verification".to_string(),
        });
    }

    let verified = result.verified_paths();
    // D-03: these are grants added after the deny check was minted, so they go
    // through `revalidate_in_place`, which re-runs the check.
    prepared.caps.revalidate_in_place(|caps| {
        instruction_deny::write_protect_verified_files(caps, &verified)?;

        for path in &verified {
            match FsCapability::new_file(path, AccessMode::Read) {
                Ok(mut cap) => {
                    cap.source = nono::CapabilitySource::System;
                    caps.add_fs(cap);
                }
                Err(e) => {
                    warn!(
                        "Failed to create capability for verified subject {}: {}",
                        path.display(),
                        e
                    );
                }
            }
        }
        Ok(())
    })?;

    Ok(TrustLaunchOptions {
        scan_root,
        policy: Some(trust_policy.clone()),
        scan_performed: true,
        interception_active: trust_interception_active(Some(&trust_policy)),
        protected_paths: verified,
    })
}

fn prepare_rollback_launch_options(
    rollback_exclude: &[String],
    rollback_all: bool,
    skip_dirs: &[String],
    rollback_include: &[String],
    prepared: &PreparedSandbox,
) -> RollbackLaunchOptions {
    let is_glob = |v: &String| v.contains('*') || v.contains('?') || v.contains('[');
    let (cli_exclude_globs, cli_exclude_patterns): (Vec<_>, Vec<_>) =
        rollback_exclude.iter().cloned().partition(is_glob);

    let mut exclude_patterns = prepared.rollback_exclude_patterns.clone();
    exclude_patterns.extend(cli_exclude_patterns);

    let mut exclude_globs = prepared.rollback_exclude_globs.clone();
    exclude_globs.extend(cli_exclude_globs);

    RollbackLaunchOptions {
        track_all: rollback_all,
        skip_dirs: skip_dirs.to_vec(),
        include: rollback_include.to_vec(),
        exclude_patterns,
        exclude_globs,
        ..RollbackLaunchOptions::default()
    }
}

fn validate_rollback_destination(
    rollback_dest: Option<&PathBuf>,
    prepared: &PreparedSandbox,
) -> Result<()> {
    let Some(dest) = rollback_dest else {
        return Ok(());
    };

    let dest_abs = {
        let mut current = dest.clone();
        loop {
            match current.canonicalize() {
                Ok(canonical) => break canonical,
                Err(_) => match current.parent() {
                    Some(parent) => current = parent.to_path_buf(),
                    None => break dest.clone(),
                },
            }
        }
    };

    let covered = prepared.caps.fs_capabilities().iter().any(|cap| {
        matches!(cap.access, AccessMode::Write | AccessMode::ReadWrite)
            && dest_abs.starts_with(&cap.resolved)
    });

    if covered {
        return Ok(());
    }

    Err(NonoError::ConfigParse(format!(
        "--rollback-dest '{}' is not covered by sandbox write permissions. \
         Add --allow {} to grant access, or omit --rollback-dest to use the default path ($XDG_STATE_HOME/nono/rollbacks/).",
        dest.display(),
        dest.display()
    )))
}

pub(crate) fn resolve_requested_workdir(workdir: Option<&PathBuf>) -> PathBuf {
    workdir
        .cloned()
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("."))
}

pub(crate) fn select_exec_strategy(
    rollback: bool,
    proxy_active: bool,
    capability_elevation: bool,
    trust_interception_active: bool,
    detached_start: bool,
) -> exec_strategy::ExecStrategy {
    let _ = (
        rollback,
        proxy_active,
        capability_elevation,
        trust_interception_active,
        detached_start,
    );
    exec_strategy::ExecStrategy::Supervised
}

pub(crate) fn trust_interception_active(policy: Option<&nono::trust::TrustPolicy>) -> bool {
    policy.is_some_and(|trust_policy| !trust_policy.includes.is_empty())
}

pub(crate) fn select_threading_context(
    has_loaded_secrets: bool,
    proxy_active: bool,
    trust_scan_performed: bool,
    trust_interception_active: bool,
) -> exec_strategy::ThreadingContext {
    if proxy_active || trust_scan_performed || trust_interception_active {
        exec_strategy::ThreadingContext::CryptoExpected
    } else if has_loaded_secrets {
        exec_strategy::ThreadingContext::KeyringExpected
    } else {
        exec_strategy::ThreadingContext::Strict
    }
}

#[cfg(test)]
mod redaction_tests {
    use super::*;

    #[test]
    fn profile_redaction_patterns_reach_run_policy() {
        let mut profile = profile::Profile::default();
        profile.diagnostics.redaction.extra_env_vars = vec!["MYAPP_*_SECRET".to_string()];
        let policy = apply_profile_redaction(nono::ScrubPolicy::secure_default(), Some(&profile))
            .expect("policy builds");
        assert_eq!(
            policy.diff_from_secure_default().added_env_vars,
            vec!["myapp_*_secret".to_string()]
        );
        let none = apply_profile_redaction(nono::ScrubPolicy::secure_default(), None)
            .expect("policy builds");
        assert!(none.diff_from_secure_default().is_empty());
    }

    /// Class test over the wiring (a source scan, since the launch functions
    /// need a full sandbox to run): the real run path applies the prepared
    /// profile's extras, and every command_runtime site that builds a
    /// redaction policy goes through the profile-aware loader.
    #[test]
    fn profile_redaction_is_wired_at_every_policy_construction_site() {
        let launch = include_str!("launch_runtime.rs");
        let prod = launch.split("mod redaction_tests").next().unwrap_or(launch);
        let collapsed: String = prod.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(
            collapsed.contains(
                "apply_profile_redaction( redaction_policy, prepared.loaded_profile.as_ref())?;"
            ) || collapsed.contains(
                "apply_profile_redaction(redaction_policy, prepared.loaded_profile.as_ref())?;"
            ),
            "prepare_run_launch_plan must apply the prepared profile's redaction extras"
        );

        let command = include_str!("command_runtime.rs");
        assert!(
            !command.contains("load_configured_redaction_policy("),
            "command_runtime must not bypass the profile-aware loader"
        );
        let sites: Vec<&str> = command
            .lines()
            .filter(|l| l.trim_start().starts_with("let redaction_policy = "))
            .collect();
        assert_eq!(sites.len(), 4, "expected the four dry-run/launch sites");
        for site in sites {
            assert!(
                site.contains(
                    "load_redaction_policy_for_profile(prepared.loaded_profile.as_ref())"
                ),
                "site must pass the prepared profile: {site}"
            );
        }
    }
}
