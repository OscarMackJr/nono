use crate::hook_integrity;
#[cfg(unix)]
use crate::hook_runtime;
#[cfg(windows)]
use crate::hook_runtime_windows;
#[cfg(not(target_os = "windows"))]
use crate::launch_runtime::select_threading_context;
use crate::launch_runtime::LaunchPlan;
use crate::profile::AllowDomainEntry;
use crate::proxy_runtime::start_proxy_runtime;
use crate::sandbox_state::{DomainEndpointState, EndpointRuleState};
use crate::supervised_runtime::{execute_supervised_runtime, SupervisedRuntimeContext};
use crate::{config, exec_strategy, output, sandbox_state, session, DETACHED_SESSION_ID_ENV};
use nono::{CapabilitySet, NonoError, Result, Sandbox};
use std::path::Path;
#[cfg(not(target_os = "windows"))]
use std::time::Duration;
use tracing::{error, info};
use zeroize::Zeroize;

fn start_ordinary_proxy(
    network: &crate::launch_runtime::NetworkIntent,
    caps: &mut crate::validated_caps::ValidatedCaps,
) -> Result<crate::proxy_runtime::ActiveProxyRuntime> {
    let mut active_proxy_slot = None;
    caps.revalidate_in_place(|c| {
        active_proxy_slot = Some(start_proxy_runtime(network, c)?);
        Ok(())
    })?;
    active_proxy_slot.ok_or_else(|| {
        NonoError::SandboxInit("proxy runtime start did not produce a result".to_string())
    })
}

/// Revoke the agent session key and write its end record (D-10). MUST run
/// directly after the child's run returns (Ok or Err) and before every
/// `process::exit`, because `Drop` does not run there. A no-op for ordinary runs.
#[cfg(windows)]
fn finish_agent_session(
    guard: &mut Option<exec_strategy::agent_session::AgentKeySession>,
    exit_code: i32,
) {
    if let Some(g) = guard.take() {
        g.finish(exit_code);
    }
}

fn apply_pre_fork_sandbox(
    strategy: exec_strategy::ExecStrategy,
    caps: &CapabilitySet,
    silent: bool,
) -> Result<()> {
    if matches!(strategy, exec_strategy::ExecStrategy::Direct) {
        output::print_applying_sandbox(silent);

        #[cfg(target_os = "linux")]
        {
            let detected = Sandbox::detect_abi()?;
            info!("Direct mode: detected {}", detected);
            Sandbox::apply_with_abi(caps, &detected)?;
        }

        #[cfg(not(target_os = "linux"))]
        {
            Sandbox::apply(caps)?;
        }
    }
    Ok(())
}

fn cleanup_capability_state_file(cap_file_path: &std::path::Path) {
    if cap_file_path.exists() {
        let _ = std::fs::remove_file(cap_file_path);
    }
}

fn next_capability_state_file_path() -> std::path::PathBuf {
    use rand::RngExt;

    let mut rng = rand::rng();
    let bytes: [u8; 8] = rng.random();
    let suffix = bytes
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    std::env::temp_dir().join(format!(".nono-{suffix}.json"))
}

/// Compute the canonical path and SHA-256 identity of the launched executable.
///
/// Delegates to `crate::exec_identity::compute` which owns the implementation;
/// this thin wrapper exists so `execution_runtime` tests can call the same
/// name-shape that upstream b5f0a3ab uses in its test module, and so the
/// audit-identity call at the `execute_sandboxed` launch point is clearly named.
fn compute_executable_identity(
    resolved_program: &std::path::Path,
) -> crate::Result<nono::undo::ExecutableIdentity> {
    crate::exec_identity::compute(resolved_program)
}

pub(crate) fn execution_start_dir(
    workdir: &std::path::Path,
    _caps: &CapabilitySet,
) -> Result<std::path::PathBuf> {
    let workdir_canonical =
        workdir
            .canonicalize()
            .map_err(|e| NonoError::PathCanonicalization {
                path: workdir.to_path_buf(),
                source: e,
            })?;

    #[cfg(target_os = "windows")]
    {
        Ok(workdir_canonical)
    }

    #[cfg(not(target_os = "windows"))]
    if _caps.path_covered(&workdir_canonical) {
        Ok(workdir_canonical)
    } else {
        Ok(std::path::PathBuf::from("/"))
    }
}

#[cfg(target_os = "windows")]
fn argv_text_view(argv: &[std::ffi::OsString]) -> Result<Vec<String>> {
    Ok(crate::command_display::display_argv_escaped(argv))
}

#[cfg(not(target_os = "windows"))]
fn argv_text_view(argv: &[std::ffi::OsString]) -> Result<Vec<String>> {
    crate::command_display::argv_to_strings_strict(argv)
}

fn recommended_builtin_profile(program: &Path) -> Option<&'static str> {
    let name = program.file_name()?.to_str()?;
    match name {
        "claude" => Some("claude-code"),
        "codex" => Some("codex"),
        "opencode" => Some("opencode"),
        "openclaw" => Some("openclaw"),
        "swival" => Some("swival"),
        // D-04: engine IS the profile — map aider.exe to the aider built-in.
        "aider" | "aider.exe" => Some("aider"),
        _ => None,
    }
}

pub(crate) fn execute_sandboxed(plan: LaunchPlan) -> Result<()> {
    let LaunchPlan {
        program,
        cmd_args,
        mut caps,
        loaded_secrets,
        // Plan 18.1-03 G-06: kept as owned local binding so downstream
        // `SupervisedRuntimeContext.loaded_profile: Option<&Profile>`
        // reference lives for the entire execute_sandboxed scope (which is
        // also the process lifetime — execute_supervised_runtime does not
        // return until the child exits, and the caller std::process::exit's).
        loaded_profile,
        flags,
    } = plan;
    let rollback = &flags.rollback;
    let trust = &flags.trust;
    let network = &flags.network;
    let session = &flags.session;

    if let Some(blocked) =
        config::check_blocked_command(&program, caps.allowed_commands(), caps.blocked_commands())?
    {
        return Err(NonoError::BlockedCommand {
            command: blocked,
            reason: "This command is blocked by default due to destructive potential. 
                     Use --allow-command to override if you understand the risks."
                .to_string(),
        });
    }

    // D-14 (#1521): the launch argv stays OS-native end to end.
    let command_os: Vec<std::ffi::OsString> = std::iter::once(program.clone())
        .chain(cmd_args.iter().cloned())
        .collect();
    // Text view of the argv for audit / receipt / session metadata / diagnostics
    // ONLY. Windows: the single escaped representation (total, never alters the
    // launch). Unix: the exec path takes `String`s, so a non-UTF-8 argument is
    // refused here with a clear error rather than lossily substituted.
    let command: Vec<String> = argv_text_view(&command_os)?;

    if command.is_empty() {
        return Err(NonoError::NoCommand);
    }

    let resolved_program = exec_strategy::resolve_program(&command_os[0])?;
    let known_builtin_profile = recommended_builtin_profile(&resolved_program);
    let recommended_profile = if flags.session.profile_name.is_none() {
        known_builtin_profile
    } else {
        None
    };

    let recommended_program_name = resolved_program
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(&command[0]);

    if let Some(profile) = recommended_profile {
        output::print_profile_hint(recommended_program_name, profile, flags.silent);
    }
    // Derive plain domain strings and endpoint state from Vec<AllowDomainEntry>.
    // domain_endpoints captures WithEndpoints entries for the capability state file;
    // plain_allowed_domains is the flat domain list for the allowed_domains field.
    // Upstream 72bcfd66: allow_domain now lives inside NetworkIntent::ProxyFiltered(opts).
    let allow_domain_entries: &[crate::profile::AllowDomainEntry] = flags
        .network
        .proxy_options()
        .map(|opts| opts.allow_domain.as_slice())
        .unwrap_or(&[]);
    let domain_endpoints: Vec<DomainEndpointState> = allow_domain_entries
        .iter()
        .filter_map(|entry| {
            if let AllowDomainEntry::WithEndpoints { domain, endpoints } = entry {
                Some(DomainEndpointState {
                    domain: domain.clone(),
                    endpoints: endpoints
                        .iter()
                        .map(|e| EndpointRuleState {
                            method: e.method.clone(),
                            path: e.path.clone(),
                        })
                        .collect(),
                })
            } else {
                None
            }
        })
        .collect();
    let plain_allowed_domains: Vec<String> = allow_domain_entries
        .iter()
        .map(|e| e.domain().to_string())
        .collect();
    let denied_domains: &[String] = flags
        .network
        .proxy_options()
        .map(|opts| opts.deny_domain.as_slice())
        .unwrap_or(&[]);
    let cap_file = write_capability_state_file(
        &caps,
        &flags.bypass_protection_paths,
        &flags.deny_paths,
        &plain_allowed_domains,
        denied_domains,
        &domain_endpoints,
        flags.silent,
    );
    let cap_file_path = cap_file.as_ref().cloned().unwrap_or_else(|| {
        #[cfg(target_os = "windows")]
        return std::path::PathBuf::from("NUL");
        #[cfg(not(target_os = "windows"))]
        return std::path::PathBuf::from("/dev/null");
    });

    for secret in &loaded_secrets {
        if exec_strategy::is_dangerous_env_var(&secret.env_var) {
            return Err(NonoError::ConfigParse(format!(
                "secret mapping targets dangerous environment variable: {}",
                secret.env_var
            )));
        }
    }

    let strategy = flags.strategy;

    if matches!(strategy, exec_strategy::ExecStrategy::Supervised) {
        output::print_supervised_info(flags.silent, rollback.requested, network.is_proxy_active());
    }

    // Fail-secure guard (D-02): if the user's intent is proxy-only mode
    // (caps were set to ProxyOnly by a profile or credential path at
    // capability_ext.rs:535) but the network intent has no active proxy (no network
    // profile, no credentials, no upstream proxy — see proxy_runtime.rs),
    // the sandboxed process would have no proxy to route traffic through.
    // Fail before `start_proxy_runtime` and before any WFP/sandbox activation.
    // Upstream 72bcfd66: check intent.is_proxy_active() instead of proxy.active.
    if matches!(caps.network_mode(), nono::NetworkMode::ProxyOnly { .. })
        && !network.is_proxy_active()
    {
        return Err(NonoError::SandboxInit(
            "Cannot use proxy-only mode without a network profile or credential configuration."
                .to_string(),
        ));
    }

    // Phase 126.1: agent-key session launch (Windows `nono run` with an agent
    // profile). Order is load-bearing and fail-closed: validate the injection
    // FQDNs against the final allowlist -> session directory -> mint -> proxy
    // with session routes (see `agent_session::prepare_agent_launch`). A
    // failure at any step refuses the launch; a minted key is revoked by the
    // guard's Drop. Ordinary runs (`flags.agent == None`) are untouched.
    #[cfg(windows)]
    let prepared_agent: Option<exec_strategy::agent_session::PreparedAgentLaunch> =
        match flags.agent.as_ref() {
            Some(req) => {
                let allowed_hosts = crate::proxy_runtime::resolve_allowed_hosts(network)?;
                let mut steps = exec_strategy::agent_session::ProductionSteps {
                    caps: &mut caps,
                    network,
                };
                Some(exec_strategy::agent_session::prepare_agent_launch(
                    &mut steps,
                    req,
                    flags.session.session_id.as_str(),
                    &allowed_hosts,
                )?)
            }
            None => None,
        };
    // Split so the guard can be `finish`ed independently of the rest.
    #[cfg(windows)]
    let (mut agent_guard, agent_ctx, agent_record_env, agent_proxy) = match prepared_agent {
        Some(p) => (Some(p.guard), Some(p.context), p.record_env, Some(p.proxy)),
        None => (None, None, Vec::new(), None),
    };
    // D-13 defense in depth: the launch resolver already refuses agent
    // profiles off Windows; never launch one here either.
    #[cfg(not(windows))]
    if flags.agent.is_some() {
        crate::profile::agent::agent_platform_check(false, true)?;
    }

    // D-03: proxy start mutates the caps (network mode, socket isolation), so
    // it goes through `revalidate_in_place`, which re-runs the deny check.
    // The agent path already started its (session-route) proxy above.
    #[cfg(windows)]
    let active_proxy = match agent_proxy {
        Some(proxy) => proxy,
        None => start_ordinary_proxy(network, &mut caps)?,
    };
    #[cfg(not(windows))]
    let active_proxy = start_ordinary_proxy(network, &mut caps)?;
    let proxy_env_vars = active_proxy.env_vars;
    let proxy_handle = active_proxy.handle;

    // AUD-04 bilateral gate: if override audit metadata was passed via
    // --override-audit, the PolicyOverrideVerified event MUST be committed to
    // the SecurityEventLayer HMAC chain BEFORE the sandboxed child spawns.
    // An override that cannot emit its audit record is blocked — never silently
    // applied (D-02 bilateral gate; AUD-04 fail-closed).
    //
    // flags.override_audit is Option<OverrideAuditMeta> — already decoded from
    // base64url-JSON in prepare_run_launch_plan (DECODE-ONCE, Plan 92-03 Task 1).
    // No base64/JSON decode here.
    //
    // Placement: AFTER start_proxy_runtime (line above) and BEFORE
    // apply_pre_fork_sandbox (line below) — this is the narrowest window in
    // which the child process has never been spawned (Pitfall 3 in 92-RESEARCH.md).
    if let Some(ref meta) = flags.override_audit {
        // SECURITY_LAYER is an OnceLock<SecurityEventLayer> set by init_tracing
        // (Plan 92-03 Task 2 / RESEARCH.md OQ-1 resolution).
        let emit_result = crate::telemetry::SECURITY_LAYER
            .get()
            .ok_or_else(|| {
                NonoError::SandboxInit(
                    "override audit emission failed \
                     — SecurityEventLayer not initialized (AUD-04)"
                        .to_string(),
                )
            })?
            .emit_override_event(
                &crate::telemetry::SecurityEventType::PolicyOverrideVerified,
                &meta.jti,
                &meta.kms_key_id,
                meta.zt_audit_hash.as_deref(),
            );
        match emit_result {
            Ok(_chain_head) => {
                // Chain advanced — spawn may proceed.
            }
            Err(e) => {
                return Err(NonoError::SandboxInit(format!(
                    "override audit emission failed \
                     — aborting before spawn (AUD-04): {e}"
                )));
            }
        }
    }

    let current_dir = execution_start_dir(&flags.workdir, &caps)?;

    // AUD-03 SHA-256 portion (upstream 02ee0bd1): capture the canonical
    // path + SHA-256 of the executable BEFORE sandbox apply so the audit
    // trail commits to exactly the bytes the supervisor handed off. Only
    // computed for Supervised strategy (Direct/Monitor record nothing).
    // Hash failure is non-fatal for the launch path: `crate::exec_identity::compute`
    // bubbles `NonoError::CommandExecution`; we propagate that so the user
    // sees a concrete diagnostic rather than running with no audit identity.
    let executable_identity = if matches!(strategy, exec_strategy::ExecStrategy::Supervised) {
        Some(compute_executable_identity(&resolved_program)?)
    } else {
        None
    };

    // WR-04: session hooks run outside the sandbox. Compute the set of roots
    // the sandboxed agent can write to (session workdir + every write grant)
    // BEFORE the sandbox is applied, and fail closed at launch when a hook
    // under one of them carries no pinned sha256. The same scope is
    // re-checked before each hook execution.
    let hook_scope = hook_integrity::HookWriteScope::from_capabilities(&flags.workdir, &caps);
    if flags.session_hooks.before.is_some() || flags.session_hooks.after.is_some() {
        hook_integrity::enforce_hook_pins(&flags.session_hooks, &current_dir, &hook_scope)?;
    }

    apply_pre_fork_sandbox(strategy, &caps, flags.silent)?;

    // Session id shared across before- and after-hook so paired setup/teardown
    // scripts see the same NONO_SESSION_ID. Only allocated when at least one
    // hook is configured.
    let hook_session_id: Option<String> =
        (flags.session_hooks.before.is_some() || flags.session_hooks.after.is_some()).then(|| {
            std::env::var(DETACHED_SESSION_ID_ENV)
                .ok()
                .filter(|id| !id.is_empty())
                .unwrap_or_else(session::generate_session_id)
        });

    // ---- Before-hook execution ----
    // FORK DIVERGENCE (D-01/D-03): ? propagates Err (session aborts).
    // Upstream daa55c8 warns and continues (fail-open); fork propagates Err (fail-closed).
    let mut hook_env_vars_owned: Vec<(String, String)> = if let Some((before, session_id)) = flags
        .session_hooks
        .before
        .as_ref()
        .zip(hook_session_id.as_deref())
    {
        #[cfg(unix)]
        {
            // FORK DIVERGENCE (D-01/D-03): ? propagates Err, not warn-and-continue
            hook_runtime::execute_before_hook(before, session_id, &current_dir, &hook_scope)?
        }
        #[cfg(windows)]
        {
            // FORK DIVERGENCE (D-01/D-03): ? propagates Err, not warn-and-continue
            hook_runtime_windows::execute_before_hook(
                before,
                session_id,
                &current_dir,
                &hook_scope,
            )?
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = (before, session_id);
            Vec::new()
        }
    } else {
        Vec::new()
    };

    // Generate per-session runtime capability expansion credentials BEFORE
    // building `env_vars` so the owned strings outlive the `ExecConfig`.
    //
    // `NONO_SESSION_TOKEN`: 32 random bytes, hex-encoded (64 chars). This is
    // the secret the sandboxed child must echo back on every
    // `RequestCapability` message; the supervisor validates it in constant
    // time before invoking any approval backend.
    //
    // `NONO_SUPERVISOR_PIPE`: rendezvous file path where the supervisor
    // capability pipe server binds. Unique per session id to avoid collisions.
    //
    // Never log `windows_session_token`.
    #[cfg(target_os = "windows")]
    let windows_session_token: String = {
        let mut bytes = [0u8; 32];
        getrandom::fill(&mut bytes).map_err(|e| {
            NonoError::SandboxInit(format!("Failed to generate session token: {e}"))
        })?;
        bytes
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    };
    #[cfg(target_os = "windows")]
    let windows_cap_pipe_path: std::path::PathBuf =
        std::env::temp_dir().join(format!("nono-cap-{}.pipe", flags.session.session_id));
    #[cfg(target_os = "windows")]
    let windows_cap_pipe_path_str: String = windows_cap_pipe_path.to_string_lossy().into_owned();

    let mut env_vars: Vec<(&str, &str)> = loaded_secrets
        .iter()
        .map(|secret| (secret.env_var.as_str(), secret.value.as_str()))
        .collect();
    for (key, value) in &proxy_env_vars {
        env_vars.push((key.as_str(), value.as_str()));
    }
    // REQ-END-25 / D-06: where the child finds its receipt and agent record.
    #[cfg(windows)]
    for (key, value) in &agent_record_env {
        env_vars.push((key.as_str(), value.as_str()));
    }
    #[cfg(target_os = "windows")]
    {
        env_vars.push(("NONO_SESSION_TOKEN", windows_session_token.as_str()));
        env_vars.push(("NONO_SUPERVISOR_PIPE", windows_cap_pipe_path_str.as_str()));
    }

    // Hook env vars have lowest priority: prepend so secrets and proxy override.
    for (key, value) in hook_env_vars_owned.iter().rev() {
        env_vars.insert(0, (key.as_str(), value.as_str()));
    }
    // Note: hook_env_vars_owned values are zeroized after config is dropped below,
    // once the &str borrows in env_vars are no longer live (CLAUDE.md §Memory,
    // T-58-02-08). Inline zeroize here would conflict with the outstanding &str
    // references inserted into env_vars.

    #[cfg(not(target_os = "windows"))]
    let threading = select_threading_context(
        !loaded_secrets.is_empty(),
        network.is_proxy_active(),
        trust.scan_performed,
        trust.interception_active,
    );

    #[cfg(not(target_os = "windows"))]
    info!(
        "Executing with strategy: {:?}, threading: {:?}",
        strategy, threading
    );

    #[cfg(target_os = "windows")]
    info!("Executing with strategy: {:?}", strategy);

    #[cfg(target_os = "linux")]
    let seccomp_proxy_fallback = {
        let needs_proxy = matches!(caps.network_mode(), nono::NetworkMode::ProxyOnly { .. });
        if needs_proxy && nono::is_wsl2() {
            let needs_seccomp_fallback = !Sandbox::detect_abi()
                .ok()
                .is_some_and(|abi| abi.has_network());
            if needs_seccomp_fallback {
                match flags.wsl2_proxy_policy {
                    crate::profile::Wsl2ProxyPolicy::Error => {
                        return Err(NonoError::SandboxInit(
                            "WSL2: proxy-only network mode cannot be kernel-enforced. 
                             seccomp user notification returns EBUSY on WSL2 and Landlock V4 
                             (per-port TCP filtering) is not available on this kernel.


                             The sandboxed process would be able to bypass the credential proxy 
                             and open arbitrary outbound connections.


                             To allow degraded execution (credential proxy without network lockdown), 
                             set wsl2_proxy_policy: \"insecure_proxy\" in your profile's security config.


                             See: https://nono.sh/docs/cli/internals/wsl2"
                                .to_string(),
                        ));
                    }
                    crate::profile::Wsl2ProxyPolicy::InsecureProxy => {
                        eprintln!(
                            "  [nono] WARNING: WSL2 insecure proxy mode — credential proxy active 
                             but network is NOT kernel-enforced. The sandboxed process can bypass 
                             the proxy and open arbitrary outbound connections."
                        );
                    }
                }
            }
            false
        } else {
            // UNIXP-03 (#1631): on native Linux the ProxyOnly destination
            // check always runs, even where Landlock V4 can filter TCP ports.
            seccomp_proxy_fallback_required(needs_proxy, false)
        }
    };

    #[cfg(target_os = "linux")]
    if flags.af_unix_mediation.is_pathname() && nono::sandbox::is_wsl2() {
        return Err(NonoError::SandboxInit(
            "WSL2: linux.af_unix_mediation = \"pathname\" requires seccomp user notification, \
             but WSL2 reports EBUSY for seccomp notify listeners. Disable AF_UNIX mediation or \
             run on native Linux."
                .to_string(),
        ));
    }

    // Phase 112 SEC-03 (adapted from upstream a3243907, #1284): NVIDIA GPU
    // thread-name mediation (proc_comm_notify) also requires seccomp user
    // notification, which is unavailable under WSL2.
    #[cfg(target_os = "linux")]
    if flags.proc_comm_notify && nono::sandbox::is_wsl2() {
        return Err(NonoError::SandboxInit(
            "WSL2: NVIDIA GPU thread-name mediation requires seccomp user notification, \
             but WSL2 reports EBUSY for seccomp notify listeners. Disable --allow-gpu or run \
             on native Linux."
                .to_string(),
        ));
    }

    // ignored_denial_paths and suppressed_system_service_operations are now
    // carried through flags.ignored_denial_paths and
    // flags.suppressed_system_service_operations (populated from PreparedSandbox
    // via cc21229f / Plan 70-01 C3). No local computation needed.

    #[cfg(not(target_os = "windows"))]
    let config = exec_strategy::ExecConfig {
        command: &command,
        resolved_program: &resolved_program,
        caps: &caps,
        env_vars,
        cap_file: cap_file.as_deref(),
        current_dir: &current_dir,
        no_diagnostics: flags.no_diagnostics || flags.silent,
        diagnostics_json: flags.diagnostics_json,
        proxy_diagnostics: proxy_handle.as_ref().and_then(|handle| {
            let diagnostics = handle.diagnostics();
            if diagnostics.is_empty() {
                None
            } else {
                Some(diagnostics)
            }
        }),
        threading,
        protected_paths: &trust.protected_paths,
        profile_save_base: flags
            .session
            .profile_name
            .as_deref()
            .or(recommended_profile),
        ignored_denial_paths: &flags.ignored_denial_paths,
        suppressed_system_service_operations: &flags.suppressed_system_service_operations,
        startup_timeout: flags
            .startup_timeout_secs
            .filter(|&secs| secs > 0)
            .map(|secs| exec_strategy::StartupTimeoutConfig {
                timeout: Duration::from_secs(secs),
                program: recommended_program_name,
                recommended_profile: known_builtin_profile,
            }),
        capability_elevation: flags.capability_elevation,
        #[cfg(target_os = "linux")]
        seccomp_proxy_fallback,
        #[cfg(target_os = "linux")]
        af_unix_mediation: flags.af_unix_mediation,
        #[cfg(target_os = "linux")]
        proc_comm_notify: flags.proc_comm_notify,
        allowed_env_vars: flags.allowed_env_vars,
        denied_env_vars: flags.denied_env_vars,
        set_vars: flags.set_vars.unwrap_or_default(),
    };
    // Plan 62-12 (F-62-UAT-05 redesign): the SINGLE per-run identifier for the
    // WFP-enforced broker-no-PTY arm is the AppContainer moniker
    // `nono.session.<uuid>`. From it we deterministically derive the package SID
    // (`S-1-15-2-*`) — the value the WFP filter keys on AND the value the DACL
    // guard grants to the AppContainer child. The name flows to the broker via
    // `--app-container-name`, where it derives the SAME package SID for the
    // lowbox `SECURITY_CAPABILITIES`. Never two ids for the AppContainer arm.
    //
    // `session_sid` (the synthetic `S-1-5-117-*`) is RETAINED for the legacy,
    // non-broker `WriteRestricted` arm only (the package SID is NOT a restricting
    // SID). The two arms are mutually exclusive (BrokerLaunchNoPty XOR
    // WriteRestricted), so the synthetic SID and package SID never coexist on a
    // single child.
    //
    // FAIL-CLOSED: if the package SID cannot be derived, the run aborts here
    // rather than launching a child whose WFP filter would match nothing.
    #[cfg(target_os = "windows")]
    let windows_app_container_name = exec_strategy::generate_app_container_name();
    #[cfg(target_os = "windows")]
    let windows_package_sid = {
        let psid = nono::derive_app_container_sid(&windows_app_container_name)?;
        nono::package_sid_to_string(&psid)?
    };
    // Phase 73 D-04 (MARK-01): register the minted AppContainer package SID into
    // the per-run AgentRegistry at spawn time. This is the SHIPPING-path proof of
    // SC1 ("a launched agent is marked"): the moment a BrokerLaunchNoPty agent's
    // package SID is derived, the launcher records it in its private authorization
    // set. The registry is per-run, in-memory, single-launch (CONTEXT.md "Deferred
    // Ideas" — persistence + cross-process sharing are Phase 74's daemon). It is
    // created fresh here and dropped when the run completes. `Arc<Mutex<_>>` matches
    // the threading shape Phase 74 will consume over the cap pipe (RESEARCH.md Open
    // Question 3 RESOLVED). The insert uses `.clone()` so `windows_package_sid`
    // remains available for the `ExecConfig.package_sid` move below.
    #[cfg(target_os = "windows")]
    let agent_registry = std::sync::Arc::new(std::sync::Mutex::new(nono::AgentRegistry::new()));
    #[cfg(target_os = "windows")]
    {
        agent_registry
            .lock()
            .map_err(|_| nono::NonoError::SandboxInit("AgentRegistry mutex poisoned".into()))?
            .insert(windows_package_sid.clone());
    }
    // Plan 71-04 Task 2 (D-07/ENG-02): resolve interpreter bare names from
    // the profile's `windows_interpreters` to absolute paths (shebang assist
    // ∪ PATH), then thread the resolved set into ExecConfig for the coverage
    // gate in `prepare_live_windows_launch`. Fail-secure: unresolved names
    // pass through as-is so the gate names them in the refusal message.
    #[cfg(target_os = "windows")]
    let windows_resolved_interpreters: Vec<std::path::PathBuf> = {
        let declared: &[String] = loaded_profile
            .as_ref()
            .map(|p| p.windows_interpreters.as_slice())
            .unwrap_or(&[]);
        exec_strategy::resolve_interpreter_paths(&resolved_program, declared)
    };
    #[cfg(target_os = "windows")]
    let config = exec_strategy::ExecConfig {
        command: &command_os,
        resolved_program: &resolved_program,
        caps: &caps,
        env_vars,
        cap_file: cap_file.as_deref(),
        current_dir: &current_dir,
        // Synthetic SID for the legacy WriteRestricted arm (mutually exclusive
        // with the AppContainer arm). The WFP request + DACL guard read the
        // package SID below, NOT this field.
        session_sid: Some(exec_strategy::generate_session_sid()),
        app_container_name: Some(windows_app_container_name),
        package_sid: Some(windows_package_sid),
        interactive_shell: flags.interactive_shell,
        session_token: Some(windows_session_token.clone()),
        cap_pipe_rendezvous_path: Some(windows_cap_pipe_path.clone()),
        allowed_env_vars: flags.allowed_env_vars.clone(),
        denied_env_vars: flags.denied_env_vars.clone(),
        // Phase 51 D-02: source from profile.windows_low_il_broker.
        // loaded_profile is in scope (LaunchPlan destructure at line ~114).
        // is_some_and(...) is fail-safe: no profile → false → WriteRestricted
        // (existing non-PTY supervised behavior preserved, no security downgrade).
        prefers_low_il_broker: loaded_profile
            .as_ref()
            .is_some_and(|p| p.windows_low_il_broker),
        // Plan 71-04 Task 2: resolved interpreter paths (D-07).
        interpreters: windows_resolved_interpreters,
        // Phase 126.1: the key-free agent carrier; `None` for every non-agent
        // session.
        agent_session: agent_ctx,
    };

    // Resource limits are now kernel-enforced on Linux (cgroup v2) and macOS
    // (setrlimit). The old "not enforced on linux/macos" warnings were removed
    // in Phase 25 Plan 01. Enforcement is wired inside execute_direct and
    // execute_supervised_runtime via apply_resource_limits_unix.

    match strategy {
        exec_strategy::ExecStrategy::Direct => {
            #[cfg(target_os = "windows")]
            {
                let direct_result = exec_strategy::execute_direct(
                    &config,
                    &flags.resource_limits,
                    Some(flags.session.session_id.as_str()),
                );
                // D-10: revoke on Ok AND Err, before the after-hook and exit.
                finish_agent_session(&mut agent_guard, *direct_result.as_ref().unwrap_or(&-1));
                let exit_code = direct_result?;
                cleanup_capability_state_file(&cap_file_path);
                // Drop config before after-hook: config holds &str borrows into
                // hook_env_vars_owned (via env_vars field). Dropping config here releases
                // those borrows so hook_env_vars_owned remains available for zeroize.
                drop(config);

                // ---- After-hook execution (Windows Direct) ----
                // Windows Direct collects an exit code and calls std::process::exit —
                // it does NOT exec-replace the process, so the after-hook CAN and MUST
                // run here. Fail-closed (D-01/D-04): ? propagates Err so non-zero hook
                // exit is surfaced. Mirror the Supervised branch after-hook dispatch.
                //
                // FORK DIVERGENCE (D-04): ? propagates Err so CI sees non-zero exit.
                // Upstream daa55c8 warns and swallows (fail-open); fork propagates Err.
                if let Some((after, session_id)) = flags
                    .session_hooks
                    .after
                    .as_ref()
                    .zip(hook_session_id.as_deref())
                {
                    // FORK DIVERGENCE (D-01/D-04): ? propagates Err, not warn-and-continue
                    hook_runtime_windows::execute_after_hook(
                        after,
                        session_id,
                        &current_dir,
                        exit_code,
                        &hook_scope,
                    )?;
                }

                // Zeroize hook env-var values after injection; values may be credentials (CLAUDE.md §Memory).
                // config is dropped above so &str borrows into hook_env_vars_owned are no longer live.
                for (_, value) in &mut hook_env_vars_owned {
                    value.zeroize();
                }
                drop(loaded_secrets);
                std::process::exit(exit_code);
            }
            #[cfg(not(target_os = "windows"))]
            {
                // ---- After-hook guard (Unix Direct) ----
                // On Unix, execute_direct calls execvp() which REPLACES the current process.
                // There is no opportunity to run an after-hook after exec. This is an
                // inherent limitation of the Direct strategy on Unix.
                //
                // FAIL CLOSED (D-01/D-04): if the profile defines an after-hook AND the
                // selected strategy is Direct on a non-Windows target, abort BEFORE exec
                // with a clear error. Silently dropping the after-hook violates the
                // fail-closed invariant and misrepresents the feature's guarantee.
                //
                // Before-hooks are unaffected: they run on the common path (pre-match) and
                // complete before exec. Only after-hooks are structurally impossible here.
                if flags.session_hooks.after.is_some() {
                    return Err(NonoError::ConfigParse(
                        "after-hooks are not supported with the Direct execution strategy on Unix \
                         because it replaces the process via exec and never returns. \
                         Use the default supervised/monitor strategy (omit --direct) \
                         to enable after-hook execution."
                            .to_string(),
                    ));
                }

                exec_strategy::execute_direct(
                    &config,
                    // Phase 25-01: kernel-level resource enforcement (Linux cgroup v2, macOS setrlimit).
                    #[cfg(any(target_os = "linux", target_os = "macos"))]
                    &flags.resource_limits,
                    #[cfg(any(target_os = "linux", target_os = "macos"))]
                    flags.session.session_id.as_str(),
                )?;
                unreachable!("execute_direct only returns on error");
            }
        }
        exec_strategy::ExecStrategy::Supervised => {
            let supervised_result = execute_supervised_runtime(SupervisedRuntimeContext {
                config: &config,
                caps: &caps,
                command: &command,
                capability_elevation: flags.capability_elevation,
                session,
                rollback,
                trust,
                network,
                proxy_handle: proxy_handle.as_ref(),
                executable_identity: executable_identity.as_ref(),
                // audit_signer is created inside execute_supervised_runtime from
                // rollback.audit_sign_key (fork pattern: signer lifetime is local to
                // execute_supervised_runtime, not pre-computed by execution_runtime).
                audit_signer: None,
                redaction_policy: &flags.redaction_policy,
                silent: flags.silent,
                resource_limits: &flags.resource_limits,
                // Plan 18.1-03 G-06: pass a reference to the owned
                // `loaded_profile` binding so `execute_supervised_runtime`
                // can call `Profile::resolve_aipc_allowlist()` at Windows
                // `SupervisorConfig` construction time.
                loaded_profile: loaded_profile.as_ref(),
            });
            // D-10: revoke on Ok AND Err, before the after-hook and exit.
            #[cfg(windows)]
            finish_agent_session(&mut agent_guard, *supervised_result.as_ref().unwrap_or(&-1));
            let exit_code = supervised_result?;

            // ---- After-hook execution ----
            // FORK DIVERGENCE (D-04): ? propagates Err so CI sees non-zero exit.
            // Upstream daa55c8 warns and swallows (fail-open); fork propagates Err (fail-closed).
            if let Some((after, session_id)) = flags
                .session_hooks
                .after
                .as_ref()
                .zip(hook_session_id.as_deref())
            {
                #[cfg(unix)]
                // FORK DIVERGENCE (D-01/D-03): ? propagates Err, not warn-and-continue
                hook_runtime::execute_after_hook(
                    after,
                    session_id,
                    &current_dir,
                    exit_code,
                    &hook_scope,
                )?;
                #[cfg(windows)]
                // FORK DIVERGENCE (D-01/D-03): ? propagates Err, not warn-and-continue
                hook_runtime_windows::execute_after_hook(
                    after,
                    session_id,
                    &current_dir,
                    exit_code,
                    &hook_scope,
                )?;
                #[cfg(not(any(unix, windows)))]
                {
                    let _ = (after, session_id, exit_code);
                }
            }

            cleanup_capability_state_file(&cap_file_path);
            drop(config);
            // Zeroize hook env-var values after injection; values may be credentials (CLAUDE.md §Memory).
            // config is dropped above so &str borrows into hook_env_vars_owned are no longer live.
            for (_, value) in &mut hook_env_vars_owned {
                value.zeroize();
            }
            drop(loaded_secrets);
            std::process::exit(exit_code);
        }
    }
}

fn write_capability_state_file(
    caps: &CapabilitySet,
    bypass_protection_paths: &[std::path::PathBuf],
    deny_paths: &[std::path::PathBuf],
    allowed_domains: &[String],
    denied_domains: &[String],
    domain_endpoints: &[DomainEndpointState],
    silent: bool,
) -> Option<std::path::PathBuf> {
    let state = sandbox_state::SandboxState::from_caps_with_denies(
        caps,
        bypass_protection_paths,
        deny_paths,
        allowed_domains,
        domain_endpoints,
    )
    .with_denied_domains(denied_domains);

    for _ in 0..8 {
        let cap_file = next_capability_state_file_path();
        match state.write_to_file(&cap_file) {
            Ok(()) => return Some(cap_file),
            Err(NonoError::ConfigWrite { source, .. })
                if source.kind() == std::io::ErrorKind::AlreadyExists =>
            {
                continue;
            }
            Err(e) => {
                error!(
                    "Failed to write capability state file: {}. 
                     Sandboxed processes will not be able to query their own capabilities using 'nono why --self'.",
                    e
                );
                if !silent {
                    eprintln!(
                        "  WARNING: Capability state file could not be written.
  
                         The sandbox is active, but 'nono why --self' will not work inside this sandbox."
                    );
                }
                return None;
            }
        }
    }

    error!(
        "Failed to allocate a unique capability state file after repeated collisions. 
         Sandboxed processes will not be able to query their own capabilities using 'nono why --self'."
    );
    if !silent {
        eprintln!(
            "  WARNING: Capability state file could not be written.
  
             The sandbox is active, but 'nono why --self' will not work inside this sandbox."
        );
    }
    None
}

/// Whether the ProxyOnly seccomp destination check must run. Always true on
/// native Linux (upstream #1631); WSL2 is handled by its own policy branch.
#[cfg(target_os = "linux")]
fn seccomp_proxy_fallback_required(needs_proxy: bool, is_wsl2: bool) -> bool {
    needs_proxy && !is_wsl2
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::{compute_executable_identity, recommended_builtin_profile};
    use sha2::{Digest, Sha256};
    use std::fs;
    use std::path::Path;

    /// D-14: the audit / receipt text view of a non-Unicode argv is total on
    /// Windows and carries the escaped form (never a U+FFFD substitute); the
    /// launch argv is a separate `OsString` vector and is not touched.
    #[cfg(target_os = "windows")]
    #[test]
    fn argv_text_view_escapes_unpaired_surrogate_and_never_fails() {
        use std::os::windows::ffi::OsStringExt;
        let bad = std::ffi::OsString::from_wide(&[0x61, 0xD800, 0x62]);
        let argv = vec![std::ffi::OsString::from("prog"), bad.clone()];
        let text = super::argv_text_view(&argv).expect("windows text view is total");
        assert_eq!(text, vec!["prog".to_string(), "a\\u{D800}b".to_string()]);
        assert!(
            text.iter().all(|a| !a.contains('\u{FFFD}')),
            "no lossy substitution may appear in audit text"
        );
        assert_eq!(argv[1], bad, "launch argv must be untouched");
    }

    /// D-14: on Unix a non-UTF-8 argument is refused (parity with the former
    /// clap rejection), never lossily substituted.
    #[cfg(unix)]
    #[test]
    fn argv_text_view_refuses_non_utf8_on_unix() {
        use std::os::unix::ffi::OsStringExt;
        let argv = vec![
            std::ffi::OsString::from("prog"),
            std::ffi::OsString::from_vec(vec![0x61, 0xFF]),
        ];
        let err = super::argv_text_view(&argv).expect_err("non-UTF-8 must be refused");
        assert!(err.to_string().contains("argument 1"), "{err}");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn proxy_fallback_required_for_proxy_only_on_native_linux() {
        assert!(super::seccomp_proxy_fallback_required(true, false));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn proxy_fallback_not_required_when_not_proxy_only() {
        assert!(!super::seccomp_proxy_fallback_required(false, false));
        assert!(!super::seccomp_proxy_fallback_required(false, true));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn proxy_fallback_not_required_on_wsl2() {
        // WSL2 cannot use seccomp notify (EBUSY); its policy branch is separate.
        assert!(!super::seccomp_proxy_fallback_required(true, true));
    }

    /// D-03 behavioral test: before-hook returning Err must propagate to the caller.
    ///
    /// This test verifies the fail-closed ? propagation at the hook dispatch level
    /// (execute_before_hook). Full execute_sandboxed integration requires a
    /// complete LaunchPlan which is not feasible in a unit test; however, the
    /// dispatch code in execute_sandboxed uses `?` which is the same propagation
    /// mechanism tested here. This test provides the behavioral guarantee that a
    /// before-hook returning Err causes the caller to see Err (D-03).
    ///
    /// On Unix: calls execute_before_hook with a script that exits 1 → asserts Err.
    /// On Windows: the stub returns Ok; the full test fires on Unix CI.
    #[test]
    #[cfg(unix)]
    fn test_execute_sandboxed_before_hook_err_aborts_session() {
        use crate::hook_runtime;
        use crate::profile;
        use std::os::unix::fs::PermissionsExt;
        use tempfile::TempDir;

        let (_lock, _env, _home) = {
            let lock = match crate::test_env::ENV_LOCK.lock() {
                Ok(g) => g,
                Err(poisoned) => poisoned.into_inner(),
            };
            let home = TempDir::new().unwrap();
            let home_str = home.path().to_str().unwrap();
            let env = crate::test_env::EnvVarGuard::set_all(&[("HOME", home_str)]);
            (lock, env, home)
        };

        let dir = TempDir::new().unwrap();
        let script = dir.path().join("fail.sh");
        std::fs::write(&script, "#!/bin/sh\nexit 1\n").unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

        let hook = profile::SessionHook {
            script: script.clone(),
            timeout_secs: Some(5),
            sha256: None,
            source_pack: None,
        };

        // D-03: before-hook Err propagates to the caller (session aborts).
        // The execute_sandboxed dispatch uses ? — this test verifies the Err is
        // returned by the hook, confirming the ? will propagate it.
        let result = hook_runtime::execute_before_hook(
            &hook,
            "d03-test",
            Path::new("/tmp"),
            &crate::hook_integrity::HookWriteScope::default(),
        );
        assert!(
            result.is_err(),
            "D-03 fail-closed: before-hook exit 1 must return Err (session aborts)"
        );
    }

    #[test]
    fn recommended_builtin_profile_matches_known_agent_commands() {
        assert_eq!(
            recommended_builtin_profile(Path::new("/usr/local/bin/claude")),
            Some("claude-code")
        );
        assert_eq!(
            recommended_builtin_profile(Path::new("/usr/local/bin/codex")),
            Some("codex")
        );
        // D-04: aider.exe maps to the aider built-in profile (Windows file_name).
        // Path::file_name() only treats `\` as a separator on Windows; on Unix the
        // entire backslash string is the file name, so this case is Windows-only.
        #[cfg(windows)]
        assert_eq!(
            recommended_builtin_profile(Path::new("C:\\Users\\user\\.local\\bin\\aider.exe")),
            Some("aider")
        );
        // Bare `aider.exe` filename has no path separators, so file_name() is
        // portable — this exercises the `.exe` arm on every platform.
        assert_eq!(
            recommended_builtin_profile(Path::new("aider.exe")),
            Some("aider")
        );
        // Unix form (without .exe suffix).
        assert_eq!(
            recommended_builtin_profile(Path::new("/usr/local/bin/aider")),
            Some("aider")
        );
    }

    #[test]
    fn recommended_builtin_profile_ignores_unknown_commands() {
        assert_eq!(recommended_builtin_profile(Path::new("/usr/bin/env")), None);
    }

    #[test]
    fn compute_executable_identity_hashes_canonical_binary_bytes() {
        let dir = tempfile::tempdir().expect("tempdir");
        let binary = dir.path().join("tool");
        fs::write(&binary, b"#!/bin/sh\necho hello\n").expect("write binary");

        let identity = compute_executable_identity(&binary).expect("compute identity");
        let expected = Sha256::digest(b"#!/bin/sh\necho hello\n");

        assert_eq!(
            identity.resolved_path,
            binary.canonicalize().expect("canonical")
        );
        assert_eq!(identity.sha256.as_bytes(), &<[u8; 32]>::from(expected));
    }

    // -- Phase 126.1 plan 10: D-10 finish-before-exit, structural guards ------

    /// Byte offsets of every `process::exit(` call in `src` that is not
    /// preceded by a `finish_agent_session(` call since the previous exit site
    /// (or the start of its function, whichever is later), so one branch's
    /// finish never covers another branch's exit. Comment lines are ignored;
    /// the function boundary is the nearest preceding line that starts a `fn`
    /// item at column 0.
    fn exit_sites_missing_finish(src: &str) -> Vec<usize> {
        let mut missing = Vec::new();
        let mut window_start = 0usize;
        let mut offset = 0usize;
        for line in src.lines() {
            let trimmed = line.trim_start();
            if !trimmed.starts_with("//") {
                if line.starts_with("fn ")
                    || line.starts_with("pub fn ")
                    || line.starts_with("pub(crate) fn ")
                {
                    window_start = offset;
                }
                if line.contains("process::exit(") {
                    if !src[window_start..offset].contains("finish_agent_session(") {
                        missing.push(offset);
                    }
                    window_start = offset;
                }
            }
            offset += line.len() + 1;
        }
        missing
    }

    fn production_source() -> &'static str {
        let src = include_str!("execution_runtime.rs");
        src.split("#[cfg(test)]\n#[allow(clippy::unwrap_used)]\nmod tests")
            .next()
            .unwrap_or(src)
    }

    #[test]
    fn agent_wiring_every_exit_site_follows_a_finish_call() {
        let src = production_source();
        assert!(src.contains("process::exit("), "scan would be vacuous");
        assert_eq!(
            exit_sites_missing_finish(src),
            Vec::<usize>::new(),
            "every std::process::exit needs finish_agent_session earlier in its function"
        );
        // Both the Direct (Windows) and Supervised branches are covered.
        assert!(src.matches("finish_agent_session(&mut agent_guard").count() >= 2);
    }

    /// Perturbation: the scanner must flag an exit with no finish, and accept
    /// one that has it.
    #[test]
    fn agent_wiring_exit_scan_flags_missing_finish() {
        let bad = "fn run() {\n    let c = go();\n    std::process::exit(c);\n}\n";
        assert_eq!(exit_sites_missing_finish(bad).len(), 1);
        let good = "fn run() {\n    let c = go();\n    finish_agent_session(&mut g, c);\n    std::process::exit(c);\n}\n";
        assert!(exit_sites_missing_finish(good).is_empty());
        // A finish in a PREVIOUS function does not cover a later one.
        // One branch's finish does not cover a second exit in the same function.
        let two_exits = concat!(
            "fn a() {\n",
            "    finish_agent_session(&mut g, 0);\n",
            "    std::process::exit(0);\n",
            "    std::process::exit(1);\n",
            "}\n"
        );
        assert_eq!(exit_sites_missing_finish(two_exits).len(), 1);
        let other_fn = "fn a() {\n    finish_agent_session(&mut g, 0);\n}\nfn b() {\n    std::process::exit(1);\n}\n";
        assert_eq!(exit_sites_missing_finish(other_fn).len(), 1);
        // Commented-out exits are not sites.
        assert!(
            exit_sites_missing_finish("fn a() {\n    // std::process::exit(1)\n}\n").is_empty()
        );
    }

    /// The finish call sits directly after the run returns and before the
    /// after-hook in the Supervised branch.
    #[test]
    fn agent_wiring_finish_precedes_after_hook() {
        let src = production_source();
        let finish = src
            .find("finish_agent_session(&mut agent_guard, *supervised_result")
            .expect("supervised finish call");
        let hook = src[finish..]
            .find("hook_runtime_windows::execute_after_hook(")
            .expect("after hook after finish");
        assert!(hook > 0);
        let run = src.find("let supervised_result =").expect("run call");
        assert!(run < finish);
    }

    /// The mint gate is ordered before the proxy start in `execute_sandboxed`
    /// (the proxy needs the minted key at construction).
    #[test]
    fn agent_wiring_prepare_precedes_ordinary_proxy_start() {
        let src = production_source();
        let prepare = src.find("prepare_agent_launch(").expect("prepare call");
        let ordinary = src
            .find("start_ordinary_proxy(network, &mut caps)")
            .expect("ordinary start");
        assert!(prepare < ordinary);
    }

    /// Dry-run returns before any launch plan or mint code is reachable.
    #[test]
    fn agent_wiring_dry_run_never_reaches_mint() {
        let cmd = include_str!("command_runtime.rs");
        let dry = cmd.find("if args.dry_run {").expect("dry-run branch");
        let ret = cmd[dry..].find("return Ok(());").expect("dry-run returns") + dry;
        let region = &cmd[dry..ret];
        for needle in [
            "execute_sandboxed",
            "prepare_agent_launch",
            "mint_agent_session",
        ] {
            assert!(
                !region.contains(needle),
                "dry-run region references {needle}"
            );
        }
        for src in [
            include_str!("command_runtime.rs"),
            include_str!("output.rs"),
        ] {
            assert!(!src.contains("mint_agent_session"));
            assert!(!src.contains("prepare_agent_launch"));
        }
        // The only caller of the launch steps is execute_sandboxed.
        assert!(production_source().contains("prepare_agent_launch("));
    }
}
