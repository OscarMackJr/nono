use crate::cli::{RunArgs, SandboxArgs, ShellArgs, WrapArgs};
use crate::exec_strategy;
use crate::execution_runtime::execute_sandboxed;
use crate::launch_runtime::{
    load_configured_detach_sequence, load_redaction_policy_for_profile, prepare_run_launch_plan,
    resolve_requested_workdir, ExecutionFlags, LaunchPlan, SessionLaunchOptions,
};
use crate::output;
use crate::sandbox_prepare::{
    prepare_sandbox, print_allow_launch_services_warning, validate_block_net_conflicts,
    validate_deny_domain_requires_allow_domain, validate_external_proxy_bypass,
};
use crate::theme;
#[cfg(target_os = "windows")]
use nono::Sandbox;
use nono::{NonoError, Result};
use std::ffi::OsString;
use std::path::PathBuf;
use tracing::warn;

/// Check whether the loaded profile specifies a `binary` field that should be
/// honoured. Only user-authored profiles (user overrides or file-path based)
/// are allowed to set the target binary. Pack/registry and built-in profiles
/// are not trusted to dictate which binary runs.
fn resolve_profile_binary(
    profile_name: &str,
    loaded: &crate::profile::Profile,
    silent: bool,
) -> Option<String> {
    let binary = loaded.binary.as_ref()?;

    let is_user_profile = crate::profile::is_user_override(profile_name)
        || crate::profile::is_file_path_ref(profile_name);

    if !is_user_profile {
        if !silent {
            warn!(
                "Profile '{profile_name}' specifies binary '{binary}' but is not a user profile; ignoring",
            );
        }
        return None;
    }
    Some(binary.clone())
}

/// Resolve the program to execute: if the profile specifies a `binary` field
/// (and is a user profile), use it. If the CLI also provides a trailing
/// command, warn that the profile binary takes precedence.
fn resolve_program_from_profile_or_cli(
    cli_command: &[OsString],
    loaded_profile: Option<(&str, &crate::profile::Profile)>,
    silent: bool,
) -> Result<(OsString, Vec<OsString>)> {
    let profile_binary =
        loaded_profile.and_then(|(name, prof)| resolve_profile_binary(name, prof, silent));

    if let Some(binary) = profile_binary {
        if !cli_command.is_empty() && !silent {
            crate::output::print_warning(&format!(
                "Profile specifies binary '{}'; ignoring trailing command '{}'",
                binary,
                crate::command_display::display_argv_escaped(cli_command).join(" ")
            ));
        }
        let program = OsString::from(&binary);
        Ok((program, Vec::new()))
    } else if !cli_command.is_empty() {
        let mut iter = cli_command.iter();
        let program = iter.next().ok_or(NonoError::NoCommand)?.clone();
        let cmd_args: Vec<OsString> = iter.cloned().collect();
        Ok((program, cmd_args))
    } else {
        Err(NonoError::NoCommand)
    }
}

pub(crate) fn run_sandbox(
    run_args: RunArgs,
    silent: bool,
    internal_supervisor: bool,
) -> Result<()> {
    let command = run_args.command.clone();
    // Phase 37 D-12: capture --no-auto-pull for the dry-run path so the
    // dry-run preview behaves identically to a real run with respect to
    // profile resolution (i.e. dry-run must NOT trigger auto-pull either).
    let resolve_ctx = crate::profile::ResolveContext {
        no_auto_pull: run_args.profile_resolver.no_auto_pull,
        // Phase 126.1: `nono run` is the only launcher that may carry an
        // agent profile; launch-time rules are enforced after resolution.
        allow_agent: true,
        // Plan 21 (B-WR-10): a launcher, so the profile-origin rule applies.
        inspection: false,
    };

    // D-30 (Phase 117-04): wire the --dangerous-force-wfp-ready flag to the
    // Windows WFP test-force-ready runtime setter. Both the CLI field and
    // the setter only exist when built with `--features layer-fault-injection`
    // — a default (release) build has neither, so there is nothing to guard
    // at runtime. This supersedes the prior Phase 41 NONO_TEST_HARNESS gate.
    #[cfg(all(target_os = "windows", feature = "layer-fault-injection"))]
    if run_args.sandbox.dangerous_force_wfp_ready {
        exec_strategy::set_windows_wfp_test_force_ready(true);
    }

    // Phase 117-12 (CINT-03): env-var-driven bridges so an external,
    // subprocess-spawning integration test
    // (crates/nono-cli/tests/layer_force_unavailable.rs) can arm each
    // layer's pub(crate)-only force-unavailable seam (117-06) without
    // crate-internal access — tests/*.rs files are a separate compilation
    // unit with no visibility into main.rs internals (nono-cli has no
    // [lib] target), so before this only WFP had a CLI-flag bridge. Each
    // check and the wrapper function it calls only exist when built with
    // `--features layer-fault-injection`; a default release binary reads
    // none of these env vars and contains none of the underlying
    // static/setter symbols (D-30). `NONO_` is not a stripped prefix in
    // `env_sanitization::is_dangerous_env_var`, so these are also
    // forwarded to any spawned child (relevant for the broker/daemon
    // arms) via the existing denylist-based `build_child_env`.
    #[cfg(all(target_os = "windows", feature = "layer-fault-injection"))]
    {
        if std::env::var_os("NONO_FORCE_UNAVAILABLE_RESTRICTED_TOKEN").is_some() {
            exec_strategy::force_restricted_token_test_unavailable(true);
        }
        if std::env::var_os("NONO_FORCE_UNAVAILABLE_MANDATORY_LABEL").is_some() {
            exec_strategy::force_mandatory_label_test_unavailable(true);
        }
        if std::env::var_os("NONO_FORCE_UNAVAILABLE_DACL_GRANT").is_some() {
            exec_strategy::force_dacl_grant_test_unavailable(true);
        }
        if std::env::var_os("NONO_FORCE_UNAVAILABLE_JOB_OBJECT").is_some() {
            exec_strategy::force_job_object_test_unavailable(true);
        }
    }

    // Load profile once and reuse for binary resolution and command_args.
    // Phase 37 D-12: resolve through `resolve_ctx` so `--no-auto-pull` is honored
    // on the real run path too. Using the context-free `load_profile` here made
    // this early resolution auto-pull a registry profile regardless of the flag
    // (the flag was only consulted on the dry-run branch), so a missing pack hit
    // the network instead of failing closed with the D-11 footer.
    let loaded_profile = match run_args.sandbox.profile.as_ref() {
        Some(name) => Some((
            name.clone(),
            crate::profile::load_profile_with_context(name, &resolve_ctx)?,
        )),
        None => None,
    };

    // Resolve the program: profile `binary` takes precedence over CLI trailing command.
    let (program, mut cmd_args) = resolve_program_from_profile_or_cli(
        &command,
        loaded_profile.as_ref().map(|(n, p)| (n.as_str(), p)),
        silent,
    )?;

    // Append profile command_args if applicable
    if let Some((_, ref loaded)) = loaded_profile {
        if !loaded.command_args.is_empty() {
            let all_packs_installed = packs_all_installed(&loaded.packs)?;

            if all_packs_installed || loaded.packs.is_empty() {
                let workdir = run_args
                    .sandbox
                    .workdir
                    .clone()
                    .or_else(|| std::env::current_dir().ok())
                    .unwrap_or_else(|| PathBuf::from("."));
                for arg in &loaded.command_args {
                    let expanded = crate::profile::expand_vars(arg, &workdir)?;
                    cmd_args.push(OsString::from(expanded));
                }
            }
        }
    }

    let args = run_args.sandbox.clone();

    if args.dry_run {
        let prepared =
            crate::sandbox_prepare::prepare_sandbox_with_context(&args, silent, &resolve_ctx)?;
        validate_block_net_conflicts(&args, &prepared)?;
        // D-04: fail-closed guard for a deny-only deny_domain/--deny-domain
        // configuration (D-05). Must run before prepare_proxy_launch_options
        // is ever reached — a guard on only one of the two `nono run` call
        // sites (this dry-run branch and launch_runtime.rs's real launch
        // path) is a bypass, not a guard.
        validate_deny_domain_requires_allow_domain(&args, &prepared)?;
        validate_external_proxy_bypass(&args, &prepared)?;
        // Phase 126.1: dry-run validates the agent profile and purpose with the
        // same pure rules as a real run, and NEVER mints (no client is built).
        // Plan 18: the same `resolve_run_agent_launch` (detached SHAPE) as the
        // real launch site.
        let agent_request = crate::profile::agent::resolve_run_agent_launch(
            prepared
                .loaded_profile
                .as_ref()
                .and_then(|p| p.agent.as_ref()),
            run_args.purpose.as_deref(),
            run_args.detached,
            internal_supervisor,
        )?;
        // Plan 25 (R2-B-WR-04): same location check as the real launch site.
        crate::profile::agent::validate_agent_profile_location(
            prepared.loaded_profile.as_ref(),
            &prepared.caps,
            &crate::launch_runtime::resolve_requested_workdir(
                args.workspace.as_ref().or(args.workdir.as_ref()),
            ),
        )?;
        // Plan 27 (R2-B-CR-03): same reference check as the real launch site.
        if let Some(request) = agent_request.as_ref() {
            crate::profile::agent::refuse_user_key_reuse(
                &request.agent,
                prepared.loaded_profile.as_ref(),
                &args,
                run_args.audit_sign_key.as_deref(),
            )?;
        }
        if !prepared.secrets.is_empty() && !silent {
            eprintln!(
                "  Would inject {} credential(s) as environment variables",
                prepared.secrets.len()
            );
        }
        let redaction_policy = load_redaction_policy_for_profile(prepared.loaded_profile.as_ref())?;
        output::print_dry_run(&program, &cmd_args, &redaction_policy, silent);
        return Ok(());
    }

    // D-09 Phase 82: first-run provisioner (scratch + cert + NODE_EXTRA_CA_CERTS).
    // Non-fatal: errors and degraded sub-steps are recorded for `nono health`;
    // the run continues regardless.  Not invoked on dry_run (no host mutation).
    // The call is cfg-gated to Windows — Linux/macOS compile clean without it.
    #[cfg(target_os = "windows")]
    {
        match crate::provision_windows::provision_first_run() {
            Ok(crate::provision_windows::ProvisionOutcome::AlreadyProvisioned) => {
                tracing::debug!("provision_windows: already provisioned — skipping");
            }
            Ok(crate::provision_windows::ProvisionOutcome::Provisioned(ref status)) => {
                use crate::provision_windows::StepStatus;
                let any_degraded = matches!(status.scratch, StepStatus::Degraded(_))
                    || matches!(status.cert, StepStatus::Degraded(_))
                    || matches!(status.node_extra_ca_certs, StepStatus::Degraded(_));
                if any_degraded && !silent {
                    tracing::warn!(
                        "provision_windows: one or more provisioning sub-steps degraded; \
                         run `nono health` for details"
                    );
                }
            }
            Err(e) => {
                if !silent {
                    tracing::warn!(error = %e, "provision_windows: provisioner returned error (non-fatal); continuing run");
                }
            }
        }
    }

    let launch_plan =
        prepare_run_launch_plan(run_args, program, cmd_args, silent, internal_supervisor)?;
    execute_sandboxed(launch_plan)
}

pub(crate) fn run_shell(args: ShellArgs, silent: bool) -> Result<()> {
    #[cfg(target_os = "windows")]
    let shell_path = args.shell.unwrap_or_else(|| {
        let system_root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
        let pwsh = std::path::PathBuf::from(&system_root)
            .join("System32")
            .join("WindowsPowerShell")
            .join("v1.0")
            .join("powershell.exe");
        if pwsh.exists() {
            pwsh
        } else {
            std::path::PathBuf::from(&system_root)
                .join("System32")
                .join("cmd.exe")
        }
    });
    #[cfg(not(target_os = "windows"))]
    let shell_path = args
        .shell
        .or_else(|| {
            std::env::var("SHELL")
                .ok()
                .filter(|shell| !shell.is_empty())
                .map(std::path::PathBuf::from)
        })
        .unwrap_or_else(|| std::path::PathBuf::from("/bin/sh"));

    if args.sandbox.dry_run {
        let prepared = prepare_sandbox(&args.sandbox, silent)?;
        if !prepared.secrets.is_empty() && !silent {
            eprintln!(
                "  Would inject {} credential(s) as environment variables",
                prepared.secrets.len()
            );
        }
        let redaction_policy = load_redaction_policy_for_profile(prepared.loaded_profile.as_ref())?;
        output::print_dry_run(shell_path.as_os_str(), &[], &redaction_policy, silent);
        return Ok(());
    }

    let prepared = prepare_sandbox(&args.sandbox, silent)?;

    #[cfg(target_os = "windows")]
    Sandbox::validate_windows_preview_entry_point(
        nono::WindowsPreviewEntryPoint::Shell,
        &prepared.caps,
        &resolve_requested_workdir(args.sandbox.workdir.as_ref()),
        nono::WindowsPreviewContext {
            has_deny_override_policy: !prepared.bypass_protection_paths.is_empty(),
        },
    )?;

    if prepared.allow_launch_services_active {
        print_allow_launch_services_warning(silent);
    }

    if !silent {
        eprintln!("{}", {
            let theme = theme::current();
            theme::fg("Exit the shell with Ctrl-D or 'exit'.", theme.subtext)
        });
        eprintln!();
    }

    let redaction_policy = load_redaction_policy_for_profile(prepared.loaded_profile.as_ref())?;
    execute_sandboxed(LaunchPlan {
        program: shell_path.into_os_string(),
        cmd_args: vec![],
        caps: prepared.caps,
        loaded_secrets: prepared.secrets,
        // Plan 18.1-03 G-06: `nono shell` accepts a profile; carry it forward.
        loaded_profile: prepared.loaded_profile,
        flags: ExecutionFlags {
            workdir: resolve_requested_workdir(args.sandbox.workdir.as_ref()),
            no_diagnostics: true,
            interactive_shell: true,
            capability_elevation: prepared.capability_elevation,
            #[cfg(target_os = "linux")]
            wsl2_proxy_policy: prepared.wsl2_proxy_policy,
            #[cfg(target_os = "linux")]
            af_unix_mediation: prepared.af_unix_mediation,
            #[cfg(target_os = "linux")]
            proc_comm_notify: prepared.proc_comm_notify,
            bypass_protection_paths: prepared.bypass_protection_paths,
            ignored_denial_paths: prepared.ignored_denial_paths,
            suppressed_system_service_operations: prepared.suppressed_system_service_operations,
            allowed_env_vars: prepared.allowed_env_vars,
            denied_env_vars: prepared.denied_env_vars,
            set_vars: prepared.set_vars,
            startup_timeout_secs: args.startup_timeout_secs,
            redaction_policy,
            session: SessionLaunchOptions {
                session_name: args.name,
                detach_sequence: load_configured_detach_sequence()?,
                interactive_pty: true,
                ..SessionLaunchOptions::default()
            },
            ..ExecutionFlags::defaults(silent)?
        },
    })
}

pub(crate) fn run_wrap(wrap_args: WrapArgs, silent: bool) -> Result<()> {
    // Phase 37 D-12: capture `--no-auto-pull` BEFORE `wrap_args.sandbox` and
    // `wrap_args.profile_resolver` are consumed by the conversion below.
    let resolve_ctx = crate::profile::ResolveContext {
        no_auto_pull: wrap_args.profile_resolver.no_auto_pull,
        allow_agent: false,
        inspection: false,
    };
    let args: SandboxArgs = wrap_args.sandbox.into();
    let command = wrap_args.command;
    let no_diagnostics = wrap_args.no_diagnostics;

    if command.is_empty() {
        return Err(NonoError::NoCommand);
    }

    let mut command_iter = command.into_iter();
    let program = command_iter.next().ok_or(NonoError::NoCommand)?;
    let cmd_args: Vec<OsString> = command_iter.collect();

    if args.dry_run {
        let prepared =
            crate::sandbox_prepare::prepare_sandbox_with_context(&args, silent, &resolve_ctx)?;
        if !prepared.secrets.is_empty() && !silent {
            eprintln!(
                "  Would inject {} credential(s) as environment variables",
                prepared.secrets.len()
            );
        }
        let redaction_policy = load_redaction_policy_for_profile(prepared.loaded_profile.as_ref())?;
        output::print_dry_run(&program, &cmd_args, &redaction_policy, silent);
        return Ok(());
    }

    let prepared =
        crate::sandbox_prepare::prepare_sandbox_with_context(&args, silent, &resolve_ctx)?;

    #[cfg(target_os = "windows")]
    Sandbox::validate_windows_preview_entry_point(
        nono::WindowsPreviewEntryPoint::Wrap,
        &prepared.caps,
        &resolve_requested_workdir(args.workdir.as_ref()),
        nono::WindowsPreviewContext {
            has_deny_override_policy: !prepared.bypass_protection_paths.is_empty(),
        },
    )?;

    if prepared.upstream_proxy.is_some()
        || matches!(
            prepared.caps.network_mode(),
            nono::NetworkMode::ProxyOnly { .. }
        )
    {
        return Err(NonoError::ConfigParse(
            "nono wrap does not support proxy mode (activated by profile network settings). \
             Use `nono run` instead."
                .to_string(),
        ));
    }

    #[cfg(target_os = "linux")]
    if prepared.af_unix_mediation.is_pathname() {
        return Err(NonoError::ConfigParse(
            "nono wrap does not support linux.af_unix_mediation = \"pathname\" because direct \
             exec cannot run the seccomp supervisor. Use `nono run` instead."
                .to_string(),
        ));
    }

    // Phase 112 SEC-03 (adapted from upstream a3243907, #1284): NVIDIA GPU
    // thread-name mediation requires the seccomp-notify supervisor, which
    // `nono wrap`'s Direct-strategy exec model does not run.
    //
    // WR-06: `proc_comm_notify` is now gated on NVIDIA hardware being present,
    // so this only rejects `nono wrap --allow-gpu` on hosts that actually have
    // NVIDIA compute devices. On WSL2, AMD/Intel DRM-render-node hosts and
    // NVIDIA-less containers, `nono wrap --allow-gpu` works as before.
    #[cfg(target_os = "linux")]
    if prepared.proc_comm_notify {
        return Err(NonoError::ConfigParse(
            "nono wrap does not support NVIDIA GPU thread-name mediation because direct \
             exec cannot run the seccomp supervisor. This host has NVIDIA compute devices, \
             so --allow-gpu grants /proc/self/task read-only and routes the driver's \
             thread-name writes through the supervisor. Use `nono run --allow-gpu` instead."
                .to_string(),
        ));
    }

    if prepared.allow_launch_services_active {
        print_allow_launch_services_warning(silent);
    }

    execute_sandboxed(LaunchPlan {
        program,
        cmd_args,
        caps: prepared.caps,
        loaded_secrets: prepared.secrets,
        // Plan 18.1-03 G-06: `nono wrap` is Direct-strategy only (no
        // supervisor, no capability pipe). The field is carried for
        // struct-literal completeness; the Direct path never consults it.
        loaded_profile: prepared.loaded_profile,
        flags: ExecutionFlags {
            strategy: exec_strategy::ExecStrategy::Direct,
            workdir: resolve_requested_workdir(args.workdir.as_ref()),
            no_diagnostics,
            bypass_protection_paths: prepared.bypass_protection_paths,
            ignored_denial_paths: prepared.ignored_denial_paths,
            suppressed_system_service_operations: prepared.suppressed_system_service_operations,
            allowed_env_vars: prepared.allowed_env_vars,
            denied_env_vars: prepared.denied_env_vars,
            set_vars: prepared.set_vars,
            ..ExecutionFlags::defaults(silent)?
        },
    })
}

/// True when every declared pack has an install directory.
///
/// A pack reference that fails the grammar or the containment proof is an
/// error (fail closed), never a silent `false`.
fn packs_all_installed(packs: &[String]) -> Result<bool> {
    for pack_ref in packs {
        let parts: Vec<&str> = pack_ref.splitn(2, '/').collect();
        if parts.len() != 2 {
            return Ok(false);
        }
        let dir = crate::package::package_install_dir(parts[0], parts[1]).map_err(|e| {
            NonoError::PackageInstall(format!("invalid pack reference '{pack_ref}': {e}"))
        })?;
        if !dir.exists() {
            return Ok(false);
        }
    }
    Ok(true)
}

#[cfg(test)]
mod pack_path_tests {
    use super::packs_all_installed;

    #[test]
    fn traversal_pack_ref_is_an_error_not_a_silent_false() {
        crate::test_links::with_pack_env(|_| {
            for bad in ["../evil", "acme/..", "/x"] {
                let err = packs_all_installed(&[bad.to_string()])
                    .expect_err("an unsafe pack ref must fail closed");
                assert!(err.to_string().contains(bad), "must name the pack: {err}");
            }
        });
    }

    #[test]
    fn missing_valid_pack_is_false_and_present_pack_is_true() {
        crate::test_links::with_pack_env(|_| {
            let refs = vec!["acme/widget".to_string()];
            assert!(!packs_all_installed(&refs).expect("valid ref"));
            crate::test_links::write_test_pack("acme", "widget", None, false);
            assert!(packs_all_installed(&refs).expect("valid ref"));
        });
    }
}

#[cfg(all(test, target_os = "windows"))]
mod os_argv_tests {
    use super::resolve_program_from_profile_or_cli;
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;

    /// D-14: the CLI trailing command reaches (program, cmd_args) as the same
    /// `OsString` values, including an unpaired surrogate.
    #[test]
    fn cli_command_is_split_into_program_and_args_without_conversion() {
        let bad = OsString::from_wide(&[0x61, 0xD800, 0x62]);
        let cli = vec![OsString::from("prog"), bad.clone(), OsString::from("x y")];
        let (program, args) =
            resolve_program_from_profile_or_cli(&cli, None, true).expect("resolves");
        assert_eq!(program, OsString::from("prog"));
        assert_eq!(args, vec![bad, OsString::from("x y")]);
    }
}
