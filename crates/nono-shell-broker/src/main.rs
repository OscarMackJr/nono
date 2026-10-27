//! `nono-shell-broker` — Phase 31 D-05 broker binary.
//!
//! Medium-IL intermediary spawned by `nono.exe` for the `nono shell` command on
//! Windows. The broker:
//!
//! 1. Inherits a console attachment from `nono.exe` at Medium IL (KernelBase
//!    skips CSRSS attach for already-inherited consoles — RESEARCH A1, validated
//!    by the 2026-05-08 PoC at `.planning/quick/260508-m99-.../`).
//! 2. Constructs a Low-IL primary token via `nono::create_low_integrity_primary_token`
//!    (D-06: single source of truth shared with `nono-cli`).
//! 3. Spawns the actual sandboxed shell child via `CreateProcessAsUserW` with
//!    `dwCreationFlags = EXTENDED_STARTUPINFO_PRESENT` only (D-01: NO new
//!    console flag, NO pseudoconsole proc-thread attribute — child inherits
//!    broker's console without re-triggering CSRSS attach at Low IL).
//! 4. Restricts inherited handles via `PROC_THREAD_ATTRIBUTE_HANDLE_LIST` to
//!    only those passed by `nono.exe` via `--inherit-handle <hex>` (D-02:
//!    capability-pipe and other supervisor handles are NEVER inheritable past
//!    `nono.exe`).
//! 5. Waits for the child via `WaitForSingleObject(INFINITE)` and propagates
//!    the exit code via `std::process::exit(child_exit_code as i32)` (D-03).
//!
//! No JSON parsing surface; argv is the only IPC channel from `nono.exe` (D-08).

#[cfg(not(windows))]
fn main() {
    eprintln!(
        "nono-shell-broker is a Windows-only binary; \
         this build target should not ship it. \
         Phase 31 D-05: cross-compile parity stub."
    );
    std::process::exit(1);
}

#[cfg(windows)]
mod broker {
    use std::ffi::{OsStr, OsString};
    use std::mem::size_of;
    use std::os::windows::ffi::OsStrExt;
    use std::path::PathBuf;

    use nono::{NonoError, OwnedHandle, Result as NonoResult};
    use windows_sys::Win32::Foundation::{
        GetLastError, ERROR_ALREADY_EXISTS, ERROR_ENVVAR_NOT_FOUND, ERROR_FILE_EXISTS, HANDLE,
    };
    use windows_sys::Win32::Security::SECURITY_CAPABILITIES;
    use windows_sys::Win32::Security::{TOKEN_ADJUST_DEFAULT, TOKEN_QUERY};
    use windows_sys::Win32::System::Console::AllocConsole;
    use windows_sys::Win32::System::Threading::{
        CreateProcessAsUserW, CreateProcessW, DeleteProcThreadAttributeList, GetExitCodeProcess,
        InitializeProcThreadAttributeList, OpenProcessToken, ResumeThread,
        UpdateProcThreadAttribute, WaitForSingleObject, CREATE_SUSPENDED,
        EXTENDED_STARTUPINFO_PRESENT, INFINITE, LPPROC_THREAD_ATTRIBUTE_LIST, PROCESS_INFORMATION,
        PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES,
        STARTF_USESTDHANDLES, STARTUPINFOEXW, STARTUPINFOW,
    };

    /// D-08: argv-only IPC. CapabilitySet/Profile NOT passed (RESEARCH §3a —
    /// labels applied supervisor-side BEFORE the broker is spawned).
    #[derive(Debug)]
    pub struct BrokerArgs {
        pub shell_path: PathBuf,
        pub shell_args: Vec<String>,
        pub inherit_handles: Vec<HANDLE>,
        pub cwd: PathBuf,
        /// Phase 51 Plan 02: when `true`, the child is spawned with
        /// `STARTF_USESTDHANDLES` binding the three `inherit_handles` as
        /// `hStdInput`/`hStdOutput`/`hStdError` instead of inheriting the
        /// broker's console. Set by the `--no-pty` flag passed from
        /// `nono-cli`'s `BrokerLaunchNoPty` arm. When `false` (default), the
        /// existing PTY/console path is byte-behaviorally unchanged (D-05:
        /// `AllocConsole` console-presence probe is independent of std-handle
        /// wiring and untouched).
        pub no_pty: bool,
        /// Plan 62-12 (F-62-UAT-05 redesign, debug `wfp-write-restricted-0142`):
        /// the per-run AppContainer moniker `nono.session.<uuid>`. The broker
        /// derives the package SID (`S-1-15-2-*`) from this name via
        /// `nono::derive_app_container_sid` and spawns the confined child as a
        /// per-run AppContainer (lowbox) carrying
        /// `SECURITY_CAPABILITIES { AppContainerSid, CapabilityCount: 0 }`.
        /// This starts cleanly (private AppContainerNamedObjects namespace),
        /// eliminating the 0xC0000142 STATUS_DLL_INIT_FAILED that the falsified
        /// 62-10 WRITE_RESTRICTED token caused, AND the same package SID scopes
        /// the WFP ALE_USER_ID filter (single source: nono-cli derives the same
        /// SID from the same name). Present on the `--no-pty` (BrokerLaunchNoPty)
        /// path only; absent on the PTY/legacy path (PTY waives per-session WFP).
        /// FAIL-CLOSED: when `no_pty` is true, `app_container_name` MUST be Some;
        /// parse_args rejects `--no-pty` without `--app-container-name` as a
        /// hard error (spawning a non-AppContainer child = the WFP filter
        /// matches nothing = silent non-enforcement, the worst outcome).
        pub app_container_name: Option<String>,
        /// Phase 118 debug `broker-receipt-not-written`: the REAL, machine-wide
        /// `%ProgramData%` root, already resolved and validated by `nono.exe`
        /// (`nono-cli`'s `receipt_sink::resolve_sink_dir`), delivered as a
        /// COMMAND-LINE argument rather than an environment variable.
        ///
        /// # Why this cannot be read from `%PROGRAMDATA%`
        ///
        /// `nono-cli` builds the broker's environment as a clone of the
        /// CONFINED CHILD's sanitized environment
        /// (`exec_strategy_windows/launch.rs`, `broker_env_pairs =
        /// env_pairs.clone()`), in which `PROGRAMDATA` has been deliberately
        /// rewritten to the sandbox-local redirect
        /// `<runtime_root>\programdata`. The broker then spawns its own child
        /// with `lpEnvironment = NULL` (see [`run`]), so the broker's
        /// environment IS the confined child's environment — that redirect is
        /// load-bearing for the sandbox and must NOT be undone. Reading
        /// `%PROGRAMDATA%` here therefore resolved the receipt sink to a
        /// workdir-local, user-owned directory: before the CR-04 ownership
        /// check the receipt was silently written to the wrong place, and
        /// after it the write is refused outright. A command-line argument is
        /// the correct channel: `nono.exe` is its only writer, and — unlike an
        /// environment variable — it is not inherited by the confined child.
        ///
        /// `None` when the broker is invoked without the flag (standalone /
        /// test invocations). Receipt emission then degrades visibly (D-04)
        /// rather than falling back to an untrusted value.
        pub receipt_sink_base: Option<PathBuf>,
    }

    // D-29/D-30 (Phase 117-07): a per-layer force-unavailable seam for the
    // broker's OWN AppContainer/SECURITY_CAPABILITIES construction (RESEARCH
    // finding 2 — the real AppContainer child is spawned INSIDE the broker's
    // own process; nono-cli's suspended-spawn window on the direct/daemon arm
    // never sees it, so a hook there alone cannot exercise this layer's real
    // fail-direction). Compiled out of the default build entirely via
    // `layer-fault-injection` — there is no runtime (env var or otherwise)
    // toggle; a default release binary does not contain either the static or
    // the setter symbol. Mirrors `restricted_token.rs`'s
    // `RESTRICTED_TOKEN_FORCE_UNAVAILABLE` idiom exactly (Plan 06).
    #[cfg(feature = "layer-fault-injection")]
    static APP_CONTAINER_FORCE_UNAVAILABLE: std::sync::atomic::AtomicBool =
        std::sync::atomic::AtomicBool::new(false);

    /// Set the broker's AppContainer test-force-unavailable flag for the
    /// CINT-03 per-layer forced-unavailable test harness. Only exists when
    /// built with `--features layer-fault-injection`.
    ///
    /// `#[allow(dead_code)]`: this crate has no `[lib]` target and no
    /// blanket `#![allow(dead_code)]` (unlike `exec_strategy_windows/mod.rs`,
    /// which shields the sibling setters this idiom mirrors — Plan 06). The
    /// setter's only caller is the `#[cfg(test)]`-gated regression test below
    /// it, which `cargo clippy`/`cargo build` without `--tests` never
    /// compiles, so dead-code analysis cannot see that usage — a lint false
    /// positive, not genuinely-unused code (CLAUDE.md's "write tests that use
    /// it" is satisfied by `run_fails_when_app_container_forced_unavailable`).
    #[cfg(feature = "layer-fault-injection")]
    #[allow(dead_code)]
    pub(crate) fn force_app_container_unavailable(unavailable: bool) {
        APP_CONTAINER_FORCE_UNAVAILABLE.store(unavailable, std::sync::atomic::Ordering::Relaxed);
    }

    #[cfg(feature = "layer-fault-injection")]
    fn app_container_force_unavailable() -> bool {
        APP_CONTAINER_FORCE_UNAVAILABLE.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Manual argv loop. No `clap` — RESEARCH §4a: broker attack surface MUST
    /// be minimal. Parse errors fail fast; no positional args, every arg is
    /// flag-prefixed.
    pub fn parse_args(raw: &[OsString]) -> NonoResult<BrokerArgs> {
        let mut shell_path: Option<PathBuf> = None;
        let mut shell_args: Vec<String> = Vec::new();
        let mut inherit_handles: Vec<HANDLE> = Vec::new();
        let mut cwd: Option<PathBuf> = None;
        let mut no_pty: bool = false;
        let mut app_container_name: Option<String> = None;
        let mut receipt_sink_base: Option<PathBuf> = None;

        // Skip argv[0] (the broker binary path).
        let mut iter = raw.iter().skip(1);
        while let Some(flag) = iter.next() {
            let flag_str = flag.to_string_lossy();
            match flag_str.as_ref() {
                "--shell" => {
                    let v = iter
                        .next()
                        .ok_or_else(|| NonoError::SandboxInit("--shell requires a value".into()))?;
                    shell_path = Some(PathBuf::from(v));
                }
                "--shell-arg" => {
                    let v = iter.next().ok_or_else(|| {
                        NonoError::SandboxInit("--shell-arg requires a value".into())
                    })?;
                    shell_args.push(v.to_string_lossy().into_owned());
                }
                "--inherit-handle" => {
                    let v = iter.next().ok_or_else(|| {
                        NonoError::SandboxInit("--inherit-handle requires a hex value".into())
                    })?;
                    let hex_str = v.to_string_lossy();
                    let stripped = hex_str.trim_start_matches("0x").trim_start_matches("0X");
                    let raw_value = usize::from_str_radix(stripped, 16).map_err(|e| {
                        NonoError::SandboxInit(format!(
                            "--inherit-handle parse error for '{hex_str}': {e}"
                        ))
                    })?;
                    // Phase 41 D-11 (CR-02): reject null (0) and INVALID_HANDLE_VALUE
                    // (usize::MAX on the pointer width — (HANDLE)-1 on 64-bit Windows).
                    // Passing null HANDLE to PROC_THREAD_ATTRIBUTE_HANDLE_LIST is undefined
                    // Win32 behavior; pseudo-handle confusion at (HANDLE)0 could resolve
                    // to the calling process's pseudo-handle in some Win32 paths.
                    if raw_value == 0 || raw_value == usize::MAX {
                        return Err(NonoError::SandboxInit(format!(
                            "--inherit-handle value '{hex_str}' is null or INVALID_HANDLE_VALUE; reject"
                        )));
                    }
                    inherit_handles.push(raw_value as HANDLE);
                }
                "--cwd" => {
                    let v = iter
                        .next()
                        .ok_or_else(|| NonoError::SandboxInit("--cwd requires a value".into()))?;
                    cwd = Some(PathBuf::from(v));
                }
                "--no-pty" => {
                    // Phase 51 Plan 02: boolean flag; takes no value. When present,
                    // run() will engage STARTF_USESTDHANDLES to bind inherit_handles
                    // as the child's stdio instead of inheriting the broker's console.
                    no_pty = true;
                }
                "--app-container-name" => {
                    // Plan 62-12: the per-run AppContainer moniker. The broker
                    // derives the package SID from it and spawns the child as a
                    // per-run AppContainer (lowbox), which starts cleanly and is
                    // WFP-matchable via the same package SID.
                    let v = iter.next().ok_or_else(|| {
                        NonoError::SandboxInit("--app-container-name requires a value".into())
                    })?;
                    app_container_name = Some(v.to_string_lossy().into_owned());
                }
                "--receipt-sink-base" => {
                    // Phase 118 debug `broker-receipt-not-written`: the real
                    // machine-wide %ProgramData% root, out-of-band from the
                    // (deliberately redirected) child environment. See
                    // `BrokerArgs::receipt_sink_base`.
                    let v = iter.next().ok_or_else(|| {
                        NonoError::SandboxInit("--receipt-sink-base requires a value".into())
                    })?;
                    receipt_sink_base = Some(PathBuf::from(v));
                }
                other => {
                    return Err(NonoError::SandboxInit(format!(
                        "unknown broker arg: '{other}'"
                    )));
                }
            }
        }

        let shell_path =
            shell_path.ok_or_else(|| NonoError::SandboxInit("missing required --shell".into()))?;
        let cwd = cwd.ok_or_else(|| NonoError::SandboxInit("missing required --cwd".into()))?;
        // Phase 41 D-12 (CR-03): reject empty --inherit-handle list. The broker
        // requires at least one inheritable handle so the child has a valid
        // PROC_THREAD_ATTRIBUTE_HANDLE_LIST to bind against. Supersedes Plan 31-02
        // SUMMARY's "empty list = most-restrictive" claim — the broker now makes
        // this state correct-by-construction-rejected, not correct-by-runtime-error.
        if inherit_handles.is_empty() {
            return Err(NonoError::SandboxInit(
                "--inherit-handle list is empty; broker requires at least one inheritable handle"
                    .into(),
            ));
        }

        // Plan 62-12: validate the AppContainer name by deriving the package SID
        // at parse time (fail-closed). A malformed/unusable name is caught here
        // before any spawn attempt. The derived SID is dropped immediately — we
        // only need the validity verdict; run() re-derives it for the spawn.
        if let Some(ref name) = app_container_name {
            // nono::derive_app_container_sid fails closed on an empty/invalid
            // moniker (non-S_OK HRESULT / null PSID) and frees the SID on drop.
            let _validated = nono::derive_app_container_sid(name)?;
        }

        // FAIL-CLOSED: the --no-pty path enables per-session WFP enforcement;
        // the broker child MUST be a per-run AppContainer whose package SID the
        // WFP filter keys on. Spawning a non-AppContainer child means the WFP
        // filter installs but matches nothing — silent non-enforcement, the
        // worst outcome (plan 62-12 / debug D4c).
        if no_pty && app_container_name.is_none() {
            return Err(NonoError::SandboxInit(
                "--no-pty requires --app-container-name (WFP per-session enforcement); \
                 refusing to spawn a non-AppContainer (unmatched WFP) child"
                    .into(),
            ));
        }

        Ok(BrokerArgs {
            shell_path,
            shell_args,
            inherit_handles,
            cwd,
            no_pty,
            app_container_name,
            receipt_sink_base,
        })
    }

    /// Build a Win32 command line: `"<shell_path>" arg1 arg2 ...`.
    /// Quoting policy: shell_path always quoted; args quoted if they contain
    /// whitespace or `"`. This matches the PoC's implicit shape (PoC used a
    /// single literal string `"powershell.exe -NoLogo"`).
    pub fn build_command_line(args: &BrokerArgs) -> Vec<u16> {
        let mut cmd = String::new();
        cmd.push('"');
        cmd.push_str(&args.shell_path.to_string_lossy());
        cmd.push('"');
        for a in &args.shell_args {
            cmd.push(' ');
            if a.contains(' ') || a.contains('"') {
                cmd.push('"');
                // Escape embedded quotes by doubling them (PowerShell convention).
                cmd.push_str(&a.replace('"', "\"\""));
                cmd.push('"');
            } else {
                cmd.push_str(a);
            }
        }
        OsStr::new(&cmd).encode_wide().chain(Some(0)).collect()
    }

    fn to_u16_null_terminated(s: &OsStr) -> Vec<u16> {
        s.encode_wide().chain(Some(0)).collect()
    }

    /// Order-preserving dedup of the inheritable-handle list for the
    /// `PROC_THREAD_ATTRIBUTE_HANDLE_LIST`.
    ///
    /// **Why this exists (bug `broker-nopty-createproc-gle87`, 2026-05-27):**
    /// the no-PTY path's CR-01 (commit `f79a5a1a`) stderr→stdout merge makes
    /// `nono-cli` pass three `--inherit-handle` values in which `hStdOutput`
    /// and `hStdError` are the SAME handle value (`stdout_write`). A
    /// `PROC_THREAD_ATTRIBUTE_HANDLE_LIST` that contains a DUPLICATE handle is
    /// rejected by the kernel at process-creation time, so
    /// `CreateProcessAsUserW` returns `ERROR_INVALID_PARAMETER` (87) — exactly
    /// the observed failure (token constructed, then 87). The HANDLE_LIST must
    /// gate each unique inheritable handle EXACTLY ONCE; the std-handle BIND
    /// (`hStdInput`/`hStdOutput`/`hStdError`) is free to alias the same handle
    /// in two slots, and is NOT changed by this dedup. `nono-cli`'s own
    /// HANDLE_LIST already dedupes (`gated_handles`); this restores the same
    /// invariant on the broker side.
    ///
    /// Insertion order is preserved so the (already CR-02-validated) handle
    /// values keep their argv order for any future ordering-sensitive logic.
    fn dedup_handles_preserve_order(handles: &[HANDLE]) -> Vec<HANDLE> {
        let mut seen: Vec<HANDLE> = Vec::with_capacity(handles.len());
        for &h in handles {
            if !seen.contains(&h) {
                seen.push(h);
            }
        }
        seen
    }

    /// The layer names THIS binary is able to attest against its own
    /// suspended child. Phase 117 review CR-03.2: the previous gate matched
    /// only the literal `"AppContainerProfile"` and **silently ignored every
    /// other name**, so `MandatoryIntegrityLabel` — the other layer
    /// `required_layers_for_broker()` emits — went completely unattested.
    /// An unrecognized required layer is now a fail-closed refusal, matching
    /// `attest_and_decide`'s own unrecognized-name rejection rather than
    /// diverging from it (WR-12).
    const BROKER_ATTESTABLE_LAYERS: &[&str] = &["AppContainerProfile", "MandatoryIntegrityLabel"];

    /// `SECURITY_MANDATORY_LOW_RID`. A confined broker grandchild's token
    /// must sit at or below Low integrity; Medium (0x2000) or above means
    /// the mandatory label this row claims was never lowered.
    const SECURITY_MANDATORY_LOW_RID: u32 = 0x0000_1000;

    /// Plan 117-11 (D-21/D-23): pure decision logic for the broker's own
    /// resume gate — the third and final D-21 gate insertion site (RESEARCH
    /// finding 2: the real Low-IL/AppContainer child is spawned INSIDE this
    /// process, a site `nono-cli`'s own `attest_and_decide` structurally
    /// cannot see). Factored out of [`run`] so the policy is unit-testable
    /// against synthetic probe results without a live spawned child —
    /// mirrors `crates/nono-cli/src/exec_strategy_windows/attestation.rs`'s
    /// `decide_from_entries` testing pattern.
    ///
    /// `required_layers_raw` is the raw `NONO_BROKER_REQUIRED_LAYERS` wire
    /// contract value (comma-separated `LayerId` `Debug`-format names,
    /// `crates/nono-cli/src/exec_strategy_windows/attestation.rs`'s
    /// `BROKER_REQUIRED_LAYERS_ENV_VAR`). The probes are the real
    /// `nono::attestation` calls against the broker's own suspended child
    /// (D-19: the supervisor attests, the confined process never does).
    ///
    /// # Phase 117 review CR-03 — what changed and why
    ///
    /// 1. **Fail-closed on an empty contract.** The caller now propagates a
    ///    missing env var as an error; an empty/blank value reaching here is
    ///    a misconfiguration, not "require nothing". The previous
    ///    `unwrap_or_default()` + "empty list means require-nothing" pairing
    ///    turned an absent variable into a silent no-op gate (CLAUDE.md
    ///    footgun #2).
    /// 2. **Every required name is dispatched or refused.** Names outside
    ///    [`BROKER_ATTESTABLE_LAYERS`] refuse resume instead of being
    ///    ignored.
    /// 3. **`MandatoryIntegrityLabel` is genuinely attested** by re-reading
    ///    the child token's integrity RID and requiring it to be at or below
    ///    `SECURITY_MANDATORY_LOW_RID`. This is the token-level observation
    ///    CR-01 removed from the CLI core, relocated to the one gate that
    ///    observes the right process.
    /// 4. **The AppContainer SID is compared to the expected per-run value**
    ///    (WR-01), not merely tested for presence — a child in a *different*
    ///    AppContainer is not the one the WFP `ALE_USER_ID` filters are
    ///    scoped to.
    ///
    /// `app_container_probe` is `None` on a broker spawn shape that creates
    /// no AppContainer (the legacy/PTY arm). Requiring `AppContainerProfile`
    /// on such a shape is a contract violation and refuses resume rather
    /// than passing vacuously.
    fn broker_resume_gate(
        required_layers_raw: &str,
        app_container_probe: Option<NonoResult<Option<String>>>,
        expected_app_container_sid: Option<&str>,
        integrity_probe: NonoResult<u32>,
    ) -> std::result::Result<(), String> {
        let required_layers: Vec<&str> = required_layers_raw
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        if required_layers.is_empty() {
            return Err(
                "NONO_BROKER_REQUIRED_LAYERS named no layers — refusing to resume an \
                 unattested child (fail-closed)"
                    .to_string(),
            );
        }
        for name in &required_layers {
            if !BROKER_ATTESTABLE_LAYERS.contains(name) {
                return Err(format!(
                    "required layer {name:?} cannot be attested by nono-shell-broker — \
                     refusing to resume (fail-closed)"
                ));
            }
        }

        if required_layers.contains(&"AppContainerProfile") {
            match app_container_probe {
                None => {
                    return Err(
                        "AppContainerProfile is required but this broker spawn shape creates \
                         no AppContainer — refusing to resume (fail-closed)"
                            .to_string(),
                    )
                }
                Some(Ok(Some(sid))) => match expected_app_container_sid {
                    Some(expected) if sid.eq_ignore_ascii_case(expected) => {}
                    Some(expected) => {
                        return Err(format!(
                            "AppContainerProfile required: the child package SID {sid} is not \
                             the per-run SID {expected} this broker registered"
                        ))
                    }
                    None => {
                        return Err(
                            "AppContainerProfile required but the broker has no expected \
                             package SID to compare against — refusing to resume (fail-closed)"
                                .to_string(),
                        )
                    }
                },
                Some(Ok(None)) => {
                    return Err(
                        "AppContainerProfile required: probe succeeded but found no \
                         AppContainer SID on the child token"
                            .to_string(),
                    )
                }
                Some(Err(e)) => {
                    return Err(format!("AppContainerProfile required: probe failed: {e}"))
                }
            }
        }

        if required_layers.contains(&"MandatoryIntegrityLabel") {
            match integrity_probe {
                Ok(rid) if rid <= SECURITY_MANDATORY_LOW_RID => {}
                Ok(rid) => {
                    return Err(format!(
                        "MandatoryIntegrityLabel required: the child token integrity RID is \
                         0x{rid:X}, above SECURITY_MANDATORY_LOW_RID \
                         (0x{SECURITY_MANDATORY_LOW_RID:X}) — the child is not Low-IL"
                    ))
                }
                Err(e) => {
                    return Err(format!(
                        "MandatoryIntegrityLabel required: integrity-level probe failed: {e}"
                    ))
                }
            }
        }

        Ok(())
    }

    // ── Phase 118 Plan 06 (D-15/D-27): this broker's own enforcement-receipt
    // pipeline. `nono-shell-broker.exe` writes a SECOND, independently-
    // verifiable receipt for the real confined grandchild it spawns —
    // distinct from `nono.exe`'s own `EntryPath::DirectCli` receipt for
    // `nono-shell-broker.exe` itself (Plan 118-07, not yet wired), the two
    // correlated only by `session_id` (D-15's "no cross-process lock"
    // design; each segment verifies independently). This crate cannot
    // import `nono-cli`'s `receipt_sink.rs` (separate binary, no
    // `nono-cli` dependency), so the sink-guard + chain-write code here is
    // HAND-ROLLED from core (`crates/nono`) primitives only — small
    // duplication vs. `receipt_sink.rs`, expected and acceptable per D-15.

    /// D-27: the single place a `LayerId` named on the wire contract's
    /// `required` channel gets a real per-row status, reusing the SAME
    /// probe results [`broker_resume_gate`] already computed (no
    /// re-probing). A required name outside this binary's two attestable
    /// rows (`AppContainerProfile`/`MandatoryIntegrityLabel`) fails toward
    /// `Unconfirmed` — `broker_resume_gate`'s own unrecognized-name arm
    /// already refuses to resume in that case, but this is a PURE census
    /// function that may be called independently of that refusal (e.g. the
    /// pre-gate `NONO_BROKER_REQUIRED_LAYERS`-absent branch), so it never
    /// assumes `Confirmed`.
    fn broker_required_row_status(
        name: &str,
        app_container_probe: &Option<NonoResult<Option<String>>>,
        expected_app_container_sid: Option<&str>,
        integrity_probe: &NonoResult<u32>,
    ) -> nono::LayerAttestationStatus {
        match name {
            "AppContainerProfile" => match app_container_probe {
                Some(Ok(Some(sid))) => match expected_app_container_sid {
                    Some(expected) if sid.eq_ignore_ascii_case(expected) => {
                        nono::LayerAttestationStatus::Confirmed
                    }
                    _ => nono::LayerAttestationStatus::Unconfirmed,
                },
                _ => nono::LayerAttestationStatus::Unconfirmed,
            },
            "MandatoryIntegrityLabel" => match integrity_probe {
                Ok(rid) if *rid <= SECURITY_MANDATORY_LOW_RID => {
                    nono::LayerAttestationStatus::Confirmed
                }
                _ => nono::LayerAttestationStatus::Unconfirmed,
            },
            _ => nono::LayerAttestationStatus::Unconfirmed,
        }
    }

    /// D-27's runtime fail-safe (T-118-18): builds a real 14-row census from
    /// the widened wire contract. A row named in `not_applicable_raw`
    /// classifies `NotApplicable`; a row named in `required_layers_raw`
    /// classifies via [`broker_required_row_status`]; a row named in
    /// NEITHER channel — a version-skewed nono-cli/nono-shell-broker pair,
    /// or a `LayerId` this broker binary predates — fails toward
    /// `Unconfirmed`, never silently dropped from the 14-row output and
    /// never silently promoted to `Confirmed`/`NotApplicable`.
    ///
    /// Deviation from this plan's literal `<interfaces>` signature
    /// (documented per the executor's deviation protocol; see
    /// `118-06-SUMMARY.md`): `expected_app_container_sid` is an added
    /// parameter, not in the plan's stated 4-argument shape. Without it,
    /// `AppContainerProfile` would classify `Confirmed` merely because SOME
    /// AppContainer SID was present on the child token — never checking it
    /// is the SAME per-run SID `broker_resume_gate` itself requires — which
    /// would let a receipt claim a layer active more strongly than the
    /// gate's own security decision actually verified (the exact
    /// "claims success while structurally incapable of reporting failure"
    /// anti-pattern `118-CONTEXT.md`'s pause-handoff framing names).
    fn broker_census(
        required_layers_raw: &str,
        not_applicable_raw: &str,
        app_container_probe: &Option<NonoResult<Option<String>>>,
        expected_app_container_sid: Option<&str>,
        integrity_probe: &NonoResult<u32>,
    ) -> Vec<nono::LayerReceiptRow> {
        let required: Vec<&str> = required_layers_raw
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        let not_applicable: Vec<&str> = not_applicable_raw
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();

        nono::LayerId::ALL
            .iter()
            .map(|&id| {
                let name = format!("{id:?}");
                // Phase 118 review WR-02: `required` is checked BEFORE
                // `not_applicable`, so an overlap between the two wire
                // channels resolves in the RESTRICTIVE direction.
                //
                // The channels arrive as two independent, unvalidated env
                // strings (`NONO_BROKER_REQUIRED_LAYERS` /
                // `NONO_BROKER_NOT_APPLICABLE_LAYERS`). Their disjointness is
                // guaranteed only on the PRODUCER side (`broker_role`'s
                // partition, pinned by
                // `broker_wire_contract_partitions_all_14_layer_ids_with_zero_overlap_or_gap`);
                // this consumer previously took that on faith and, checking
                // `not_applicable` first, would report a layer as
                // `NotApplicable` — RCPT-03's "not expected in this
                // configuration" — even when the same layer was ALSO named
                // required and the broker's own resume gate treated it as
                // must-be-`Confirmed`-or-terminate. That is precisely the
                // misreading RCPT-03 exists to make impossible.
                //
                // Required-first yields the layer's PROBED status
                // (`Confirmed`/`Unconfirmed`) rather than a claim about
                // expectancy, so an overlapping name can never be read as
                // attested-and-not-expected. The overlap itself is a
                // malformed wire contract, so it is also surfaced — silently
                // resolving it either way would hide a real defect (D-19: the
                // supervisor attests; a contradictory census is never
                // something to quietly normalise).
                let overlapped =
                    required.contains(&name.as_str()) && not_applicable.contains(&name.as_str());
                if overlapped {
                    tracing::warn!(
                        layer = %name,
                        "broker: layer appears on BOTH the required and not-applicable wire \
                         channels — malformed contract; reporting its probed status rather than \
                         NotApplicable (Phase 118 review WR-02)"
                    );
                }
                let status = if required.contains(&name.as_str()) {
                    broker_required_row_status(
                        &name,
                        app_container_probe,
                        expected_app_container_sid,
                        integrity_probe,
                    )
                } else if not_applicable.contains(&name.as_str()) {
                    nono::LayerAttestationStatus::NotApplicable
                } else {
                    nono::LayerAttestationStatus::Unconfirmed
                };
                nono::LayerReceiptRow { id, status }
            })
            .collect()
    }

    /// `%PROGRAMDATA%\nono\receipts` — byte-identical resolution to
    /// `nono-cli`'s `receipt_sink.rs::resolve_sink_dir` (D-15: both writers
    /// land in the SAME directory, correlated by session id, never sharing
    /// code — separate crates, separate binaries).
    ///
    /// # Phase 118 review CR-04: this class of defect, fixed identically here
    ///
    /// `%PROGRAMDATA%` is a user-settable environment variable — trusting it
    /// raw would let a user relocate the guard, the writer, and the write
    /// together, so the D-04 degrade/abort machinery downstream of a write
    /// failure would never even run. This mirrors `nono-cli`'s
    /// `receipt_sink::resolve_sink_dir` fix byte-for-byte (see that
    /// function's doc for the full rationale): FAILS CLOSED (`Err`) unless
    /// the resolved base is both absolute AND not owned by the current
    /// (invoking) user — the real, machine-wide `%ProgramData%` root is
    /// provisioned by the OS installer and owned by a system principal, never
    /// by an ordinary interactive user. `nono::path_is_owned_by_current_user`
    /// is the same core primitive the CLI-side fix reuses; this crate already
    /// depends on `nono` core, so no new dependency is introduced.
    ///
    /// # Phase 118 debug `broker-receipt-not-written`: the base arrives on argv, never from the environment
    ///
    /// This function used to read `%PROGRAMDATA%` itself. That was the actual
    /// RCPT-01 defect: on the only code path that ever spawns this binary,
    /// `nono-cli` gives the broker a clone of the CONFINED CHILD's sanitized
    /// environment, in which `PROGRAMDATA` has been rewritten to the
    /// sandbox-local redirect `<runtime_root>\programdata` — and the broker
    /// forwards that same environment to its own child (`lpEnvironment =
    /// NULL`), so the redirect cannot simply be undone. Every broker receipt
    /// was consequently written to `<workdir>\.nono-runtime\programdata\nono\
    /// receipts` instead of the machine-wide sink, where nothing looked for it.
    ///
    /// The base is now supplied by `nono.exe` on argv
    /// (`--receipt-sink-base`), already resolved and validated by
    /// `nono-cli`'s `receipt_sink::resolve_sink_dir`. D-15's "both writers
    /// land in the SAME directory" invariant is therefore structural rather
    /// than coincidental: there is exactly one resolution, performed once, and
    /// handed to the second writer.
    ///
    /// The CR-04 validation is retained as defense in depth — this binary
    /// still refuses a relative base, and still refuses a base owned by the
    /// current user (the real, machine-wide `%ProgramData%` root is
    /// provisioned by the OS installer and owned by a system principal, never
    /// by an ordinary interactive user).
    ///
    /// # The known folder, never the argv spelling (plan 126.1-60, R5-B-WR-05)
    ///
    /// The base must also canonical-compare equal to
    /// [`nono::known_folder_program_data`] (the registry-backed known-folder
    /// table, which an unprivileged user cannot rewrite), and the path
    /// returned is that known folder in long form ([`nono::long_path_name`])
    /// joined with `nono\receipts`: the no-follow walk always starts from the
    /// OS path, as the CLI's `resolve_sink_base` does.
    ///
    /// # Errors
    ///
    /// Returns `Err` if no base was supplied on argv, if the base is a
    /// relative path, if its ownership cannot be determined, if it is owned
    /// by the current user (a redirection signal), if the known folder cannot
    /// be resolved, if either side cannot be canonicalized, or if the base is
    /// not the known folder.
    fn broker_receipt_sink_dir(base: Option<&std::path::Path>) -> NonoResult<PathBuf> {
        // FAIL CLOSED: no silent fallback to `%PROGRAMDATA%` or to a
        // `C:\ProgramData` literal. An absent base means this broker was not
        // launched by a `nono.exe` that resolved one, and guessing is exactly
        // the behavior that produced this defect.
        let base = base.ok_or_else(|| {
            NonoError::Snapshot(
                "broker receipt sink: no --receipt-sink-base was supplied on the broker command \
                 line — refusing to guess the machine-wide ProgramData root from the environment, \
                 which nono-cli deliberately redirects for the confined child"
                    .to_string(),
            )
        })?;
        if !base.is_absolute() {
            return Err(NonoError::Snapshot(format!(
                "broker receipt sink: --receipt-sink-base is not an absolute path ({}) — \
                 refusing to write receipts to a relative, redirectable location",
                base.display()
            )));
        }
        let owned_by_current_user = nono::path_is_owned_by_current_user(base).map_err(|e| {
            NonoError::Snapshot(format!(
                "broker receipt sink: could not determine the owner of the receipt sink base \
                 ({}): {e} — refusing to trust an unverifiable machine-wide root",
                base.display()
            ))
        })?;
        if owned_by_current_user {
            return Err(NonoError::Snapshot(format!(
                "broker receipt sink: the receipt sink base ({}) is owned by the current user, \
                 not a system principal — this is not the real, machine-wide ProgramData root \
                 and would silently relocate the receipt sink (defeating the admin-only \
                 RequireReceipts control); refusing to write receipts there",
                base.display()
            )));
        }
        // Plan 126.1-60 (R5-B-WR-05, broker half): the base must BE the
        // OS-resolved machine-wide ProgramData root, compared after
        // canonicalizing both sides (a `PathBuf` compare, by component). Either
        // canonicalize failure is `Err`, never a match. The path returned is the
        // known folder in long form, never the argv spelling.
        let known = nono::known_folder_program_data().map_err(|e| {
            NonoError::Snapshot(format!(
                "broker receipt sink: could not resolve the machine-wide ProgramData root from \
                 the OS: {e}; refusing to trust the --receipt-sink-base spelling"
            ))
        })?;
        let canonical_base = std::fs::canonicalize(base).map_err(|e| {
            NonoError::Snapshot(format!(
                "broker receipt sink: cannot canonicalize the receipt sink base {} for comparison \
                 against the OS-resolved ProgramData root: {e}",
                base.display()
            ))
        })?;
        let canonical_known = std::fs::canonicalize(&known).map_err(|e| {
            NonoError::Snapshot(format!(
                "broker receipt sink: cannot canonicalize the OS-resolved ProgramData root {}: {e}",
                known.display()
            ))
        })?;
        if canonical_base != canonical_known {
            return Err(NonoError::Snapshot(format!(
                "broker receipt sink: the receipt sink base ({}) is not the OS-resolved \
                 machine-wide ProgramData root ({}); refusing to write receipts there",
                base.display(),
                known.display()
            )));
        }
        let long = nono::long_path_name(&known)?;
        Ok(long.join("nono").join("receipts"))
    }

    // ── Hardened-sink mirror (Phase 126.1 plan 46, R4-B-CR-01) ──
    //
    // SOURCE OF TRUTH: `crates/nono-cli/src/receipt_sink.rs` (`SinkShape`,
    // `classify_sink_sddl`, `hardened_sink_entries`, `chain_file_entries`,
    // `check_chain_file_shape`). This crate cannot depend on nono-cli, and
    // the trustee rule is policy, so it stays out of the policy-free core
    // library (CLAUDE.md). The constants below are hand-mirrored;
    // `receipt_sink::tests::broker_sink_rule_matches_cli` reads this file and
    // fails on any difference.

    /// Mirror of `HARDENED_SINK_USERS_RIGHTS`.
    const MIRROR_USERS_RIGHTS: u32 = 0x0012_00AF;
    /// Mirror of `HARDENED_SINK_OWNER_RIGHTS_MAX`.
    const MIRROR_OWNER_RIGHTS_MAX: u32 = 0x0012_00A9;
    /// Mirror of `CHAIN_FILE_USER_RIGHTS`.
    const MIRROR_CHAIN_FILE_USER_RIGHTS: u32 = 0x0012_008D;
    /// Mirror of `CHAIN_FILE_OWNER_RIGHTS`.
    const MIRROR_CHAIN_FILE_OWNER_RIGHTS: u32 = 0x0012_0089;
    /// Mirror of `CHAIN_FILE_APPEND_ACCESS`.
    const MIRROR_CHAIN_FILE_APPEND_ACCESS: u32 = 0x0010_0004;
    /// Mirror of `CHAIN_FILE_SHARE` (plan 126.1-77): FILE_SHARE_READ |
    /// FILE_SHARE_WRITE, never FILE_SHARE_DELETE.
    const MIRROR_CHAIN_FILE_SHARE: u32 = 0x0000_0003;
    /// FILE_GENERIC_READ: the access of every chain-file read and hold.
    const MIRROR_CHAIN_FILE_READ_ACCESS: u32 =
        windows_sys::Win32::Storage::FileSystem::FILE_GENERIC_READ;
    /// Mirror of `MEDIUM_INTEGRITY_RID`.
    const MIRROR_MEDIUM_INTEGRITY_RID: u32 = 0x2000;
    const MIRROR_SYSTEM_SID: &str = "S-1-5-18";
    const MIRROR_ADMINISTRATORS_SID: &str = "S-1-5-32-544";
    const MIRROR_USERS_SID: &str = "S-1-5-32-545";
    const MIRROR_OWNER_RIGHTS_SID: &str = "S-1-3-4";
    const MIRROR_TRUSTED_INSTALLER_SID: &str =
        "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464";
    /// Mirror of `TRUSTED_SINK_SIDS`.
    const MIRROR_TRUSTED_SIDS: [&str; 3] = [
        MIRROR_SYSTEM_SID,
        MIRROR_ADMINISTRATORS_SID,
        MIRROR_TRUSTED_INSTALLER_SID,
    ];
    /// Mirror of `EVERYONE_SID` (alias `WD`).
    const MIRROR_EVERYONE_SID: &str = "S-1-1-0";
    /// Mirror of `AUTHENTICATED_USERS_SID` (alias `AU`).
    const MIRROR_AUTHENTICATED_USERS_SID: &str = "S-1-5-11";
    /// Mirror of `INTERACTIVE_SID` (alias `IU`).
    const MIRROR_INTERACTIVE_SID: &str = "S-1-5-4";
    /// Mirror of `CREATOR_OWNER_SID` (alias `CO`).
    const MIRROR_CREATOR_OWNER_SID: &str = "S-1-3-0";
    /// Mirror of `SYSTEM_MANDATORY_LABEL_NO_WRITE_UP` (plan 126.1-59).
    const MIRROR_NO_WRITE_UP: u32 = 0x1;
    /// Mirror of `LEGACY_SINK_LABEL_MASK` (plan 126.1-74, R6-B-CR-01): the
    /// Legacy guard's label mask, written at the MEDIUM level. `NO_WRITE_UP`
    /// only; it replaces the phase-118 Low `NO_READ_UP | NO_EXECUTE_UP`
    /// label, which admitted a same-user Low-IL creator (the PTY arm's
    /// child).
    const MIRROR_LEGACY_SINK_LABEL_MASK: u32 = 0x1;
    /// Mirror of `REACL_OR_DELETE_CLASS` (plan 126.1-56): `FILE_DELETE_CHILD |
    /// DELETE | WRITE_DAC | WRITE_OWNER | GENERIC_WRITE | GENERIC_ALL`. The
    /// ONE rights class of the Ancestor rule and the broad-grant rule.
    const MIRROR_REACL_OR_DELETE_CLASS: u32 = 0x500D_0040;

    const _: () = {
        use windows_sys::Win32::Foundation::{GENERIC_ALL, GENERIC_WRITE};
        use windows_sys::Win32::Storage::FileSystem::{
            DELETE, FILE_DELETE_CHILD, WRITE_DAC, WRITE_OWNER,
        };
        use windows_sys::Win32::System::SystemServices::SYSTEM_MANDATORY_LABEL_NO_WRITE_UP;
        assert!(
            MIRROR_REACL_OR_DELETE_CLASS
                == FILE_DELETE_CHILD
                    | DELETE
                    | WRITE_DAC
                    | WRITE_OWNER
                    | GENERIC_WRITE
                    | GENERIC_ALL
        );
        assert!(MIRROR_NO_WRITE_UP == SYSTEM_MANDATORY_LABEL_NO_WRITE_UP);
        assert!(MIRROR_LEGACY_SINK_LABEL_MASK == SYSTEM_MANDATORY_LABEL_NO_WRITE_UP);
    };

    // Mirror of `LegacyReason`'s `Display` texts (plan 126.1-59), one named
    // constant per text so the CLI-side drift test can compare them. The
    // UntrustedAncestor text is `PREFIX <ancestor> SUFFIX`.
    const MIRROR_REASON_NONE: &str = "the sink is in the hardened shape";
    const MIRROR_REASON_DESCRIPTOR: &str = "its owner or DACL is not in the hardened shape";
    const MIRROR_REASON_FOREIGN_OWNER: &str =
        "it is capped by OWNER RIGHTS but owned by a user other than the current user";
    const MIRROR_REASON_LABEL: &str = "it carries a mandatory label below Medium, or any label \
         without NO_WRITE_UP (effective or inheritable)";
    const MIRROR_REASON_UNTRUSTED_ANCESTOR_PREFIX: &str = "its ancestor ";
    const MIRROR_REASON_UNTRUSTED_ANCESTOR_SUFFIX: &str =
        " is not owned by SYSTEM, Administrators or TrustedInstaller, or lets another principal \
         re-ACL, re-own, rename or delete it";

    /// Mirror of `SinkShape`.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum BrokerSinkShape {
        Hardened,
        Legacy,
    }

    /// Mirror of `LegacyReason` (plan 126.1-59): why a sink is Legacy.
    #[derive(Debug, Clone, PartialEq, Eq)]
    enum BrokerLegacyReason {
        /// The sink is Hardened.
        None,
        /// The owner or DACL is not in the hardened shape.
        Descriptor,
        /// Capped by OWNER RIGHTS but owned by another user.
        ForeignOwner,
        /// A label below Medium, or any label without NO_WRITE_UP (effective
        /// or inheritable).
        Label,
        /// The first ancestor, top-down, that fails the Ancestor rule.
        UntrustedAncestor(PathBuf),
    }

    impl std::fmt::Display for BrokerLegacyReason {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            match self {
                BrokerLegacyReason::None => f.write_str(MIRROR_REASON_NONE),
                BrokerLegacyReason::Descriptor => f.write_str(MIRROR_REASON_DESCRIPTOR),
                BrokerLegacyReason::ForeignOwner => f.write_str(MIRROR_REASON_FOREIGN_OWNER),
                BrokerLegacyReason::Label => f.write_str(MIRROR_REASON_LABEL),
                BrokerLegacyReason::UntrustedAncestor(ancestor) => write!(
                    f,
                    "{MIRROR_REASON_UNTRUSTED_ANCESTOR_PREFIX}{}{MIRROR_REASON_UNTRUSTED_ANCESTOR_SUFFIX}",
                    ancestor.display()
                ),
            }
        }
    }

    /// The broker's sink verdict: the shape and, for Legacy, why.
    type BrokerSinkVerdict = (BrokerSinkShape, BrokerLegacyReason);

    const BROKER_HARDENED: BrokerSinkVerdict =
        (BrokerSinkShape::Hardened, BrokerLegacyReason::None);

    fn broker_legacy(reason: BrokerLegacyReason) -> BrokerSinkVerdict {
        (BrokerSinkShape::Legacy, reason)
    }

    /// One parsed ACE (mirror of `SddlAce`).
    struct MirrorAce<'a> {
        ace_type: &'a str,
        flags: &'a str,
        rights: &'a str,
        trustee: &'a str,
    }

    /// Mirror of `alias_to_sid`: the 8 aliases the sink, ancestor and
    /// broad-grant rules can meet; every other alias is returned unchanged
    /// (fail closed).
    fn mirror_alias_to_sid(trustee: &str) -> &str {
        match trustee {
            "SY" => MIRROR_SYSTEM_SID,
            "BA" => MIRROR_ADMINISTRATORS_SID,
            "BU" => MIRROR_USERS_SID,
            "OW" => MIRROR_OWNER_RIGHTS_SID,
            "WD" => MIRROR_EVERYONE_SID,
            "AU" => MIRROR_AUTHENTICATED_USERS_SID,
            "IU" => MIRROR_INTERACTIVE_SID,
            "CO" => MIRROR_CREATOR_OWNER_SID,
            other => other,
        }
    }

    fn mirror_is_trusted_sid(trustee: &str) -> bool {
        MIRROR_TRUSTED_SIDS.contains(&mirror_alias_to_sid(trustee))
    }

    fn mirror_split_owner_dacl(sddl: &str) -> Option<(&str, &str)> {
        let rest = sddl.strip_prefix("O:")?;
        let dacl_at = rest.find("D:")?;
        let owner_end = rest.find("G:").filter(|g| *g < dacl_at).unwrap_or(dacl_at);
        let owner = &rest[..owner_end];
        if owner.is_empty() {
            return None;
        }
        Some((owner, &rest[dacl_at..]))
    }

    fn mirror_dacl_flags_protected(flags: &str) -> bool {
        let mut rest = flags;
        let mut protected = false;
        while !rest.is_empty() {
            if let Some(r) = rest.strip_prefix('P') {
                protected = true;
                rest = r;
            } else if let Some(r) = rest.strip_prefix("AI").or_else(|| rest.strip_prefix("AR")) {
                rest = r;
            } else {
                return false;
            }
        }
        protected
    }

    fn mirror_parse_dacl_sddl(
        sddl: &str,
    ) -> std::result::Result<(&str, Vec<MirrorAce<'_>>), String> {
        let body = sddl
            .strip_prefix("D:")
            .ok_or_else(|| format!("not a DACL SDDL: {sddl}"))?;
        let (flags, mut rest) = match body.find('(') {
            Some(i) => (&body[..i], &body[i..]),
            None => (body, ""),
        };
        let mut aces = Vec::new();
        while !rest.is_empty() {
            let inner = rest
                .strip_prefix('(')
                .ok_or_else(|| "malformed ACE list".to_string())?;
            let close = inner
                .find(')')
                .ok_or_else(|| "unterminated ACE".to_string())?;
            let ace = &inner[..close];
            if ace.contains('(') {
                return Err("nested parenthesis in an ACE (conditional ACE)".to_string());
            }
            let fields: Vec<&str> = ace.split(';').collect();
            if fields.len() != 6 {
                return Err(format!("ACE with {} fields: ({ace})", fields.len()));
            }
            aces.push(MirrorAce {
                ace_type: fields[0],
                flags: fields[1],
                rights: fields[2],
                trustee: fields[5],
            });
            rest = &inner[close + 1..];
        }
        Ok((flags, aces))
    }

    /// Mirror of `sddl_rights_to_mask`; unknown symbols are every right.
    fn mirror_sddl_rights_to_mask(rights: &str) -> u32 {
        if let Some(hex) = rights
            .strip_prefix("0x")
            .or_else(|| rights.strip_prefix("0X"))
        {
            return u32::from_str_radix(hex, 16).unwrap_or(u32::MAX);
        }
        let bytes = rights.as_bytes();
        if bytes.is_empty() || bytes.len() & 1 == 1 {
            return u32::MAX;
        }
        let mut mask = 0u32;
        for pair in bytes.chunks(2) {
            mask |= match pair {
                b"FA" => 0x001F_01FF,
                b"FR" => 0x0012_0089,
                b"FW" => 0x0012_0116,
                b"FX" => 0x0012_00A0,
                b"GA" => 0x1000_0000,
                b"GR" => 0x8000_0000,
                b"GW" => 0x4000_0000,
                b"GX" => 0x2000_0000,
                b"RC" => 0x0002_0000,
                b"SD" => 0x0001_0000,
                b"WD" => 0x0004_0000,
                b"WO" => 0x0008_0000,
                b"CC" => 0x0000_0001,
                b"DC" => 0x0000_0002,
                b"LC" => 0x0000_0004,
                b"SW" => 0x0000_0008,
                b"RP" => 0x0000_0010,
                b"WP" => 0x0000_0020,
                b"DT" => 0x0000_0040,
                b"LO" => 0x0000_0080,
                b"CR" => 0x0000_0100,
                _ => u32::MAX,
            };
        }
        mask
    }

    /// Mirror of `labels_hardened` (R5-B-IN-01, plan 126.1-73 R6-B-WR-03):
    /// `true` when EVERY label ACE, effective, inheritable or inherit-only,
    /// is at least Medium AND carries `NO_WRITE_UP` (an inheritable label
    /// reaches every chain file as an effective one). The flags play no part.
    /// No label passes.
    fn mirror_labels_hardened(labels: &[nono::MandatoryLabelAce]) -> bool {
        labels
            .iter()
            .all(|ace| ace.rid >= MIRROR_MEDIUM_INTEGRITY_RID && ace.mask & MIRROR_NO_WRITE_UP != 0)
    }

    /// Mirror of `classify_sink_sddl` (plan 126.1-55 rules): the DACL
    /// (Descriptor, including a non-trusted owner without the OWNER RIGHTS
    /// cap), then the owner of a capped sink must be trusted or the CURRENT
    /// user (ForeignOwner), then every label ACE (Label). The first failure is
    /// the reason.
    fn broker_classify_sink_sddl(
        sddl: &str,
        labels: &[nono::MandatoryLabelAce],
        current_user_sid: &str,
    ) -> BrokerSinkVerdict {
        let Some((owner, dacl)) = mirror_split_owner_dacl(sddl) else {
            return broker_legacy(BrokerLegacyReason::Descriptor);
        };
        let Ok((flags, aces)) = mirror_parse_dacl_sddl(dacl) else {
            return broker_legacy(BrokerLegacyReason::Descriptor);
        };
        if !mirror_dacl_flags_protected(flags) {
            return broker_legacy(BrokerLegacyReason::Descriptor);
        }
        let mut owner_capped = false;
        for ace in &aces {
            match ace.ace_type {
                "D" => continue,
                "A" => {}
                _ => return broker_legacy(BrokerLegacyReason::Descriptor),
            }
            if mirror_is_trusted_sid(ace.trustee) {
                continue;
            }
            let sid = mirror_alias_to_sid(ace.trustee);
            let mask = mirror_sddl_rights_to_mask(ace.rights);
            if !ace.flags.is_empty() {
                return broker_legacy(BrokerLegacyReason::Descriptor);
            }
            if sid == MIRROR_USERS_SID && mask == MIRROR_USERS_RIGHTS {
                continue;
            }
            if sid == MIRROR_OWNER_RIGHTS_SID && mask & !MIRROR_OWNER_RIGHTS_MAX == 0 {
                owner_capped = true;
                continue;
            }
            return broker_legacy(BrokerLegacyReason::Descriptor);
        }
        if !mirror_is_trusted_sid(owner) {
            if !owner_capped {
                return broker_legacy(BrokerLegacyReason::Descriptor);
            }
            if mirror_alias_to_sid(owner) != current_user_sid {
                return broker_legacy(BrokerLegacyReason::ForeignOwner);
            }
        }
        if !mirror_labels_hardened(labels) {
            return broker_legacy(BrokerLegacyReason::Label);
        }
        BROKER_HARDENED
    }

    /// Mirror of `sddl_flags_inherit_only`: an SDDL ACE flag string carries
    /// `IO` (two-letter tokens).
    fn mirror_sddl_flags_inherit_only(flags: &str) -> bool {
        flags.as_bytes().chunks(2).any(|t| t == b"IO")
    }

    /// Mirror of `classify_ancestor_sddl`, the ONE Ancestor rule (plan
    /// 126.1-56), with the same error texts: the owner must be SYSTEM,
    /// Administrators or TrustedInstaller; a missing or NULL DACL fails; only
    /// allow and deny ACEs; deny and inherit-only ACEs are skipped; no other
    /// trustee may hold a right in [`MIRROR_REACL_OR_DELETE_CLASS`].
    fn broker_classify_ancestor_sddl(sddl: &str) -> std::result::Result<(), String> {
        let owner_start = sddl
            .strip_prefix("O:")
            .ok_or_else(|| "no owner in the security descriptor".to_string())?;
        let d_at = owner_start.find("D:").ok_or_else(|| {
            "the object has no DACL (a missing DACL grants everyone full access)".to_string()
        })?;
        let owner = &owner_start[..d_at];
        if owner.is_empty() || !mirror_is_trusted_sid(owner) {
            return Err(format!(
                "the owner ({owner}) is not SYSTEM, Administrators or TrustedInstaller; an owner \
                 holds implicit WRITE_DAC"
            ));
        }
        let (flags, aces) = mirror_parse_dacl_sddl(&owner_start[d_at..])?;
        if flags.contains("NO_ACCESS_CONTROL") {
            return Err("the object has a NULL DACL (everyone has full access)".to_string());
        }
        for ace in &aces {
            match ace.ace_type {
                // A deny ACE only subtracts rights; ignoring it is the stricter reading.
                "D" => continue,
                "A" => {}
                other => return Err(format!("unsupported ACE type {other:?}")),
            }
            if mirror_is_trusted_sid(ace.trustee) || mirror_sddl_flags_inherit_only(ace.flags) {
                continue;
            }
            let bad = mirror_sddl_rights_to_mask(ace.rights) & MIRROR_REACL_OR_DELETE_CLASS;
            if bad != 0 {
                return Err(format!(
                    "trustee {} holds write-class rights 0x{bad:08X} (ACE rights {})",
                    ace.trustee, ace.rights
                ));
            }
        }
        Ok(())
    }

    /// Mirror of `BROAD_PRINCIPAL_SIDS`: Everyone, Authenticated Users, Users
    /// and Interactive.
    const MIRROR_BROAD_PRINCIPAL_SIDS: [&str; 4] = [
        MIRROR_EVERYONE_SID,
        MIRROR_AUTHENTICATED_USERS_SID,
        MIRROR_USERS_SID,
        MIRROR_INTERACTIVE_SID,
    ];

    /// Mirror of `broad_principal_can_reacl_or_delete` (plan 126.1-57): `true`
    /// when a broad principal (alias-normalized) holds any right in
    /// [`MIRROR_REACL_OR_DELETE_CLASS`] through an allow ACE that is not
    /// inherit-only. Fail closed: an unparseable descriptor, a NULL DACL, or
    /// a non-allow/deny ACE type for a broad principal is `true`.
    ///
    /// Proven equal to the CLI's over the shared table (plan 126.1-59); the
    /// broker's guard and writer refuse a Legacy sink it holds for
    /// ([`broker_refuse_broad_grant`], plan 126.1-60).
    fn broker_broad_principal_can_reacl_or_delete(sddl: &str) -> bool {
        let Some((_, dacl)) = mirror_split_owner_dacl(sddl) else {
            return true;
        };
        let Ok((flags, aces)) = mirror_parse_dacl_sddl(dacl) else {
            return true;
        };
        if flags.contains("NO_ACCESS_CONTROL") {
            return true;
        }
        aces.iter().any(|ace| {
            if ace.ace_type == "D" || mirror_sddl_flags_inherit_only(ace.flags) {
                return false;
            }
            if !MIRROR_BROAD_PRINCIPAL_SIDS.contains(&mirror_alias_to_sid(ace.trustee)) {
                return false;
            }
            ace.ace_type != "A"
                || mirror_sddl_rights_to_mask(ace.rights) & MIRROR_REACL_OR_DELETE_CLASS != 0
        })
    }

    /// Mirror of `same_path_by_component`: a verbatim prefix (`\\?\C:`,
    /// `\\?\UNC\`) equals its plain form, the drive letter, UNC server/share
    /// and every `Normal` component compare ASCII case-insensitively,
    /// everything else exactly, and the component counts must agree. Never a
    /// string comparison.
    fn mirror_same_path_by_component(a: &std::path::Path, b: &std::path::Path) -> bool {
        use std::path::{Component, Prefix};

        fn plain(p: Prefix<'_>) -> Prefix<'_> {
            match p {
                Prefix::VerbatimDisk(d) => Prefix::Disk(d),
                Prefix::VerbatimUNC(server, share) => Prefix::UNC(server, share),
                other => other,
            }
        }
        let mut left = a.components();
        let mut right = b.components();
        loop {
            match (left.next(), right.next()) {
                (None, None) => return true,
                (Some(Component::Prefix(x)), Some(Component::Prefix(y))) => {
                    let same = match (plain(x.kind()), plain(y.kind())) {
                        (Prefix::Disk(p), Prefix::Disk(q)) => p.eq_ignore_ascii_case(&q),
                        (Prefix::UNC(s1, h1), Prefix::UNC(s2, h2)) => {
                            s1.eq_ignore_ascii_case(s2) && h1.eq_ignore_ascii_case(h2)
                        }
                        (p, q) => p == q,
                    };
                    if !same {
                        return false;
                    }
                }
                (Some(Component::Normal(x)), Some(Component::Normal(y))) => {
                    if !x.eq_ignore_ascii_case(y) {
                        return false;
                    }
                }
                (Some(x), Some(y)) => {
                    if x != y {
                        return false;
                    }
                }
                _ => return false,
            }
        }
    }

    /// Mirror of `check_sink_final_path`: the final path of the held sink
    /// handle must be the walk's last entry (the sink's parent, opened
    /// no-follow) joined with the sink's own name, compared by component.
    fn broker_check_sink_final_path(
        sink: &std::fs::File,
        dir: &std::path::Path,
        walked: &[(PathBuf, String)],
    ) -> NonoResult<()> {
        let invalid = |what: String| {
            NonoError::Io(std::io::Error::new(std::io::ErrorKind::InvalidData, what))
        };
        let name = dir
            .file_name()
            .ok_or_else(|| invalid(format!("the sink path {} has no final name", dir.display())))?;
        let (parent, _) = walked.last().ok_or_else(|| {
            invalid(format!(
                "the sink path {} has no parent directory",
                dir.display()
            ))
        })?;
        let final_path = nono::final_path_of_handle(sink).map_err(|e| {
            NonoError::Io(std::io::Error::new(
                e.kind(),
                format!("reading the final path of the sink {}: {e}", dir.display()),
            ))
        })?;
        let expected = parent.join(name);
        if !mirror_same_path_by_component(&final_path, &expected) {
            return Err(invalid(format!(
                "the sink {} resolves elsewhere: it opens as {}",
                dir.display(),
                final_path.display()
            )));
        }
        Ok(())
    }

    /// Mirror of `sink_verdict` (plan 126.1-56 order), read from the actual
    /// object (R5-B-CR-01):
    ///
    /// 1. `dir` (absolute) is brought to its long form with
    ///    [`nono::long_path_name`]: the broker does not trust the argv
    ///    spelling, and the walk fails closed on an 8.3 component;
    /// 2. the sink is opened with [`nono::open_directory_holding`] (a reparse
    ///    point at the sink, or a non-directory, is `Err`), and its owner,
    ///    DACL and every label ACE are read through THAT handle and
    ///    classified for the current user ([`broker_classify_sink_sddl`]);
    /// 3. every ancestor is opened top-down, no-follow, by
    ///    [`nono::walk_ancestors_no_follow`] (a reparse point at ANY
    ///    component is `Err`), and the sink handle's final path must equal
    ///    the walked parent joined with the sink's name, by component;
    /// 4. a Legacy leaf keeps its own reason; otherwise the first ancestor,
    ///    top-down, that fails [`broker_classify_ancestor_sddl`] makes the
    ///    sink Legacy([`BrokerLegacyReason::UntrustedAncestor`]).
    ///
    /// Test-only since plan 126.1-60: production callers take the holds with
    /// the verdict ([`broker_held_sink_verdict`]), so a verdict is never read
    /// and then dropped before a write (mirror of the CLI's `sink_verdict`).
    ///
    /// # Errors
    ///
    /// `Err` (never Legacy-by-default, never "no label") on a relative path,
    /// a path whose long form cannot be read, a reparse point or a
    /// non-directory anywhere in the chain, a final path elsewhere, or a
    /// descriptor, label, final path or current-user SID that cannot be read.
    #[cfg(test)]
    fn broker_sink_verdict(dir: &std::path::Path) -> NonoResult<BrokerSinkVerdict> {
        broker_sink_verdict_held(dir).map(|held| held.verdict)
    }

    /// Mirror of `HeldSink` (plan 126.1-57): the sink and its parent, both
    /// opened with [`nono::open_directory_holding`] (`FILE_LIST_DIRECTORY`,
    /// no `FILE_SHARE_DELETE`), so neither can be renamed, deleted or swapped
    /// while this lives. `path` is the verified long-form spelling every
    /// write into the sink uses while this is held.
    #[derive(Debug)]
    struct BrokerHeldSink {
        path: PathBuf,
        sink: std::fs::File,
        _parent: std::fs::File,
    }

    impl BrokerHeldSink {
        /// The verified long-form sink path the holds name.
        fn path(&self) -> &std::path::Path {
            &self.path
        }

        /// Mirror of `HeldSink::labels` (plan 126.1-74): every mandatory-label
        /// ACE of the HELD sink, read through the holding handle.
        fn labels(&self) -> NonoResult<Vec<nono::MandatoryLabelAce>> {
            nono::mandatory_label_aces_of_file(&self.sink, &self.path)
        }
    }

    /// Mirror of `HeldVerdict`: the verdict read from the held sink, the
    /// owner+DACL SDDL it was read from, the first walked ancestor carrying a
    /// broad grant, and the holds themselves.
    #[derive(Debug)]
    struct BrokerHeldVerdict {
        verdict: BrokerSinkVerdict,
        sddl: String,
        /// Mirror of `HeldVerdict::broad_ancestor` (plan 126.1-73,
        /// R6-B-IN-02): the first walked ancestor, top-down, on which
        /// [`broker_broad_principal_can_reacl_or_delete`] holds, computed for
        /// every verdict and also under the test-only trusted-chain seam.
        broad_ancestor: Option<PathBuf>,
        /// Mirror of `HeldVerdict::labels` (plan 126.1-75): every label ACE
        /// the verdict was read from, for [`broker_legacy_guard_action`].
        labels: Vec<nono::MandatoryLabelAce>,
        held: BrokerHeldSink,
    }

    /// Mirror of `hold_walked_parent`: hold the sink's parent (the walk's
    /// last entry) with [`nono::open_directory_holding`], and require its
    /// final path to be the walked parent, by component.
    fn broker_hold_walked_parent(walked: &[(PathBuf, String)]) -> NonoResult<std::fs::File> {
        let invalid = |what: String| {
            NonoError::Io(std::io::Error::new(std::io::ErrorKind::InvalidData, what))
        };
        let (parent, _) = walked
            .last()
            .ok_or_else(|| invalid("the sink path has no parent directory".to_string()))?;
        let held = nono::open_directory_holding(parent)?;
        let final_path = nono::final_path_of_handle(&held).map_err(|e| {
            NonoError::Io(std::io::Error::new(
                e.kind(),
                format!(
                    "reading the final path of the sink parent {}: {e}",
                    parent.display()
                ),
            ))
        })?;
        if !mirror_same_path_by_component(&final_path, parent) {
            return Err(invalid(format!(
                "the sink parent {} resolves elsewhere: it opens as {}",
                parent.display(),
                final_path.display()
            )));
        }
        Ok(held)
    }

    /// Mirror of `sink_verdict_with` (plan 126.1-57): the verdict above,
    /// returning the holding handles (sink and parent) and the sink's SDDL.
    fn broker_sink_verdict_held(dir: &std::path::Path) -> NonoResult<BrokerHeldVerdict> {
        if !dir.is_absolute() {
            return Err(NonoError::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!("the sink path {} is not absolute", dir.display()),
            )));
        }
        let long = nono::long_path_name(dir)?;
        let dir = long.as_path();
        // TEST-ONLY trusted-chain seam (mirror of the CLI's plan-56 seam): a
        // scratch sink under %TEMP% has user-owned ancestors, so the Ancestor
        // RULE is skipped for a sink under a `TrustedChain` root. The walk
        // (reparse refusal, final-path check) still runs. No such seam exists
        // in a non-test build.
        #[cfg(test)]
        let chain_trusted_by_seam = broker_test_sink_chain::trusts_chain_of(dir);
        #[cfg(not(test))]
        let chain_trusted_by_seam = false;

        let sink = nono::open_directory_holding(dir)?;
        let sddl = nono::owner_dacl_sddl_of_file(&sink, dir)?;
        let labels = nono::mandatory_label_aces_of_file(&sink, dir)?;
        let current_user = nono::current_user_sid_string()?;
        let leaf = broker_classify_sink_sddl(&sddl, &labels, &current_user);

        let walked = nono::walk_ancestors_no_follow(dir)?;
        broker_check_sink_final_path(&sink, dir, &walked)?;
        let parent = broker_hold_walked_parent(&walked)?;

        let mut verdict = leaf;
        if verdict.0 == BrokerSinkShape::Hardened && !chain_trusted_by_seam {
            if let Some((ancestor, _)) = walked
                .iter()
                .find(|(_, ancestor_sddl)| broker_classify_ancestor_sddl(ancestor_sddl).is_err())
            {
                verdict = broker_legacy(BrokerLegacyReason::UntrustedAncestor(ancestor.clone()));
            }
        }
        // TEST-ONLY verdict seam (mirror of the CLI's plan-75 seam): a
        // foreign owner cannot be set without elevation, so a test can force
        // `Legacy(ForeignOwner)` on a sink it created. No such seam exists in
        // a non-test build.
        #[cfg(test)]
        let forced_foreign_owner = broker_sink_test_hooks::forces_foreign_owner(dir);
        #[cfg(not(test))]
        let forced_foreign_owner = false;
        if forced_foreign_owner {
            verdict = broker_legacy(BrokerLegacyReason::ForeignOwner);
        }
        // The broad-grant rule over every walked ancestor (plan 126.1-73):
        // not skipped by the trusted-chain seam, which covers the Ancestor
        // rule only.
        let broad_ancestor = walked
            .iter()
            .find(|(_, ancestor_sddl)| broker_broad_principal_can_reacl_or_delete(ancestor_sddl))
            .map(|(ancestor, _)| ancestor.clone());
        Ok(BrokerHeldVerdict {
            verdict,
            sddl,
            broad_ancestor,
            labels,
            held: BrokerHeldSink {
                path: long,
                sink,
                _parent: parent,
            },
        })
    }

    /// TEST-ONLY trusted-chain seam for the broker (mirror of the CLI's
    /// `test_sink_root::Override::with_trusted_chain`, plan 126.1-56
    /// semantics): while a [`broker_test_sink_chain::TrustedChain`] lives,
    /// every ancestor of a sink under its root, from the sink's parent up to
    /// the volume root, counts as trusted for the Ancestor RULE only;
    /// [`broker_sink_verdict`] still opens each of them no-follow, refuses a
    /// reparse point and checks the final path. For %TEMP% scratch roots
    /// only. Compiled only under `cfg(test)`.
    #[cfg(test)]
    mod broker_test_sink_chain {
        use std::path::{Path, PathBuf};
        use std::sync::{Mutex, MutexGuard, PoisonError};

        static ROOT: Mutex<Option<PathBuf>> = Mutex::new(None);
        static SERIAL: Mutex<()> = Mutex::new(());

        /// True when a [`TrustedChain`] is installed and `dir` lies under its
        /// root, compared by component (`Path::starts_with`).
        pub(super) fn trusts_chain_of(dir: &Path) -> bool {
            ROOT.lock()
                .unwrap_or_else(PoisonError::into_inner)
                .as_ref()
                .is_some_and(|root| dir.starts_with(root))
        }

        /// Held by every [`TrustedChain`] and by tests that need no seam to
        /// be installed.
        pub(super) fn serial() -> MutexGuard<'static, ()> {
            SERIAL.lock().unwrap_or_else(PoisonError::into_inner)
        }

        /// RAII: the seam covers `root` while this lives; dropping it (also
        /// on unwind) clears it.
        pub(super) struct TrustedChain {
            _serial: MutexGuard<'static, ()>,
        }

        impl TrustedChain {
            pub(super) fn install(root: &Path) -> Self {
                let serial = serial();
                // Kept in long form, like the verdict's sink path. A root that
                // does not exist keeps its spelling (the seam then does not
                // match, which is stricter).
                let root = nono::long_path_name(root).unwrap_or_else(|_| root.to_path_buf());
                *ROOT.lock().unwrap_or_else(PoisonError::into_inner) = Some(root);
                Self { _serial: serial }
            }
        }

        impl Drop for TrustedChain {
            fn drop(&mut self) {
                *ROOT.lock().unwrap_or_else(PoisonError::into_inner) = None;
            }
        }
    }

    /// Mirror of `hardened_sink_entries`.
    fn broker_hardened_sink_entries() -> Vec<nono::ProtectedAce> {
        vec![
            nono::ProtectedAce {
                sid: MIRROR_SYSTEM_SID.to_string(),
                mask: nono::PROTECTED_ACE_FULL_CONTROL,
                inherit: true,
            },
            nono::ProtectedAce {
                sid: MIRROR_ADMINISTRATORS_SID.to_string(),
                mask: nono::PROTECTED_ACE_FULL_CONTROL,
                inherit: true,
            },
            nono::ProtectedAce {
                sid: MIRROR_USERS_SID.to_string(),
                mask: MIRROR_USERS_RIGHTS,
                inherit: false,
            },
            nono::ProtectedAce {
                sid: MIRROR_OWNER_RIGHTS_SID.to_string(),
                mask: MIRROR_OWNER_RIGHTS_MAX,
                inherit: false,
            },
        ]
    }

    /// Mirror of `chain_file_entries`: SY full, BA full, the writing user
    /// read + append, OWNER RIGHTS read; none inheritable.
    fn broker_chain_file_entries(user_sid: &str) -> Vec<nono::ProtectedAce> {
        vec![
            nono::ProtectedAce {
                sid: MIRROR_SYSTEM_SID.to_string(),
                mask: nono::PROTECTED_ACE_FULL_CONTROL,
                inherit: false,
            },
            nono::ProtectedAce {
                sid: MIRROR_ADMINISTRATORS_SID.to_string(),
                mask: nono::PROTECTED_ACE_FULL_CONTROL,
                inherit: false,
            },
            nono::ProtectedAce {
                sid: user_sid.to_string(),
                mask: MIRROR_CHAIN_FILE_USER_RIGHTS,
                inherit: false,
            },
            nono::ProtectedAce {
                sid: MIRROR_OWNER_RIGHTS_SID.to_string(),
                mask: MIRROR_CHAIN_FILE_OWNER_RIGHTS,
                inherit: false,
            },
        ]
    }

    /// Mirror of `check_chain_file_shape`.
    fn broker_check_chain_file_shape(
        sddl: &str,
        user_sid: &str,
    ) -> std::result::Result<(), String> {
        let (owner, dacl) = mirror_split_owner_dacl(sddl)
            .ok_or_else(|| "not an owner+DACL descriptor".to_string())?;
        let owner_sid = mirror_alias_to_sid(owner);
        if owner_sid != user_sid
            && owner_sid != MIRROR_SYSTEM_SID
            && owner_sid != MIRROR_ADMINISTRATORS_SID
        {
            return Err(format!("owner {owner} is not the current user"));
        }
        let (flags, aces) = mirror_parse_dacl_sddl(dacl)?;
        if !mirror_dacl_flags_protected(flags) {
            return Err("the DACL is not protected".to_string());
        }
        let mut want: Vec<(String, u32)> = broker_chain_file_entries(user_sid)
            .into_iter()
            .map(|e| (e.sid, e.mask))
            .collect();
        if aces.len() != want.len() {
            return Err(format!(
                "{} ACEs, expected exactly {}",
                aces.len(),
                want.len()
            ));
        }
        for ace in &aces {
            if ace.ace_type != "A" || !ace.flags.is_empty() {
                return Err(format!(
                    "unexpected ACE type/flags {:?}/{:?}",
                    ace.ace_type, ace.flags
                ));
            }
            let key = (
                mirror_alias_to_sid(ace.trustee).to_string(),
                mirror_sddl_rights_to_mask(ace.rights),
            );
            match want.iter().position(|w| *w == key) {
                Some(i) => {
                    want.swap_remove(i);
                }
                None => {
                    return Err(format!(
                        "unexpected ACE for {} with rights {}",
                        ace.trustee, ace.rights
                    ))
                }
            }
        }
        Ok(())
    }

    /// `true` when `dir`'s DACL holds any ACE (allow or deny) for `sid`, read
    /// by path (tests only; production reads through the held sink).
    #[cfg(test)]
    fn broker_sink_dacl_has_ace_for(dir: &std::path::Path, sid: &str) -> NonoResult<bool> {
        broker_sddl_has_ace_for(&nono::owner_dacl_sddl(dir)?, dir, sid)
    }

    /// Mirror of `sink_dacl_has_ace_for`: `true` when the sink's owner+DACL
    /// SDDL (read through the holding handle, see [`BrokerHeldVerdict`])
    /// holds any ACE (allow or deny) for `sid`.
    fn broker_sddl_has_ace_for(sddl: &str, dir: &std::path::Path, sid: &str) -> NonoResult<bool> {
        let (_, dacl) = mirror_split_owner_dacl(sddl).ok_or_else(|| {
            NonoError::Snapshot(format!(
                "broker receipt sink: unexpected descriptor shape on {}",
                dir.display()
            ))
        })?;
        let (_, aces) = mirror_parse_dacl_sddl(dacl).map_err(|e| {
            NonoError::Snapshot(format!(
                "broker receipt sink: cannot parse the DACL of {}: {e}",
                dir.display()
            ))
        })?;
        Ok(aces.iter().any(|a| mirror_alias_to_sid(a.trustee) == sid))
    }

    /// Open an existing broker segment for READ, check its owner and exact
    /// protected DACL through THAT handle, then read it through the same
    /// handle (no check-then-reopen window). `Ok(None)` when it does not
    /// exist.
    ///
    /// Plan 126.1-77 (R6-B-WR-02, mirror of `read_existing_segment`): the
    /// open is [`nono::open_file_no_follow`], so a file symlink, a junction
    /// or a directory at `<sid>.broker.jsonl` is refused through the handle,
    /// never followed to another segment. A hard link is not a reparse point;
    /// creating one to a protected chain file needs FILE_WRITE_ATTRIBUTES on
    /// the target, which the protected DACL grants no non-trusted principal.
    fn broker_read_existing_segment(
        file_path: &std::path::Path,
        user_sid: &str,
    ) -> NonoResult<Option<String>> {
        use std::io::Read as _;
        let mut file = match nono::open_file_no_follow(
            file_path,
            MIRROR_CHAIN_FILE_READ_ACCESS,
            MIRROR_CHAIN_FILE_SHARE,
        ) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => {
                return Err(NonoError::Snapshot(format!(
                    "broker receipt sink: failed to open existing sink file {} to resume its \
                     chain: {e}",
                    file_path.display()
                )))
            }
        };
        let sddl = broker_chain_file_descriptor(&file, file_path).map_err(|e| {
            broker_chain_file_read_error(e, file_path, MIRROR_CHAIN_FILE_DESCRIPTOR_READ_PREFIX)
        })?;
        broker_check_chain_file_shape(&sddl, user_sid).map_err(|reason| {
            NonoError::Snapshot(format!(
                "broker receipt sink: refusing to resume {}: its owner/DACL is not the \
                 protected chain-file shape ({reason})",
                file_path.display()
            ))
        })?;
        let mut existing = String::new();
        file.read_to_string(&mut existing).map_err(|e| {
            broker_chain_file_read_error(
                NonoError::Io(e),
                file_path,
                MIRROR_CHAIN_FILE_CONTENTS_READ_PREFIX,
            )
        })?;
        Ok(Some(existing))
    }

    /// Mirror of `CHAIN_FILE_DESCRIPTOR_READ_PREFIX` (plan 126.1-77).
    const MIRROR_CHAIN_FILE_DESCRIPTOR_READ_PREFIX: &str =
        "cannot read the descriptor of chain file";
    /// Mirror of `CHAIN_FILE_CONTENTS_READ_PREFIX`.
    const MIRROR_CHAIN_FILE_CONTENTS_READ_PREFIX: &str = "cannot read the contents of chain file";
    /// Mirror of `CHAIN_FILE_CREATE_PREFIX`.
    const MIRROR_CHAIN_FILE_CREATE_PREFIX: &str = "cannot create chain file";

    /// The sink a chain file lives in (its parent), for the remedy block.
    fn broker_chain_file_sink(path: &std::path::Path) -> &std::path::Path {
        path.parent().unwrap_or(path)
    }

    /// Mirror of `chain_file_read_error` (plan 126.1-77, R6-B-IN-03): a
    /// chain-file READ failure as `Snapshot` that says "read", never "apply",
    /// names the file, and carries the sink remedy (pointer, setup block,
    /// terminator).
    fn broker_chain_file_read_error(
        err: NonoError,
        path: &std::path::Path,
        prefix: &str,
    ) -> NonoError {
        let detail = broker_verdict_read_detail(&err).unwrap_or_else(|| err.to_string());
        NonoError::Snapshot(broker_render_sink_hint(
            broker_chain_file_sink(path),
            format!(
                "broker receipt sink: {prefix} {} ({detail}).",
                path.display()
            ),
            None,
        ))
    }

    /// Mirror of `chain_file_create_error`: a chain-file CREATE failure
    /// other than "already exists" as `Snapshot`, naming the file and the OS
    /// code, with the sink remedy.
    fn broker_chain_file_create_error(err: NonoError, path: &std::path::Path) -> NonoError {
        let detail = match &err {
            NonoError::DaclApplyFailed { hresult, .. }
            | NonoError::LabelApplyFailed { hresult, .. } => format!("OS error 0x{hresult:08X}"),
            other => other.to_string(),
        };
        NonoError::Snapshot(broker_render_sink_hint(
            broker_chain_file_sink(path),
            format!(
                "broker receipt sink: {MIRROR_CHAIN_FILE_CREATE_PREFIX} {} ({detail}).",
                path.display()
            ),
            None,
        ))
    }

    /// Test-only fault injection (mirror of the CLI's `chain_file_fault`).
    #[cfg(test)]
    mod broker_chain_file_fault {
        use std::cell::Cell;

        thread_local! {
            static DESCRIPTOR_READ: Cell<Option<u32>> = const { Cell::new(None) };
            static CREATE: Cell<Option<u32>> = const { Cell::new(None) };
        }

        /// Clears both faults on drop.
        pub(super) struct Injected;

        impl Drop for Injected {
            fn drop(&mut self) {
                DESCRIPTOR_READ.with(|c| c.set(None));
                CREATE.with(|c| c.set(None));
            }
        }

        pub(super) fn descriptor_read(code: u32) -> Injected {
            DESCRIPTOR_READ.with(|c| c.set(Some(code)));
            Injected
        }

        pub(super) fn create(code: u32) -> Injected {
            CREATE.with(|c| c.set(Some(code)));
            Injected
        }

        pub(super) fn descriptor_read_code() -> Option<u32> {
            DESCRIPTOR_READ.with(Cell::get)
        }

        pub(super) fn create_code() -> Option<u32> {
            CREATE.with(Cell::get)
        }
    }

    #[cfg(test)]
    fn broker_injected_chain_file_fault(
        code: Option<u32>,
        path: &std::path::Path,
    ) -> NonoResult<()> {
        match code {
            Some(hresult) => Err(NonoError::DaclApplyFailed {
                path: path.to_path_buf(),
                hresult,
                hint: "injected chain-file fault".to_string(),
            }),
            None => Ok(()),
        }
    }

    #[cfg(not(test))]
    fn broker_injected_chain_file_fault(
        _code: Option<u32>,
        _path: &std::path::Path,
    ) -> NonoResult<()> {
        Ok(())
    }

    #[cfg(test)]
    fn broker_injected_descriptor_read_code() -> Option<u32> {
        broker_chain_file_fault::descriptor_read_code()
    }

    #[cfg(not(test))]
    fn broker_injected_descriptor_read_code() -> Option<u32> {
        None
    }

    #[cfg(test)]
    fn broker_injected_create_code() -> Option<u32> {
        broker_chain_file_fault::create_code()
    }

    #[cfg(not(test))]
    fn broker_injected_create_code() -> Option<u32> {
        None
    }

    /// The owner and DACL of an open chain file, read through its handle.
    fn broker_chain_file_descriptor(
        file: &std::fs::File,
        path: &std::path::Path,
    ) -> NonoResult<String> {
        broker_injected_chain_file_fault(broker_injected_descriptor_read_code(), path)?;
        nono::owner_dacl_sddl_of_file(file, path)
    }

    /// Create a chain file atomically with its protected DACL (`CREATE_NEW`).
    fn broker_create_chain_file(
        path: &std::path::Path,
        user_sid: &str,
    ) -> NonoResult<std::fs::File> {
        broker_injected_chain_file_fault(broker_injected_create_code(), path)?;
        nono::create_file_with_protected_dacl(
            path,
            &broker_chain_file_entries(user_sid),
            MIRROR_CHAIN_FILE_APPEND_ACCESS,
        )
    }

    /// The `(head, next sequence)` to resume from (Phase 118 review CR-02).
    /// Fails CLOSED if the tail record cannot be parsed.
    ///
    /// Plan 126.1-77 (mirror of `resume_point`): the last record's
    /// `receipt.session_id` must be `session_id` (the writer's session id as
    /// given, before any filename fallback), so a segment of another session
    /// is never resumed. The error never echoes the file's contents.
    fn broker_resume_point(
        existing: &str,
        file_path: &std::path::Path,
        session_id: &str,
    ) -> NonoResult<([u8; 32], u64)> {
        match existing.lines().rev().find(|l| !l.trim().is_empty()) {
            Some(last_line) => {
                let last: BrokerReceiptRecordTail =
                    serde_json::from_str(last_line).map_err(|e| {
                        NonoError::Snapshot(format!(
                            "broker receipt sink: refusing to append to {} — its last record \
                             could not be parsed (truncated or corrupt): {e}",
                            file_path.display()
                        ))
                    })?;
                if last.receipt.session_id != session_id {
                    return Err(NonoError::Snapshot(format!(
                        "broker receipt sink: refusing to resume {}: its last record does not \
                         name this session",
                        file_path.display()
                    )));
                }
                Ok((*last.chain_head.as_bytes(), last.sequence.saturating_add(1)))
            }
            None => Ok(([0u8; 32], 0)),
        }
    }

    // ── Sink remedy mirror (Phase 126.1 plan 60, R5-B-WR-01 hint half) ──
    //
    // SOURCE OF TRUTH: `crates/nono-cli/src/receipt_sink.rs`
    // (`command_path_text`, `REMEDY_HEADER`, `REMEDY_TERMINATOR`,
    // `ancestor_commands`, `is_system_directory`, `sink_setup_block`,
    // `SinkHintCause`, `sink_hint_text`, `sink_error_hint`,
    // `descriptor_unreadable_error`, `broad_grant_error`). The broker prints
    // the CLI's remedy for the same cause. Checked from both sides: the CLI's
    // `broker_sink_rule_matches_cli` compares the named texts below with the
    // CLI's constants, and `broker_hint_matches_cli_texts` /
    // `broker_setup_block_matches_cli` compare this rendering with the CLI's
    // committed output (`sink_hint_texts.txt`, `sink_setup_block.txt`).

    /// Mirror of `REMEDY_HEADER`.
    const MIRROR_REMEDY_HEADER: &str = "Run from an ELEVATED PowerShell, one line at a time:";

    /// Mirror of `REMEDY_TERMINATOR`: the prose line that ends every printed
    /// block, so whatever is appended to the rendered error lands on prose.
    const MIRROR_REMEDY_TERMINATOR: &str =
        "End of the elevated commands; nothing on or after this line is a command. Re-run nono \
         once every line above has completed.";

    /// Mirror of `ANCESTOR_USERS_CREATE_ICACLS`.
    const MIRROR_ANCESTOR_USERS_CREATE_ICACLS: &str = "(CI)(WD,AD)";

    /// Mirror of `SINK_HINT_POINTER`.
    const MIRROR_SINK_HINT_POINTER: &str = " See proj/AGENT-KEY-SESSION-CONTRACT.md section 6.4 \
         'Receipt sink'. An administrator can bring it to the hardened shape, without moving, \
         rewriting or deleting any existing record, by running the commands below in an elevated \
         PowerShell.";

    /// Mirror of `SINK_HINT_NO_COMMANDS`.
    const MIRROR_SINK_HINT_NO_COMMANDS: &str = " No commands are printed: the sink path holds a \
         character that cannot be quoted safely; provision the shape from section 6.4 by hand.";

    /// Mirror of `is_unsafe_command_char`.
    fn mirror_is_unsafe_command_char(c: char) -> bool {
        matches!(
            c,
            '\'' | '\u{2018}' | '\u{2019}' | '\u{201A}' | '\u{201B}' | '[' | ']'
        ) || c.is_control()
    }

    /// Mirror of `command_path_text`: `path` as text to place inside
    /// PowerShell single quotes (the `\\?\` prefix dropped for display only).
    fn mirror_command_path_text(path: &std::path::Path) -> NonoResult<String> {
        let raw = path.to_str().ok_or_else(|| {
            NonoError::Snapshot("broker receipt sink: the path is not valid Unicode".to_string())
        })?;
        let shown = if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
            format!(r"\\{unc}")
        } else if let Some(local) = raw.strip_prefix(r"\\?\") {
            local.to_string()
        } else {
            raw.to_string()
        };
        if shown.is_empty() || shown.chars().any(mirror_is_unsafe_command_char) {
            return Err(NonoError::Snapshot(format!(
                "broker receipt sink: the path {shown:?} holds a quote, bracket or control \
                 character; refusing to render commands for it"
            )));
        }
        Ok(shown)
    }

    /// Mirror of `render_command_block`: the header, one command per line,
    /// then the terminator.
    fn mirror_render_command_block(commands: &[String]) -> String {
        let mut block = String::from(MIRROR_REMEDY_HEADER);
        for command in commands {
            block.push('\n');
            block.push_str(command);
        }
        block.push('\n');
        block.push_str(MIRROR_REMEDY_TERMINATOR);
        block
    }

    /// Mirror of `ancestor_commands`: `/reset` second, so an explicit ACE
    /// for any other principal is removed (plan 126.1-79, R6-B-WR-04).
    fn mirror_ancestor_commands(a: &str) -> Vec<String> {
        vec![
            format!("takeown /F '{a}' /A"),
            format!("icacls '{a}' /reset"),
            format!(
                "icacls '{a}' /inheritance:r /grant:r \"*S-1-5-18:(OI)(CI)F\" \
                 \"*S-1-5-32-544:(OI)(CI)F\" \"*S-1-5-32-545:(OI)(CI)RX\""
            ),
            format!("icacls '{a}' /grant \"*S-1-5-32-545:{MIRROR_ANCESTOR_USERS_CREATE_ICACLS}\""),
        ]
    }

    /// Mirror of `is_system_directory`: a volume root or a direct child of
    /// one.
    fn mirror_is_system_directory(dir: &std::path::Path) -> bool {
        dir.components().count() <= 3
    }

    /// Mirror of `link_check_command`.
    fn mirror_link_check_command(p: &str) -> String {
        [
            "Get-Item -LiteralPath '",
            p,
            "' -Force -ErrorAction SilentlyContinue | Where-Object { $_.Attributes -match \
             'ReparsePoint' \x7d | ForEach-Object { throw ('stop: ' + $_.FullName + ' is a link \
             or reparse point; run none of the remaining lines') \x7d",
        ]
        .concat()
    }

    /// Mirror of `SinkSetupBlock`: notes (prose), then the commands in the
    /// order they must run (`preflight`, `parent`, `sink`).
    #[derive(Debug, Clone, PartialEq, Eq)]
    struct BrokerSinkSetupBlock {
        notes: Vec<String>,
        preflight: Vec<String>,
        parent: Vec<String>,
        sink: Vec<String>,
    }

    impl BrokerSinkSetupBlock {
        /// Every command, in the order they must run.
        fn commands(&self) -> Vec<String> {
            self.preflight
                .iter()
                .chain(&self.parent)
                .chain(&self.sink)
                .cloned()
                .collect()
        }
    }

    /// Mirror of `sink_setup_block` (plan 126.1-58): link checks, create,
    /// freeze, listing, the parent lines (unless a system directory), the
    /// four sink lines.
    fn broker_sink_setup_block(sink: &std::path::Path) -> NonoResult<BrokerSinkSetupBlock> {
        let shown = mirror_command_path_text(sink)?;
        let p = shown.as_str();
        let parent = sink.parent().filter(|d| !mirror_is_system_directory(d));
        let parent_text = parent.map(mirror_command_path_text).transpose()?;

        let mut notes = vec![
            "If a line stops with an error, run none of the remaining lines; inspect the path it \
             names first."
                .to_string(),
            "Existing records are frozen first (their inherited access is copied to explicit \
             access), so no record is moved, rewritten or deleted and none changes effective \
             access; hard-linked records are frozen too, and freezing one also freezes the same \
             file under its other names, wherever they are (a DACL belongs to the file, not the \
             name); only reparse-point children (junctions, symbolic links) are skipped and \
             listed, never frozen."
                .to_string(),
            "These commands cannot revoke a handle another user opened on the sink or a record \
             before they ran; end those sessions before relying on the hardened shape."
                .to_string(),
            "A sink an administrator did not create may instead be replaced by a fresh one: \
             rename it (the old one keeps its records under the new name) and let nono create \
             the new sink hardened. That is the operator's choice; the commands below harden it \
             in place."
                .to_string(),
        ];
        let mut preflight = Vec::new();
        match (&parent_text, sink.parent()) {
            (Some(pt), _) => preflight.push(mirror_link_check_command(pt)),
            (None, Some(sys)) => notes.push(format!(
                "The sink's parent {} is a system directory (a volume root or a direct child of \
                 one); nono prints no ownership or ACL change for it.",
                sys.display()
            )),
            (None, None) => {}
        }
        preflight.push(mirror_link_check_command(p));
        preflight.push(format!(
            "New-Item -ItemType Directory -Force -Path '{p}' | Out-Null"
        ));
        preflight.push(
            [
                "Get-ChildItem -LiteralPath '",
                p,
                "' -Force | Where-Object { -not ($_.Attributes -match 'ReparsePoint') \x7d | \
                 ForEach-Object { icacls $_.FullName /inheritance:d /Q \x7d",
            ]
            .concat(),
        );
        preflight.push(
            [
                "Get-ChildItem -LiteralPath '",
                p,
                "' -Force | Where-Object { $_.Attributes -match 'ReparsePoint' \x7d | \
                 ForEach-Object { 'skipped link (not frozen): ' + $_.FullName \x7d",
            ]
            .concat(),
        );
        Ok(BrokerSinkSetupBlock {
            notes,
            preflight,
            parent: parent_text
                .as_deref()
                .map_or_else(Vec::new, mirror_ancestor_commands),
            sink: vec![
                format!("takeown /F '{p}' /A"),
                format!("icacls '{p}' /reset"),
                format!(
                    "icacls '{p}' /inheritance:r /grant:r \"*S-1-5-18:(OI)(CI)(F)\" \
                     \"*S-1-5-32-544:(OI)(CI)(F)\" \"*S-1-5-32-545:(RD,X,RA,REA,RC,S,WD,AD)\""
                ),
                format!("icacls '{p}' /setintegritylevel M"),
            ],
        })
    }

    /// Mirror of `SinkHintCause`: why a sink hint is printed.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum BrokerSinkHintCause {
        /// A missing sink (or its parent) could not be created.
        CreateFailed,
        /// The sink could not be held, or its descriptor or label could not
        /// be READ.
        DescriptorUnreadable,
        /// A Legacy sink whose DENY ACE or label this account could not
        /// write.
        LegacyGuardFailed,
        /// A Legacy sink with a broad grant.
        BroadGrant,
        /// A Legacy sink the guard does not write (plan 126.1-75): the
        /// receipt IS written, with this warning and the remedy.
        LegacyUnguarded,
    }

    impl BrokerSinkHintCause {
        /// Mirror of `SinkHintCause::first_sentence`.
        fn first_sentence(self, shown: &str) -> String {
            self.first_sentence_with(shown, None)
        }

        /// Mirror of `SinkHintCause::first_sentence_with` (plan 126.1-75).
        fn first_sentence_with(self, shown: &str, reason: Option<&BrokerLegacyReason>) -> String {
            match self {
                Self::CreateFailed => {
                    format!("the receipt sink {shown} could not be created in the hardened shape.")
                }
                Self::DescriptorUnreadable => format!(
                    "the receipt sink {shown} could not be read: it could not be held, or its \
                     security descriptor or label could not be read, so it cannot be classified."
                ),
                Self::LegacyGuardFailed => format!(
                    "the receipt sink {shown} is not in the hardened shape, and this account \
                     cannot guard it."
                ),
                Self::BroadGrant => format!(
                    "any local user can re-ACL or delete records on this sink; nono does not \
                     write there. The receipt sink {shown} {MIRROR_BROAD_GRANT_REFUSAL}."
                ),
                Self::LegacyUnguarded => {
                    let why = reason.map(|r| format!(" ({r})")).unwrap_or_default();
                    format!(
                        "the receipt sink {shown} is not in the hardened shape{why}; \
                         {MIRROR_LEGACY_UNGUARDED_CONSEQUENCE}"
                    )
                }
            }
        }

        /// Mirror of `SinkHintCause::broad_ancestor_first_sentence` (plan
        /// 126.1-73): the BroadGrant cause's ancestor form.
        fn broad_ancestor_first_sentence(shown: &str, ancestor: &str) -> String {
            format!(
                "any local user can re-ACL or delete records on this sink; nono does not write \
                 there. An ancestor of the receipt sink {shown}, {ancestor}, \
                 {MIRROR_BROAD_GRANT_ANCESTOR_REFUSAL}."
            )
        }
    }

    /// Mirror of `sink_hint_text`: the cause's first sentence, the pointer,
    /// the prose notes, the header, one command per line, then the
    /// terminator. Never a per-user grant, never the user profile.
    fn broker_sink_hint_text(sink: &std::path::Path, cause: BrokerSinkHintCause) -> String {
        broker_render_sink_hint(
            sink,
            cause.first_sentence(&sink.display().to_string()),
            None,
        )
    }

    /// Mirror of `LEGACY_UNGUARDED_CONSEQUENCE` (plan 126.1-75).
    const MIRROR_LEGACY_UNGUARDED_CONSEQUENCE: &str = "receipts are still written to it, but \
         whoever owns the sink or controls an ancestor of it can rename or delete them, and the \
         sink was judged to deny every confined child only when nono read it: its owner can add \
         an access entry afterwards, and no per-session deny entry is written to override it.";

    /// Mirror of `legacy_unguarded_hint_text` (plan 126.1-75).
    fn broker_legacy_unguarded_hint_text(
        sink: &std::path::Path,
        reason: &BrokerLegacyReason,
    ) -> String {
        broker_render_sink_hint(
            sink,
            BrokerSinkHintCause::LegacyUnguarded
                .first_sentence_with(&sink.display().to_string(), Some(reason)),
            None,
        )
    }

    /// Mirror of `broad_ancestor_hint_text` (plan 126.1-73): the ancestor
    /// first sentence, then, when the ancestor is not the sink's parent
    /// (compared by component), the above-the-parent note; the commands are
    /// the unchanged setup block.
    fn broker_broad_ancestor_hint_text(
        sink: &std::path::Path,
        ancestor: &std::path::Path,
    ) -> String {
        let shown_ancestor = ancestor.display().to_string();
        let first = BrokerSinkHintCause::broad_ancestor_first_sentence(
            &sink.display().to_string(),
            &shown_ancestor,
        );
        let is_parent = sink
            .parent()
            .is_some_and(|parent| mirror_same_path_by_component(parent, ancestor));
        let note =
            (!is_parent).then(|| format!("{shown_ancestor}{MIRROR_BROAD_GRANT_ABOVE_PARENT_NOTE}"));
        broker_render_sink_hint(sink, first, note.as_deref())
    }

    /// Mirror of `render_sink_hint`: `first`, the pointer, an optional extra
    /// prose line, the setup block's notes, then the block.
    fn broker_render_sink_hint(
        sink: &std::path::Path,
        first: String,
        extra_note: Option<&str>,
    ) -> String {
        let mut text = first;
        text.push_str(MIRROR_SINK_HINT_POINTER);
        if let Some(note) = extra_note {
            text.push('\n');
            text.push_str(note);
        }
        match broker_sink_setup_block(sink) {
            Ok(block) => {
                for note in &block.notes {
                    text.push('\n');
                    text.push_str(note);
                }
                text.push('\n');
                text.push_str(&mirror_render_command_block(&block.commands()));
            }
            Err(_) => text.push_str(MIRROR_SINK_HINT_NO_COMMANDS),
        }
        text
    }

    /// Mirror of `sink_error_hint`: a `LabelApplyFailed`/`DaclApplyFailed`
    /// re-raised as the SAME variant (path and code kept) with the
    /// sink-specific hint for `cause`, replacing the core's hint. Every other
    /// error passes through unchanged.
    fn broker_sink_error_hint(
        err: NonoError,
        sink: &std::path::Path,
        cause: BrokerSinkHintCause,
    ) -> NonoError {
        match err {
            NonoError::LabelApplyFailed { path, hresult, .. } => NonoError::LabelApplyFailed {
                path,
                hresult,
                hint: broker_sink_hint_text(sink, cause),
            },
            NonoError::DaclApplyFailed { path, hresult, .. } => NonoError::DaclApplyFailed {
                path,
                hresult,
                hint: broker_sink_hint_text(sink, cause),
            },
            other => other,
        }
    }

    /// Mirror of `broad_grant_error`: the broad-grant refusal with its
    /// remedy; `ancestor` names the ancestor carrying the broad grant (plan
    /// 126.1-73), `None` when it is on the sink itself.
    fn broker_broad_grant_error(
        sink: &std::path::Path,
        ancestor: Option<&std::path::Path>,
    ) -> NonoError {
        let hint = match ancestor {
            Some(ancestor) => broker_broad_ancestor_hint_text(sink, ancestor),
            None => broker_sink_hint_text(sink, BrokerSinkHintCause::BroadGrant),
        };
        NonoError::Snapshot(format!("broker receipt sink: {hint}"))
    }

    /// One error of each cause, built by the production mapping functions
    /// (mirror of `sink_cause_errors`), for the hint tests.
    #[cfg(test)]
    fn broker_sink_cause_errors(sink: &std::path::Path) -> Vec<(BrokerSinkHintCause, NonoError)> {
        let core_hint = "grant S-1-5-21-1:(OI)(CI)F on the path, or run nono from a working \
                         directory under your user profile (USERPROFILE)"
            .to_string();
        let mut errors = vec![
            (
                BrokerSinkHintCause::CreateFailed,
                broker_sink_error_hint(
                    NonoError::DaclApplyFailed {
                        path: sink.to_path_buf(),
                        hresult: 5,
                        hint: core_hint.clone(),
                    },
                    sink,
                    BrokerSinkHintCause::CreateFailed,
                ),
            ),
            (
                BrokerSinkHintCause::DescriptorUnreadable,
                broker_descriptor_unreadable_error(
                    NonoError::DaclApplyFailed {
                        path: sink.to_path_buf(),
                        hresult: 5,
                        hint: core_hint.clone(),
                    },
                    sink,
                ),
            ),
            (
                BrokerSinkHintCause::DescriptorUnreadable,
                broker_descriptor_unreadable_error(
                    NonoError::Io(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        "the sink is a reparse point",
                    )),
                    sink,
                ),
            ),
            (
                BrokerSinkHintCause::LegacyGuardFailed,
                broker_sink_error_hint(
                    NonoError::LabelApplyFailed {
                        path: sink.to_path_buf(),
                        hresult: 5,
                        hint: core_hint,
                    },
                    sink,
                    BrokerSinkHintCause::LegacyGuardFailed,
                ),
            ),
            (
                BrokerSinkHintCause::BroadGrant,
                broker_broad_grant_error(sink, None),
            ),
        ];
        // Plan 126.1-73: the ancestor form, for the parent and for an
        // ancestor above it.
        let mut ancestors = sink.ancestors().skip(1);
        for ancestor in [ancestors.next(), ancestors.next()].into_iter().flatten() {
            errors.push((
                BrokerSinkHintCause::BroadGrant,
                broker_broad_grant_error(sink, Some(ancestor)),
            ));
        }
        // Plan 126.1-75: the LegacyUnguarded warning text, carried as
        // `Snapshot`, for both of its reasons.
        let mut reasons = vec![BrokerLegacyReason::ForeignOwner];
        if let Some(parent) = sink.parent() {
            reasons.push(BrokerLegacyReason::UntrustedAncestor(parent.to_path_buf()));
        }
        for reason in &reasons {
            errors.push((
                BrokerSinkHintCause::LegacyUnguarded,
                NonoError::Snapshot(format!(
                    "broker receipt sink: {}",
                    broker_legacy_unguarded_hint_text(sink, reason)
                )),
            ));
        }
        errors
    }

    /// Mirror of `receipt_sink.rs::ensure_sink_guarded` (plans 46 and
    /// 126.1-57):
    ///
    /// - **Missing:** [`broker_create_missing_sink`] creates the parent, then
    ///   the sink ATOMICALLY in the hardened shape (the creating user never
    ///   holds WRITE_DAC, WRITE_OWNER, DELETE or FILE_DELETE_CHILD on it). A
    ///   concurrent creator winning the race is classified, never adopted.
    /// - **Hardened:** NO descriptor write at all (no DENY ACE, no label).
    /// - **Legacy:** a broad grant ([`broker_refuse_broad_grant`]) is refused
    ///   with no write; otherwise the once-per-path `nono_security` warning
    ///   ([`broker_warn_legacy_sink_once`]), then D-08's both-not-either
    ///   guard: the DENY ACE and, unconditionally, the MEDIUM `NO_WRITE_UP`
    ///   mandatory label ([`MIRROR_LEGACY_SINK_LABEL_MASK`], plan 126.1-74,
    ///   R6-B-CR-01; it replaces the phase-118 Low label, which admitted the
    ///   PTY arm's Low-IL child as a creator). The labels are read back
    ///   through the held sink handle; the guard is `Err` unless a label is
    ///   present and every label passes [`mirror_labels_hardened`]. Mask
    ///   values mirror `receipt_sink.rs` exactly. Idempotent.
    /// - **Legacy, but no write adds anything (plan 126.1-75, R6-B-WR-01):**
    ///   when [`broker_legacy_guard_action`] says `Unguarded` (ForeignOwner or
    ///   UntrustedAncestor with passing labels), no descriptor write at all,
    ///   not even the package SID's DENY ACE; `Ok`, and the receipt is
    ///   written.
    ///
    /// **Writes against the object decided on (plan 126.1-60, mirror of plan
    /// 126.1-57).** The sink and its parent are opened with
    /// [`nono::open_directory_holding`] and the verdict is read through those
    /// handles ([`BrokerHeldVerdict`]); the holds live to the end of this
    /// function, so the DENY ACE and label writes land, on the held long-form
    /// path, on the classified object.
    ///
    /// # Errors
    ///
    /// Returns `Err` if the directory cannot be created, exists but is not a
    /// directory (or is a reparse point anywhere in its chain), has an
    /// unreadable descriptor or label, is Legacy with a broad grant, or
    /// (legacy shape) a DENY ACE or the mandatory label cannot be applied, or
    /// the label does not read back as Medium `NO_WRITE_UP`.
    fn ensure_broker_receipt_sink_guarded(
        dir: &std::path::Path,
        package_sid: Option<&str>,
    ) -> NonoResult<()> {
        use windows_sys::Win32::Storage::FileSystem::{
            DELETE, FILE_EXECUTE, FILE_GENERIC_READ, FILE_GENERIC_WRITE,
        };
        const DENY_MASK: u32 = FILE_GENERIC_READ | FILE_GENERIC_WRITE | FILE_EXECUTE | DELETE;

        // The existence check only decides whether to create; it is not a
        // trust decision (the holding open below refuses a non-directory).
        match std::fs::symlink_metadata(dir) {
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => broker_create_missing_sink(dir)?,
            Err(e) => {
                return Err(NonoError::Snapshot(format!(
                    "broker receipt sink: cannot inspect sink directory {}: {e}",
                    dir.display()
                )))
            }
        }

        // The holds (sink and parent) live until this function returns.
        let held = broker_held_sink_verdict(dir)?;
        if held.verdict.0 == BrokerSinkShape::Hardened {
            return Ok(());
        }
        broker_refuse_broad_grant(&held)?;
        let sink = held.held.path();
        broker_warn_legacy_sink_once(sink, &held.verdict.1);

        // Plan 126.1-75 (R6-B-WR-01, mirror): on a ForeignOwner or
        // UntrustedAncestor sink whose labels pass, no descriptor write.
        match broker_legacy_guard_action(&held.verdict.1, &held.labels) {
            BrokerLegacyGuardAction::Unguarded => {
                broker_warn_legacy_unguarded_once(sink, &held.verdict.1);
                drop(held);
                return Ok(());
            }
            BrokerLegacyGuardAction::Guard => {}
        }
        #[cfg(test)]
        broker_sink_test_hooks::run_held(sink);

        if let Some(sid) = package_sid {
            nono::deny_sid_on_path(sink, sid, DENY_MASK).map_err(|e| {
                broker_sink_error_hint(e, dir, BrokerSinkHintCause::LegacyGuardFailed)
            })?;
        }
        // Plan 126.1-74 (R6-B-CR-01): the Medium NO_WRITE_UP label, which
        // replaces any Low label already on the sink. TEST-ONLY seam: a test
        // can skip the write to prove the read-back fails closed.
        #[cfg(test)]
        let skip_label_write = broker_sink_test_hooks::take_skip_label();
        #[cfg(not(test))]
        let skip_label_write = false;
        if !skip_label_write {
            nono::try_set_mandatory_label_at(
                sink,
                nono::MandatoryLevel::Medium,
                MIRROR_LEGACY_SINK_LABEL_MASK,
            )
            .map_err(|e| broker_sink_error_hint(e, dir, BrokerSinkHintCause::LegacyGuardFailed))?;
        }
        // Read the labels back through the HELD sink handle: Ok only when a
        // label is present and every label passes the one label rule.
        let labels = held
            .held
            .labels()
            .map_err(|e| broker_sink_error_hint(e, dir, BrokerSinkHintCause::LegacyGuardFailed))?;
        if labels.is_empty() || !mirror_labels_hardened(&labels) {
            return Err(broker_legacy_label_read_back_error(dir, &labels));
        }

        drop(held);
        Ok(())
    }

    /// Mirror of `LegacyGuardAction` (plan 126.1-75).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum BrokerLegacyGuardAction {
        /// The phase-118 guard (DENY ACE, Medium `NO_WRITE_UP` label, read
        /// back).
        Guard,
        /// No descriptor write; the receipt is written with the
        /// LegacyUnguarded warning.
        Unguarded,
    }

    /// Mirror of `legacy_guard_action` (plan 126.1-75, R6-B-WR-01):
    /// `Unguarded` exactly when the reason is ForeignOwner or
    /// UntrustedAncestor AND every label passes [`mirror_labels_hardened`].
    /// Pinned by the `guard` rows of the CLI's `sink_rule_rows.txt`. No
    /// wildcard: a new reason fails to compile until it is classified.
    fn broker_legacy_guard_action(
        reason: &BrokerLegacyReason,
        labels: &[nono::MandatoryLabelAce],
    ) -> BrokerLegacyGuardAction {
        match reason {
            BrokerLegacyReason::ForeignOwner | BrokerLegacyReason::UntrustedAncestor(_) => {
                if mirror_labels_hardened(labels) {
                    BrokerLegacyGuardAction::Unguarded
                } else {
                    BrokerLegacyGuardAction::Guard
                }
            }
            BrokerLegacyReason::None
            | BrokerLegacyReason::Descriptor
            | BrokerLegacyReason::Label => BrokerLegacyGuardAction::Guard,
        }
    }

    /// Mirror of `legacy_label_read_back_error` (plan 126.1-74): the label
    /// written did not read back as Medium `NO_WRITE_UP`.
    fn broker_legacy_label_read_back_error(
        dir: &std::path::Path,
        labels: &[nono::MandatoryLabelAce],
    ) -> NonoError {
        let read: Vec<String> = labels
            .iter()
            .map(|ace| {
                format!(
                    "rid=0x{:x} mask=0x{:x} flags=0x{:x}",
                    ace.rid, ace.mask, ace.flags
                )
            })
            .collect();
        NonoError::Snapshot(format!(
            "broker receipt sink: {}\nthe label did not read back as Medium NO_WRITE_UP (read \
             [{}]).",
            broker_sink_hint_text(dir, BrokerSinkHintCause::LegacyGuardFailed),
            read.join(", ")
        ))
    }

    /// TEST-ONLY hooks into the guard flow (mirror of the CLI's
    /// `sink_race_hook`): `race` runs between a missing sink's parent create
    /// and its hardened create, so a test can plant a concurrent creator's
    /// directory there; `held` runs inside the Legacy guard while the sink
    /// and its parent are held, before the DENY ACE and label writes, so a
    /// test can prove the holds. Thread-local; compiled only under
    /// `cfg(test)`.
    #[cfg(test)]
    mod broker_sink_test_hooks {
        use std::cell::RefCell;
        use std::path::Path;

        type Hook = Box<dyn FnOnce(&Path)>;

        thread_local! {
            static RACE: RefCell<Option<Hook>> = const { RefCell::new(None) };
            static HELD: RefCell<Option<Hook>> = const { RefCell::new(None) };
            static SKIP_LABEL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
            static FOREIGN_OWNER: RefCell<Option<std::path::PathBuf>> = const { RefCell::new(None) };
        }

        /// True when `dir` (the long-form sink path) is forced to
        /// `Legacy(ForeignOwner)` on this thread (plan 126.1-75), by
        /// component.
        pub(super) fn forces_foreign_owner(dir: &Path) -> bool {
            FOREIGN_OWNER.with(|f| f.borrow().as_deref().is_some_and(|forced| forced == dir))
        }

        /// RAII: every verdict read of `sink` on this thread is
        /// `Legacy(ForeignOwner)` while this lives (plan 126.1-75).
        pub(super) struct ForceForeignOwner;

        impl ForceForeignOwner {
            pub(super) fn sink(sink: &Path) -> Self {
                FOREIGN_OWNER.with(|f| *f.borrow_mut() = Some(sink.to_path_buf()));
                Self
            }
        }

        impl Drop for ForceForeignOwner {
            fn drop(&mut self) {
                FOREIGN_OWNER.with(|f| *f.borrow_mut() = None);
            }
        }

        /// Skip the label write of the next Legacy guard on this thread
        /// (plan 126.1-74: proves the read-back fails closed).
        pub(super) fn skip_next_label() {
            SKIP_LABEL.with(|s| s.set(true));
        }

        /// Read (and clear) the label-skip flag.
        pub(super) fn take_skip_label() -> bool {
            SKIP_LABEL.with(|s| s.replace(false))
        }

        /// Install `hook` for the next missing-sink create on this thread.
        pub(super) fn set_race(hook: impl FnOnce(&Path) + 'static) {
            RACE.with(|h| *h.borrow_mut() = Some(Box::new(hook)));
        }

        /// Run (and clear) the installed race hook, if any.
        pub(super) fn run_race(dir: &Path) {
            if let Some(hook) = RACE.with(|h| h.borrow_mut().take()) {
                hook(dir);
            }
        }

        /// Install `hook` for the next Legacy guard on this thread.
        pub(super) fn set_held(hook: impl FnOnce(&Path) + 'static) {
            HELD.with(|h| *h.borrow_mut() = Some(Box::new(hook)));
        }

        /// Run (and clear) the installed held hook, if any.
        pub(super) fn run_held(dir: &Path) {
            if let Some(hook) = HELD.with(|h| h.borrow_mut().take()) {
                hook(dir);
            }
        }
    }

    /// Mirror of `create_missing_sink` (plan 126.1-57): `create_dir_all` the
    /// parent, then create the sink ATOMICALLY in the hardened shape. A
    /// concurrent creator that wins the race (`ERROR_ALREADY_EXISTS`) is not
    /// adopted: the caller classifies whatever is there with the full
    /// verdict.
    ///
    /// **The parent is held no-follow before the create (mirror of plan
    /// 126.1-74, R6-B-IN-04).** After `create_dir_all`, the parent is brought
    /// to long form, opened with [`nono::open_directory_holding`] (a reparse
    /// point is refused), and its final path must equal the long-form parent
    /// by component, so a junction at the parent or above it is refused
    /// before the sink is created through it. The parent stays held across
    /// the create. The ancestors' ACLs are judged afterwards by the verdict's
    /// walk, unchanged.
    ///
    /// # Errors
    ///
    /// `Err` when the parent or the sink cannot be created (other than
    /// `ERROR_ALREADY_EXISTS`), or when the parent is a link or resolves
    /// elsewhere.
    fn broker_create_missing_sink(dir: &std::path::Path) -> NonoResult<()> {
        let (parent, name) = match (dir.parent(), dir.file_name()) {
            (Some(parent), Some(name)) => (parent, name),
            _ => {
                return Err(NonoError::Snapshot(format!(
                    "broker receipt sink: the sink path {} has no parent directory or no final \
                     name: {}",
                    dir.display(),
                    broker_sink_hint_text(dir, BrokerSinkHintCause::CreateFailed)
                )))
            }
        };
        std::fs::create_dir_all(parent).map_err(|e| {
            NonoError::Snapshot(format!(
                "broker receipt sink: failed to create the sink's parent directory {} ({e}): {}",
                parent.display(),
                broker_sink_hint_text(dir, BrokerSinkHintCause::CreateFailed)
            ))
        })?;
        let parent_link_error = |detail: String| {
            NonoError::Snapshot(format!(
                "broker receipt sink: the sink's parent is a link or resolves elsewhere \
                 ({detail}): {}",
                broker_sink_hint_text(dir, BrokerSinkHintCause::CreateFailed)
            ))
        };
        if !parent.is_absolute() {
            return Err(parent_link_error(format!(
                "the sink parent {} is not absolute",
                parent.display()
            )));
        }
        let long_parent =
            nono::long_path_name(parent).map_err(|e| parent_link_error(e.to_string()))?;
        let held_parent = nono::open_directory_holding(&long_parent)
            .map_err(|e| parent_link_error(e.to_string()))?;
        let final_parent = nono::final_path_of_handle(&held_parent).map_err(|e| {
            parent_link_error(format!(
                "reading the final path of {}: {e}",
                long_parent.display()
            ))
        })?;
        if !mirror_same_path_by_component(&final_parent, &long_parent) {
            return Err(parent_link_error(format!(
                "{} opens as {}",
                long_parent.display(),
                final_parent.display()
            )));
        }
        let sink = long_parent.join(name);
        #[cfg(test)]
        broker_sink_test_hooks::run_race(dir);
        let created =
            match nono::create_dir_with_protected_dacl(&sink, &broker_hardened_sink_entries()) {
                Ok(()) => Ok(()),
                // A concurrent creator won the race: the caller classifies it.
                Err(NonoError::DaclApplyFailed { hresult, .. })
                    if hresult == ERROR_ALREADY_EXISTS =>
                {
                    Ok(())
                }
                Err(e) => Err(broker_sink_error_hint(
                    e,
                    dir,
                    BrokerSinkHintCause::CreateFailed,
                )),
            };
        drop(held_parent);
        created
    }

    /// Mirror of `held_sink_verdict`: the holding verdict as the guard and
    /// the writer use it. Every READ failure (an `Io` error: a reparse point,
    /// a non-directory, a path that resolves elsewhere; or a descriptor/label
    /// read the core reports as `DaclApplyFailed`/`LabelApplyFailed`) is
    /// re-raised as `Snapshot` naming the sink.
    fn broker_held_sink_verdict(dir: &std::path::Path) -> NonoResult<BrokerHeldVerdict> {
        broker_sink_verdict_held(dir).map_err(|e| broker_descriptor_unreadable_error(e, dir))
    }

    /// Mirror of `held_sink_verdict_unhinted`, for the revoke (which only
    /// logs): a read failure becomes a one-line `Snapshot` naming the sink.
    fn broker_held_sink_verdict_unhinted(dir: &std::path::Path) -> NonoResult<BrokerHeldVerdict> {
        broker_sink_verdict_held(dir).map_err(|e| match broker_verdict_read_detail(&e) {
            Some(detail) => NonoError::Snapshot(format!(
                "broker receipt sink: cannot hold and classify the sink {} ({detail})",
                dir.display()
            )),
            None => e,
        })
    }

    /// Mirror of `verdict_read_detail`: the one-line detail of a verdict READ
    /// failure, never worded as an "apply" failure. `None` for any other
    /// error.
    fn broker_verdict_read_detail(err: &NonoError) -> Option<String> {
        match err {
            NonoError::Io(io) => Some(io.to_string()),
            NonoError::LabelApplyFailed { hresult, .. }
            | NonoError::DaclApplyFailed { hresult, .. } => Some(format!(
                "a security descriptor read failed with OS error 0x{hresult:08X}"
            )),
            _ => None,
        }
    }

    /// Mirror of `descriptor_unreadable_error`: a verdict read failure as
    /// `Snapshot`, with the DescriptorUnreadable hint (a read is never
    /// reported as "apply").
    fn broker_descriptor_unreadable_error(err: NonoError, dir: &std::path::Path) -> NonoError {
        match broker_verdict_read_detail(&err) {
            Some(detail) => NonoError::Snapshot(format!(
                "broker receipt sink: cannot hold and classify the sink ({detail}): {}",
                broker_sink_hint_text(dir, BrokerSinkHintCause::DescriptorUnreadable)
            )),
            None => err,
        }
    }

    /// Mirror of `refuse_broad_grant`: a Legacy sink on which a broad
    /// principal holds a right in [`MIRROR_REACL_OR_DELETE_CLASS`]
    /// ([`broker_broad_principal_can_reacl_or_delete`]) is refused, with no
    /// write, with the BroadGrant remedy.
    fn broker_refuse_broad_grant(held: &BrokerHeldVerdict) -> NonoResult<()> {
        if held.verdict.0 != BrokerSinkShape::Legacy {
            return Ok(());
        }
        if broker_broad_principal_can_reacl_or_delete(&held.sddl) {
            return Err(broker_broad_grant_error(held.held.path(), None));
        }
        // Plan 126.1-73 (R6-B-IN-02): a broad grant on any walked ancestor.
        if let Some(ancestor) = &held.broad_ancestor {
            return Err(broker_broad_grant_error(held.held.path(), Some(ancestor)));
        }
        Ok(())
    }

    /// Mirror of `BROAD_GRANT_REFUSAL`: the fixed refusal text of the
    /// broad-grant rule (no SID, no contents).
    const MIRROR_BROAD_GRANT_REFUSAL: &str = "grants Everyone, Authenticated Users, Users or \
         Interactive a right to re-ACL, re-own, rename or delete it (a broad grant); refusing to \
         write receipts into it";

    /// Mirror of `BROAD_GRANT_ANCESTOR_REFUSAL` (plan 126.1-73).
    const MIRROR_BROAD_GRANT_ANCESTOR_REFUSAL: &str = "grants Everyone, Authenticated Users, \
         Users or Interactive a right to re-ACL, re-own, rename or delete it (a broad grant); \
         refusing to write receipts into the sink";

    /// Mirror of `BROAD_GRANT_ABOVE_PARENT_NOTE` (plan 126.1-73).
    const MIRROR_BROAD_GRANT_ABOVE_PARENT_NOTE: &str = " is above the sink's parent; the \
         commands below do not change it: restore its stock ACL first.";

    /// Mirror of `LEGACY_SINK_WARNING`: the Legacy-sink warning text.
    const MIRROR_LEGACY_SINK_WARNING: &str = "the receipt sink is in the legacy (pre-hardening) \
         shape; applying the phase-118 guard. An administrator can bring it to the hardened shape \
         with the setup commands";

    /// Mirror of `LEGACY_SINK_WARNED`: the process-global set of sink paths
    /// a Legacy warning was already emitted for, ONE `nono_security` warning
    /// per sink path per process.
    static BROKER_LEGACY_SINK_WARNED: std::sync::Mutex<std::collections::BTreeSet<PathBuf>> =
        std::sync::Mutex::new(std::collections::BTreeSet::new());

    /// Serializes the tests that reset [`BROKER_LEGACY_SINK_WARNED`], so a
    /// "warns once" test never depends on test order.
    #[cfg(test)]
    static BROKER_LEGACY_WARNING_SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// Clear [`BROKER_LEGACY_SINK_WARNED`]. The caller holds
    /// [`BROKER_LEGACY_WARNING_SERIAL`].
    #[cfg(test)]
    fn reset_broker_legacy_sink_warnings() {
        BROKER_LEGACY_SINK_WARNED
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
        BROKER_LEGACY_UNGUARDED_WARNED
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
    }

    /// Mirror of `LEGACY_UNGUARDED_WARNED` (plan 126.1-75).
    static BROKER_LEGACY_UNGUARDED_WARNED: std::sync::Mutex<std::collections::BTreeSet<PathBuf>> =
        std::sync::Mutex::new(std::collections::BTreeSet::new());

    /// Mirror of `LEGACY_UNGUARDED_WARNING` (plan 126.1-75).
    const MIRROR_LEGACY_UNGUARDED_WARNING: &str = "the receipt sink is not in the hardened shape \
         and the phase-118 guard adds nothing there; writing the receipt unguarded";

    /// Mirror of `warn_legacy_unguarded_once` (plan 126.1-75): the
    /// LegacyUnguarded warning, the hint as its LAST field, once per sink
    /// path per process.
    fn broker_warn_legacy_unguarded_once(dir: &std::path::Path, reason: &BrokerLegacyReason) {
        let first = BROKER_LEGACY_UNGUARDED_WARNED
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(dir.to_path_buf());
        if first {
            tracing::warn!(
                remedy = %broker_legacy_unguarded_hint_text(dir, reason),
                "broker receipt sink: {MIRROR_LEGACY_UNGUARDED_WARNING}"
            );
        }
    }

    /// Mirror of `warn_legacy_sink_once`: emit the Legacy-sink warning for
    /// `dir` unless it was already emitted for that path in this process. It
    /// names the sink and the fixed reason, never any contents.
    fn broker_warn_legacy_sink_once(dir: &std::path::Path, reason: &BrokerLegacyReason) {
        let first = BROKER_LEGACY_SINK_WARNED
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(dir.to_path_buf());
        if first {
            tracing::warn!(
                target: "nono_security",
                sink = %dir.display(),
                reason = %reason,
                "broker receipt sink: {MIRROR_LEGACY_SINK_WARNING}"
            );
        }
    }

    /// RAII guard that revokes THIS broker session's per-run AppContainer
    /// package SID's sink-directory DENY ACE when the session ends.
    ///
    /// # Why this exists — Phase 118 review CR-05, third producer
    ///
    /// [`ensure_broker_receipt_sink_guarded`] adds a DENY ACE for a
    /// caller-supplied package SID to the SHARED, PERMANENT sink directory on
    /// every receipt emission (see [`record_broker_receipt`], called at every
    /// `Ran`/`Refused` point in [`run`]). CR-05 was fixed on the CLI's two
    /// other receipt producers (`nono.exe`'s `exec_strategy_windows::launch`
    /// arm and `nono-agentd.exe`'s `agent_daemon::reap` arm — both via
    /// `crate::receipt_sink::SinkSidGuard` in `nono-cli`) but this crate was
    /// missed entirely: nothing here ever called
    /// [`nono::revoke_sid_on_path`], so every `--no-pty` (AppContainer) broker
    /// session's package SID DENY ACE accumulated on the shared sink's DACL
    /// forever, one per session, toward the Win32 `AclSize` (`u16`) ceiling —
    /// exactly the class of defect `SinkSidGuard`'s own doc describes, just on
    /// the one producer that never got the fix. This type is a small,
    /// hand-rolled mirror of `SinkSidGuard` (this crate is a separate binary
    /// with no dependency on `nono-cli`, so it cannot import that type
    /// directly — the same D-15 "small duplication, expected and acceptable"
    /// precedent this file's receipt-sink code already follows throughout).
    ///
    /// # Own-only, by construction
    ///
    /// The package SID this guard is ever constructed with is derived, once
    /// per launch, from the per-run AppContainer moniker
    /// `nono.session.<uuid>` (`args.app_container_name`,
    /// `nono::derive_app_container_sid`) — a fresh UUID per launch, so no two
    /// broker sessions ever share a SID. Revoking "this session's own SID" can
    /// therefore never touch an ACE a DIFFERENT, concurrent broker session (or
    /// the CLI's/daemon's own session SIDs on the very same shared directory)
    /// depends on. This guard never walks the sink's DACL looking for SIDs to
    /// clean up — it only ever revokes the one SID string it was constructed
    /// with, via [`nono::revoke_sid_on_path`]'s exact-SID `DeleteAce` walk.
    ///
    /// # Session lifetime, not call lifetime
    ///
    /// A single broker session can emit more than one receipt with the SAME
    /// package SID (the `Ran` record followed by a corrective `Refused`
    /// record on a failed `ResumeThread`, for example) — re-applying the
    /// identical DENY ACE is an idempotent no-op, not a duplicate. This guard
    /// is therefore constructed exactly ONCE per [`run`] call, as early as the
    /// package SID is known (immediately after it is derived, before the
    /// first possible [`record_broker_receipt`] call site), and held as a
    /// local for [`run`]'s entire remaining body — this broker process is
    /// itself the session's only owner (unlike the CLI/daemon producers, there
    /// is no longer-lived struct to move it into), so Rust drops it at every
    /// one of `run`'s return points, including its many early
    /// `return Err(...)` arms (the confined child never runs, or was already
    /// terminated, on every such path — reverting immediately there is
    /// correct).
    ///
    /// # Fail-secure, unconditional revoke
    ///
    /// [`nono::revoke_sid_on_path`] on a SID that was never actually applied
    /// (e.g. the legacy/PTY arm, which mints no AppContainer package SID at
    /// all, or a sink directory that could never be resolved/created/labeled)
    /// is a documented no-op: it walks the DACL, finds no matching ACE, and
    /// writes the unchanged DACL back successfully. This guard's `Drop` is
    /// therefore safe to run unconditionally.
    ///
    /// A revoke failure never panics and never fails the session: the
    /// session's outcome is already decided by the time `run` returns, so
    /// `Drop` only warns (D-04's "degrade visibly, never fatally" posture) — a
    /// stale DENY ACE is fail-secure on its own (it can only keep denying,
    /// never grant something it shouldn't).
    #[derive(Debug)]
    struct BrokerSinkSidGuard {
        dir: PathBuf,
        sid: String,
    }

    impl BrokerSinkSidGuard {
        /// Construct a guard that will revoke `sid`'s DENY ACE from `dir`
        /// when dropped. Does not itself apply anything —
        /// [`ensure_broker_receipt_sink_guarded`] remains the sole apply
        /// site; this is purely the missing revoke half CR-05 found absent
        /// on this, the third producer.
        fn new(dir: PathBuf, sid: String) -> Self {
            Self { dir, sid }
        }
    }

    impl Drop for BrokerSinkSidGuard {
        /// Plan 46: READ FIRST (mirror of `SinkSidGuard::drop`). Revoke only
        /// when the sink's DACL holds an ACE for this SID; on a hardened sink
        /// (where nothing is applied) this performs no DACL write. A read
        /// failure warns and skips the revoke: a stale DENY ACE is
        /// fail-secure.
        ///
        /// Plan 126.1-60 (mirror of plan 126.1-57): the sink and its parent
        /// are held ([`nono::open_directory_holding`]) and the DACL is read
        /// through the sink handle, so the revoke lands on the object that
        /// was read.
        fn drop(&mut self) {
            let read = broker_held_sink_verdict_unhinted(&self.dir).and_then(|held| {
                let has_ace = broker_sddl_has_ace_for(&held.sddl, held.held.path(), &self.sid)?;
                Ok((held, has_ace))
            });
            match read {
                Ok((_, false)) => {}
                Ok((held, true)) => {
                    // `held` keeps the sink and its parent held across the revoke.
                    if let Err(e) = nono::revoke_sid_on_path(held.held.path(), &self.sid) {
                        tracing::warn!(
                            dir = %self.dir.display(),
                            sid = %self.sid,
                            error = %e,
                            "broker: failed to revoke this session's sink DENY ACE on session \
                             end; it may remain on the sink directory's DACL (Phase 118 review \
                             CR-05, third producer)"
                        );
                    }
                }
                Err(e) => {
                    tracing::warn!(
                        dir = %self.dir.display(),
                        sid = %self.sid,
                        error = %e,
                        "broker: could not read the sink directory's DACL on session end, so \
                         this session's DENY ACE (if any) was not revoked (Phase 118 review CR-05)"
                    );
                }
            }
        }
    }

    /// One JSONL line's envelope: the receipt plus the chain-linkage fields
    /// a consumer needs to recompute-and-compare (`nono receipt verify`,
    /// D-10). Field names deliberately match `receipt_sink.rs`'s
    /// `ReceiptRecord` byte-for-byte, so Plan 118-09's command family can
    /// read either writer's output with one code path.
    #[derive(serde::Serialize)]
    struct BrokerReceiptRecord<'a> {
        sequence: u64,
        prev_head: Option<nono::undo::ContentHash>,
        leaf_hash: nono::undo::ContentHash,
        chain_head: nono::undo::ContentHash,
        receipt: &'a nono::EnforcementReceipt,
    }

    /// Phase 118 review CR-02: a READ-side, OWNED mirror of
    /// [`BrokerReceiptRecord`]'s chain-linkage fields, used ONLY to resume an
    /// existing segment's chain state in [`BrokerReceiptWriter::new`].
    /// `BrokerReceiptRecord` itself cannot derive `Deserialize` — its
    /// `receipt` field is a borrowed `&'a nono::EnforcementReceipt`, and
    /// deserialization needs owned data. `serde(deny_unknown_fields)` is
    /// deliberately NOT set: this struct only needs `sequence` and
    /// `chain_head` off the tail line, and ignoring the (larger) `receipt`
    /// field it does not declare is exactly what an ignore-unknown-fields
    /// deserialize is for.
    ///
    /// Plan 126.1-77: it also carries the receipt's `session_id` (and only
    /// that), so resume and the segment hold are bound to the session.
    #[derive(serde::Deserialize)]
    struct BrokerReceiptRecordTail {
        sequence: u64,
        chain_head: nono::undo::ContentHash,
        receipt: BrokerReceiptTailSession,
    }

    /// The one receipt field the tail is checked against.
    #[derive(serde::Deserialize)]
    struct BrokerReceiptTailSession {
        session_id: String,
    }

    /// `receipt.session_id` of the last non-blank line of a segment; `None`
    /// when there is no such line or it does not parse as a record (a torn
    /// tail).
    fn broker_last_record_session_id(content: &str) -> Option<String> {
        let last = content.lines().rev().find(|l| !l.trim().is_empty())?;
        serde_json::from_str::<BrokerReceiptRecordTail>(last)
            .ok()
            .map(|tail| tail.receipt.session_id)
    }

    /// Hand-rolled, single-writer, KEYLESS (D-25: no `key` field) chain
    /// state + JSONL append writer.
    ///
    /// Unlike `receipt_sink.rs`'s `ReceiptWriter`, this carries NO mutex:
    /// this binary's own receipt-write call site inside [`run`] is
    /// single-threaded by construction — one broker process handles exactly
    /// one launch, one suspended child, one gate decision, and every
    /// `write_receipt` call happens sequentially on `run`'s own call stack,
    /// never from a second concurrent caller — so the WR-21 "hold the mutex
    /// across the full build+advance+write sequence" discipline degenerates
    /// to plain sequential code with nothing to race.
    #[derive(Debug)]
    struct BrokerReceiptWriter {
        head: [u8; 32],
        sequence: u64,
        file_path: PathBuf,
        /// The sink and its parent, held for the writer's whole life (plan
        /// 126.1-60, mirror of `ReceiptWriter::_held`): opened in
        /// [`BrokerReceiptWriter::new`] before any read or create, so the
        /// chain-file create or resume and every append land in the sink
        /// that was classified.
        _held: BrokerHeldSink,
    }

    impl BrokerReceiptWriter {
        /// Opens (creating if absent) `<sink_dir>/<session_id>.broker.jsonl`
        /// in append mode once, to fail fast if the sink is unwritable.
        ///
        /// # Phase 118 review CR-02: RESUME the existing chain, never assume genesis
        ///
        /// Mirrors `receipt_sink.rs`'s `ReceiptWriter::new` fix exactly (see
        /// that function's doc for the full rationale): reads the segment's
        /// LAST record, if any, before opening for append, and resumes from
        /// its `sequence + 1` / `chain_head` rather than unconditionally
        /// starting at `sequence: 0` — which every prior call site (this
        /// writer is reconstructed fresh per emission) made the SECOND record
        /// on any segment. Fails CLOSED if an existing tail cannot be parsed.
        ///
        /// # Errors
        ///
        /// Returns `Err` if an existing segment cannot be read for a reason
        /// other than "does not exist yet", if an existing segment's last
        /// record cannot be parsed, or if the sink file cannot be
        /// created/opened.
        fn new(session_id: &str, sink_dir: &std::path::Path) -> NonoResult<Self> {
            // D-05/CLAUDE.md path-security: never trust a wire-derived
            // string directly in a filename. `NONO_SESSION_ID` is
            // "audit-correlation only; accept empty" per the house
            // convention `nono::supervisor::aipc_sdk` documents for this
            // exact env var name — an unsafe/absent value here degrades to
            // a fixed, safe name rather than failing the whole receipt
            // write closed.
            let safe_id = if session_id.is_empty()
                || !session_id
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
            {
                "unknown-session"
            } else {
                session_id
            };
            // Plan 126.1-60 (mirror of plan 126.1-57): hold the sink and its
            // parent BEFORE any read or create, re-read the verdict through
            // the held sink, and refuse the broad-grant shape the guard
            // refuses (a sink swapped between the guard and this writer is
            // classified again).
            let held = broker_held_sink_verdict(sink_dir)?;
            broker_refuse_broad_grant(&held)?;
            let held = held.held;
            let file_path = held.path().join(format!("{safe_id}.broker.jsonl"));

            // Plan 46 (R4-B-CR-01): a new segment is created ATOMICALLY with
            // its own protected DACL (the CLI's chain-file entries); an
            // existing one is shape-checked through the handle its tail is
            // read from, and any other shape is refused, never resumed.
            let user_sid = nono::current_user_sid_string()?;
            let (head, sequence) = match broker_read_existing_segment(&file_path, &user_sid)? {
                Some(existing) => broker_resume_point(&existing, &file_path, session_id)?,
                None => match broker_create_chain_file(&file_path, &user_sid) {
                    Ok(_file) => ([0u8; 32], 0),
                    Err(NonoError::DaclApplyFailed { hresult, .. })
                        if hresult == ERROR_FILE_EXISTS || hresult == ERROR_ALREADY_EXISTS =>
                    {
                        match broker_read_existing_segment(&file_path, &user_sid)? {
                            Some(existing) => {
                                broker_resume_point(&existing, &file_path, session_id)?
                            }
                            None => {
                                return Err(NonoError::Snapshot(format!(
                                    "broker receipt sink: sink file {} vanished while being \
                                     created",
                                    file_path.display()
                                )))
                            }
                        }
                    }
                    Err(e) => return Err(broker_chain_file_create_error(e, &file_path)),
                },
            };
            Ok(Self {
                head,
                sequence,
                file_path,
                _held: held,
            })
        }

        /// Serialize `receipt`, advance the keyless chain, and append one
        /// JSONL record. Chain state only advances AFTER the file write
        /// durably succeeds, so a failed write never desyncs in-memory
        /// state from disk.
        ///
        /// # Errors
        ///
        /// Returns `Err` if `receipt` cannot be serialized, or if the sink
        /// file cannot be opened, written, or flushed.
        fn write_receipt(&mut self, receipt: &nono::EnforcementReceipt) -> NonoResult<()> {
            use std::io::Write as _;

            let event_bytes = serde_json::to_vec(receipt).map_err(|e| {
                NonoError::Snapshot(format!(
                    "broker receipt sink: failed to serialize enforcement receipt: {e}"
                ))
            })?;
            let leaf_hash = nono::hash_receipt_event(&event_bytes);
            let prev_head = if self.sequence == 0 {
                None
            } else {
                Some(nono::undo::ContentHash::from_bytes(self.head))
            };
            let chain_head = nono::hash_receipt_chain(prev_head.as_ref(), &leaf_hash);

            let record = BrokerReceiptRecord {
                sequence: self.sequence,
                prev_head,
                leaf_hash,
                chain_head,
                receipt,
            };
            let mut line = serde_json::to_vec(&record).map_err(|e| {
                NonoError::Snapshot(format!(
                    "broker receipt sink: failed to serialize receipt record: {e}"
                ))
            })?;
            line.push(b'\n');

            // Append only, never `create`: `new` created the segment with its
            // protected DACL, and the handle never holds FILE_WRITE_DATA; a
            // handle whose only data right is FILE_APPEND_DATA writes at
            // end-of-file. Plan 126.1-77 (R6-B-WR-02): the open is no-follow,
            // so a link at the name is refused, never appended through.
            let mut file = nono::open_file_no_follow(
                &self.file_path,
                MIRROR_CHAIN_FILE_APPEND_ACCESS,
                MIRROR_CHAIN_FILE_SHARE,
            )
            .map_err(|e| {
                NonoError::Snapshot(format!(
                    "broker receipt sink: failed to open sink file {} for append: {e}",
                    self.file_path.display()
                ))
            })?;
            file.write_all(&line)
                .and_then(|()| file.flush())
                .map_err(|e| {
                    NonoError::Snapshot(format!(
                        "broker receipt sink: failed to append receipt record to {}: {e}",
                        self.file_path.display()
                    ))
                })?;

            self.head = *chain_head.as_bytes();
            self.sequence = self.sequence.saturating_add(1);
            Ok(())
        }
    }

    /// Plan 126.1-61 (R5-B-WR-02, mirror of the CLI's `ChainFileHold`): the
    /// broker's handle on its own live `<sid>.broker.jsonl` segment. RAII:
    /// dropping it only closes the handle. [`run`] binds the hold returned by
    /// the `Ran` write and keeps it until the child's wait has returned and
    /// its exit code has been read, so the Low-IL child cannot delete or
    /// rename the segment that records it.
    ///
    /// Residual: another session's segment, already closed, is not held; a
    /// hard kill of the broker closes the handle with it.
    #[derive(Debug)]
    struct BrokerSegmentHold {
        _file: std::fs::File,
    }

    /// The single place the segment hold's share mode is chosen (mirror of
    /// the CLI's `open_chain_file_hold`): READ and WRITE sharing, so the
    /// writer's own reopen (a read to resume the chain, an append) keeps
    /// working, and NO FILE_SHARE_DELETE, so every open that asks for DELETE
    /// (delete, rename) fails with a sharing violation. The handle itself has
    /// read access: an open with no data access takes no part in share-mode
    /// checks.
    ///
    /// Plan 126.1-77 (R6-B-WR-02): the open is [`nono::open_file_no_follow`],
    /// so a link or a directory at the name is refused through the handle and
    /// the hold never binds the target of a link.
    fn broker_open_segment_hold(path: &std::path::Path) -> std::io::Result<std::fs::File> {
        nono::open_file_no_follow(path, MIRROR_CHAIN_FILE_READ_ACCESS, MIRROR_CHAIN_FILE_SHARE)
    }

    /// Hold `file_path` and check, through the held handle, that it is the
    /// protected chain-file shape the writer creates. A substitute (any other
    /// owner or DACL) is not held.
    ///
    /// Plan 126.1-77 (mirror of the CLI's `hold_session_chain_file`): the
    /// segment's last record, read through the held handle, must name
    /// `session_id`; a torn tail or another session's tail is not held. The
    /// error never echoes the file's contents.
    ///
    /// # Errors
    ///
    /// `Err` when the file cannot be opened (a link or a directory included),
    /// its descriptor or contents cannot be read through the handle, it is
    /// not the protected chain-file shape, or its last record does not name
    /// `session_id`.
    fn broker_hold_segment(
        file_path: &std::path::Path,
        session_id: &str,
    ) -> NonoResult<BrokerSegmentHold> {
        use std::io::Read as _;
        let mut file = broker_open_segment_hold(file_path).map_err(|e| {
            NonoError::Snapshot(format!(
                "broker receipt sink: cannot hold the live segment {}: {e}",
                file_path.display()
            ))
        })?;
        let user_sid = nono::current_user_sid_string()?;
        let sddl = nono::owner_dacl_sddl_of_file(&file, file_path)?;
        broker_check_chain_file_shape(&sddl, &user_sid).map_err(|reason| {
            NonoError::Snapshot(format!(
                "broker receipt sink: refusing to hold {}: its owner/DACL is not the protected \
                 chain-file shape ({reason})",
                file_path.display()
            ))
        })?;
        let mut content = String::new();
        file.read_to_string(&mut content).map_err(|_| {
            NonoError::Snapshot(format!(
                "broker receipt sink: cannot read the held live segment {}",
                file_path.display()
            ))
        })?;
        if broker_last_record_session_id(&content).as_deref() != Some(session_id) {
            return Err(NonoError::Snapshot(format!(
                "broker receipt sink: refusing to hold {}: its last record does not name this \
                 session",
                file_path.display()
            )));
        }
        Ok(BrokerSegmentHold { _file: file })
    }

    /// [`broker_hold_segment`] with D-04's visible degrade: a hold failure is
    /// one `tracing::warn!` (the error is its last field) and `None`; it
    /// never changes the session outcome.
    fn broker_hold_segment_or_warn(
        file_path: &std::path::Path,
        session_id: &str,
    ) -> Option<BrokerSegmentHold> {
        match broker_hold_segment(file_path, session_id) {
            Ok(hold) => Some(hold),
            Err(e) => {
                tracing::warn!(
                    error = %e,
                    "broker: could not hold the live receipt segment — degrading visibly \
                     (D-04); the child may be able to delete or rename it"
                );
                None
            }
        }
    }

    /// D-03/D-15: resolves+guards the shared sink directory, assembles the
    /// receipt from an already-built `census`, and writes it. Called at
    /// EVERY point [`run`] decides `Ran` or `Refused`, so a receipt exists
    /// before the child could ever execute an instruction (`Ran`) or
    /// definitely never will (`Refused`).
    ///
    /// D-04: an emitter failure degrades VISIBLY (a `tracing::warn!`)
    /// rather than aborting an already-decided session outcome — this
    /// function has no `Result` return for exactly that reason; the
    /// broker's actual resume/terminate decision is governed entirely by
    /// `broker_resume_gate`, never by whether the receipt write succeeded.
    ///
    /// Plan 126.1-61: after a successful write it returns the hold on the
    /// segment ([`BrokerSegmentHold`]); `None` when nothing was written or
    /// the hold failed (both already warned). Only the `Ran` site in [`run`]
    /// keeps it; the `Refused` sites drop it.
    fn record_broker_receipt(
        session_id: &str,
        pid: u32,
        outcome: nono::SessionOutcome,
        census: Vec<nono::LayerReceiptRow>,
        package_sid_for_guard: Option<&str>,
        receipt_sink_base: Option<&std::path::Path>,
    ) -> Option<BrokerSegmentHold> {
        let receipt = nono::EnforcementReceipt {
            schema_version: nono::RECEIPT_SCHEMA_VERSION,
            session_id: session_id.to_string(),
            pid,
            entry_path: nono::EntryPath::Broker,
            token_arm: None,
            outcome,
            layers: census,
        };
        // Phase 118 review CR-04: `broker_receipt_sink_dir` is now fallible
        // (a relative or user-owned base is rejected). Phase 118 debug
        // `broker-receipt-not-written`: it also now takes the base from argv
        // rather than reading the (deliberately child-redirected)
        // `%PROGRAMDATA%`. This function already has no `Result` return
        // (D-04: an emitter failure degrades VISIBLY rather than aborting an
        // already-decided session outcome — see this function's own doc), so a
        // resolution failure is handled with the SAME visible-degrade posture
        // as every other failure branch below.
        let sink_dir = match broker_receipt_sink_dir(receipt_sink_base) {
            Ok(dir) => dir,
            Err(e) => {
                tracing::warn!(
                    error = %e,
                    "broker: failed to resolve a trustworthy receipt sink directory — degrading \
                     visibly (D-04), not aborting the already-decided session outcome"
                );
                return None;
            }
        };
        broker_emit_receipt_into(&sink_dir, session_id, &receipt, package_sid_for_guard)
    }

    /// Guard `sink_dir`, then write `receipt` into it; every failure degrades
    /// VISIBLY (D-04, a `tracing::warn!`). The error is the LAST field of
    /// each warning, so its rendered text (a sink remedy ending on
    /// [`MIRROR_REMEDY_TERMINATOR`], plus any ` (HRESULT: 0x..)` suffix) ends
    /// the logged line: nothing lands after a command line.
    ///
    /// Plan 126.1-61: after a successful write the segment is held
    /// ([`broker_hold_segment_or_warn`]) while the writer still holds the
    /// sink and its parent, and the hold is returned.
    fn broker_emit_receipt_into(
        sink_dir: &std::path::Path,
        session_id: &str,
        receipt: &nono::EnforcementReceipt,
        package_sid_for_guard: Option<&str>,
    ) -> Option<BrokerSegmentHold> {
        if let Err(e) = ensure_broker_receipt_sink_guarded(sink_dir, package_sid_for_guard) {
            tracing::warn!(
                error = %e,
                "broker: failed to guard the receipt sink directory — degrading visibly \
                 (D-04), not aborting the already-decided session outcome"
            );
            return None;
        }
        match BrokerReceiptWriter::new(session_id, sink_dir) {
            Ok(mut writer) => match writer.write_receipt(receipt) {
                Ok(()) => broker_hold_segment_or_warn(&writer.file_path, session_id),
                Err(e) => {
                    tracing::warn!(
                        error = %e,
                        "broker: failed to write enforcement receipt — degrading visibly (D-04)"
                    );
                    None
                }
            },
            Err(e) => {
                tracing::warn!(
                    error = %e,
                    "broker: failed to construct the enforcement-receipt writer — degrading \
                     visibly (D-04)"
                );
                None
            }
        }
    }

    /// Plan 126.1-76 (operator decision W6, mirror of the CLI's
    /// `low_il_arm_requires_hardened_sink`): whether the PTY arm's Low-IL
    /// child may run beside the broker's receipt sink. `true` ONLY when the
    /// sink resolves from `base` ([`broker_receipt_sink_dir`]) and its held
    /// verdict is Hardened. EVERY other exit is `false`: a base that does not
    /// resolve, a verdict that cannot be read, and a Legacy verdict of any
    /// reason (fail-closed; each error is logged once).
    fn broker_pty_sink_hardened(base: Option<&std::path::Path>) -> bool {
        match broker_receipt_sink_dir(base) {
            Ok(dir) => broker_sink_dir_hardened(&dir),
            Err(e) => {
                tracing::warn!(
                    error = %e,
                    "broker: the receipt sink could not be resolved; the PTY arm's Low-IL child \
                     is not started"
                );
                false
            }
        }
    }

    /// The sink-dir layer of [`broker_pty_sink_hardened`]: `true` only for a
    /// Hardened held verdict of `dir`; a read failure or a Legacy verdict is
    /// `false`. The holds drop before this returns.
    fn broker_sink_dir_hardened(dir: &std::path::Path) -> bool {
        match broker_held_sink_verdict_unhinted(dir) {
            Ok(held) => held.verdict.0 == BrokerSinkShape::Hardened,
            Err(e) => {
                tracing::warn!(
                    error = %e,
                    "broker: the receipt sink could not be classified; the PTY arm's Low-IL \
                     child is not started"
                );
                false
            }
        }
    }

    /// What [`broker_record_and_resume`] does with the suspended child.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum PtyDecision {
        /// Write the `Ran` record, then resume.
        RunRan,
        /// Write a `Refused` record (never a `Ran` one), terminate, `Err`.
        RefuseWithRefusedRecord,
    }

    /// Plan 126.1-76: the AppContainer (NoPty) arm is unchanged; the PTY arm
    /// (a plain Low-IL token with the user's SIDs) runs only beside a
    /// Hardened sink.
    fn broker_pty_decision(is_app_container: bool, sink_hardened: bool) -> PtyDecision {
        if is_app_container || sink_hardened {
            PtyDecision::RunRan
        } else {
            PtyDecision::RefuseWithRefusedRecord
        }
    }

    /// The refusal returned when the PTY arm's sink is not Hardened.
    const PTY_SINK_NOT_HARDENED: &str = "the PTY arm's Low-IL child requires a Hardened receipt \
         sink; the broker's sink is not Hardened or could not be classified";

    /// The suspended child, as [`broker_record_and_resume`] drives it (a seam
    /// so a test can observe terminate versus resume).
    trait BrokerSuspendedChild {
        /// Resume the main thread; `Err(GetLastError)` on failure.
        fn resume(&self) -> std::result::Result<(), u32>;
        /// Terminate the (still suspended) child.
        fn terminate(&self);
    }

    /// The real suspended child: its process and main-thread handles.
    struct RealSuspendedChild {
        process: HANDLE,
        thread: HANDLE,
    }

    impl BrokerSuspendedChild for RealSuspendedChild {
        fn resume(&self) -> std::result::Result<(), u32> {
            let resumed = unsafe {
                // SAFETY: `self.thread` is the valid main-thread handle of the
                // suspended child, owned by `run` for this call. ResumeThread
                // returns the previous suspend count, or u32::MAX on error.
                ResumeThread(self.thread)
            };
            if resumed == u32::MAX {
                let err = unsafe {
                    // SAFETY: GetLastError takes no arguments; always safe.
                    GetLastError()
                };
                return Err(err);
            }
            Ok(())
        }

        fn terminate(&self) {
            unsafe {
                // SAFETY: `self.process` is the valid process handle of the
                // child, owned by `run` for this call; fail closed by
                // terminating rather than leaving it suspended.
                windows_sys::Win32::System::Threading::TerminateProcess(self.process, 1);
            }
        }
    }

    /// From a passed resume gate to a running child (plan 126.1-76): the
    /// decision is made BEFORE any record is written, so no `Ran` record can
    /// exist for a child that never ran.
    ///
    /// - `RefuseWithRefusedRecord` (the PTY arm beside a sink that is not
    ///   Hardened): `record(Refused)` (D-04 degrade if that write fails),
    ///   terminate, `Err`. No `Ran` record.
    /// - `RunRan`: `record(Ran)` and its hold keep the D-04 semantics (a
    ///   write or hold failure degrades visibly, it does not refuse), then
    ///   resume; a failed resume appends the corrective `Refused` record,
    ///   terminates and returns `Err`. The hold is returned for the caller to
    ///   keep until the child's exit code is read.
    ///
    /// `sink_hardened` is called only on the PTY arm.
    fn broker_record_and_resume(
        is_app_container: bool,
        sink_hardened: impl FnOnce() -> bool,
        child: &impl BrokerSuspendedChild,
        mut record: impl FnMut(nono::SessionOutcome) -> Option<BrokerSegmentHold>,
    ) -> NonoResult<Option<BrokerSegmentHold>> {
        let decision = broker_pty_decision(is_app_container, !is_app_container && sink_hardened());
        match decision {
            PtyDecision::RefuseWithRefusedRecord => {
                drop(record(nono::SessionOutcome::Refused));
                child.terminate();
                Err(NonoError::SandboxInit(PTY_SINK_NOT_HARDENED.to_string()))
            }
            PtyDecision::RunRan => {
                // Phase 118 Plan 06 (D-03): the `Ran` record exists before
                // the child could execute a single instruction. Plan 126.1-61
                // (R5-B-WR-02): the hold on this segment is kept by the
                // caller; it shares READ and WRITE, so the corrective
                // `Refused` record below still appends.
                let hold = record(nono::SessionOutcome::Ran);
                if let Err(err) = child.resume() {
                    // The child never executes: append a truthful second,
                    // correcting `Refused` record to the same chain (the LAST
                    // record is authoritative), then terminate.
                    drop(record(nono::SessionOutcome::Refused));
                    child.terminate();
                    return Err(NonoError::SandboxInit(format!(
                        "ResumeThread on the broker child failed (GetLastError={err})"
                    )));
                }
                Ok(hold)
            }
        }
    }

    /// 8-step sequence. Mechanism MUST stay byte-equivalent to the validated
    /// PoC at `.planning/quick/260508-m99-.../poc-broker/src/main.rs:36-186`,
    /// with token construction unified through `nono::create_low_integrity_primary_token`
    /// per D-06 and HANDLE_LIST discipline added per D-02.
    pub fn run(args: BrokerArgs) -> NonoResult<i32> {
        // Step 1: AllocConsole — non-fatal if parent already attached.
        // rc=0 means console inherited (expected when spawned by nono.exe);
        // rc != 0 means new console (when broker invoked standalone for testing).
        let alloc_rc = unsafe {
            // SAFETY: AllocConsole takes no arguments; safe to call unconditionally.
            AllocConsole()
        };
        tracing::info!(alloc_console_rc = alloc_rc, "broker: console attach probe");

        // Steps 2-5: token / AppContainer setup.
        //
        // Plan 62-12 (F-62-UAT-05 redesign, debug `wfp-write-restricted-0142`):
        //   - When `app_container_name` is present (--no-pty path), the child is
        //     spawned as a per-run AppContainer (lowbox) via `CreateProcessW` +
        //     `SECURITY_CAPABILITIES`. The broker derives the package SID here
        //     (FAIL-CLOSED: `?` propagates any FFI failure; we NEVER fall back to
        //     a plain token or spawn without the AppContainer). The Low-IL label
        //     is applied to the SUSPENDED child's primary token after spawn.
        //   - Otherwise (PTY / legacy path) the broker self-degrades to a plain
        //     Low-IL primary token and spawns via `CreateProcessAsUserW` (D-06).
        //
        // The lowbox is per-run-unique and starts cleanly (private
        // AppContainerNamedObjects namespace), eliminating the 0xC0000142
        // STATUS_DLL_INIT_FAILED that the falsified 62-10 WRITE_RESTRICTED token
        // caused. The SAME package SID scopes the WFP ALE_USER_ID filter
        // (single source: nono-cli derives it from the same name).
        // Plan 62-13 (the SPAWN fix — debug `wfp-write-restricted-0142` decisive
        // spike): a DERIVE-ONLY package SID is insufficient. `CreateProcessW` with
        // `SECURITY_CAPABILITIES` fails `ERROR_FILE_NOT_FOUND` unless the
        // AppContainer PROFILE is REGISTERED first (it creates the registry entry
        // + the `\Sessions\<n>\AppContainerNamedObjects\<pkgSid>` namespace the
        // lowbox launches into). REGISTER the per-run profile BEFORE deriving the
        // SID / building SECURITY_CAPABILITIES, and HOLD the guard until the child
        // exits (the guard drops at the END of `run`, after WaitForSingleObject,
        // so DeleteAppContainerProfile runs on child exit — RAII).
        //
        // FAIL-CLOSED: `?` propagates any CreateAppContainerProfile failure (other
        // than ALREADY_EXISTS, which the lib tolerates) — we NEVER spawn an
        // unregistered/unmatched child (silent non-enforcement). The SAME name
        // (single source) yields the SAME package SID on BOTH the broker spawn and
        // the WFP ALE_USER_ID filter.
        let _app_container_profile: Option<nono::AppContainerProfile> =
            match args.app_container_name.as_deref() {
                Some(name) => {
                    let profile = nono::create_app_container_profile(name)?;
                    tracing::info!(
                        app_container_name = %name,
                        "broker: AppContainer profile registered"
                    );
                    Some(profile)
                }
                None => None,
            };
        let app_container_sid: Option<nono::OwnedAppContainerSid> =
            match args.app_container_name.as_deref() {
                Some(name) => Some(nono::derive_app_container_sid(name)?),
                None => None,
            };

        // Phase 118 review CR-05 gap-closure (third producer): construct this
        // session's `BrokerSinkSidGuard` up front, BEFORE the first
        // `record_broker_receipt` call site below could ever apply the
        // sink's DENY ACE for this session's package SID (the earliest is
        // inside the `if is_app_container { ... }` block a few dozen lines
        // down). Declared as a local, not moved anywhere else: this broker
        // process's `run` call IS the session's only owner (see
        // `BrokerSinkSidGuard`'s own "session lifetime, not call lifetime"
        // doc) — Rust drops it at every one of this function's return
        // points, including its many early `return Err(...)` arms.
        //
        // `None` when this launch mints no AppContainer package SID at all
        // (the legacy/PTY arm — no DENY ACE is ever applied for a SID that
        // does not exist), when the SID cannot be rendered to a string, or
        // when the sink directory cannot be resolved right now (every
        // `record_broker_receipt` call below resolves the SAME directory via
        // `broker_receipt_sink_dir`, so if it fails here it will fail there
        // too — nothing will ever be applied for this session's own SID
        // either, so there is nothing this guard would need to revoke).
        let sink_sid_guard_sid: Option<String> = match app_container_sid.as_ref() {
            Some(sid) => nono::package_sid_to_string(sid).ok(),
            None => None,
        };
        let _sink_sid_guard: Option<BrokerSinkSidGuard> =
            sink_sid_guard_sid.as_ref().and_then(|sid| {
                broker_receipt_sink_dir(args.receipt_sink_base.as_deref())
                    .ok()
                    .map(|dir| BrokerSinkSidGuard::new(dir, sid.clone()))
            });

        // For the legacy/PTY path only: build the plain Low-IL primary token.
        // For the AppContainer path the child token is produced by the lowbox at
        // spawn time, so no primary token is built here.
        let low_il_token: Option<OwnedHandle> = if app_container_sid.is_some() {
            None
        } else {
            Some(nono::create_low_integrity_primary_token()?)
        };
        tracing::info!(
            app_container = app_container_sid.is_some(),
            "broker: token/AppContainer setup complete"
        );

        // Step 6: Build the proc-thread attribute list.
        // Slot count: 1 (HANDLE_LIST) for the legacy path, 2 (HANDLE_LIST +
        // SECURITY_CAPABILITIES) when spawning an AppContainer child.
        let attr_count: u32 = if app_container_sid.is_some() { 2 } else { 1 };
        let mut attr_size: usize = 0;
        unsafe {
            // SAFETY: First call with null list queries required size; documented Win32 idiom.
            // Documented to return ERROR_INSUFFICIENT_BUFFER and write the required size.
            InitializeProcThreadAttributeList(std::ptr::null_mut(), attr_count, 0, &mut attr_size);
        }
        let mut attr_buf = vec![0u8; attr_size];
        let attr_list: LPPROC_THREAD_ATTRIBUTE_LIST =
            attr_buf.as_mut_ptr() as LPPROC_THREAD_ATTRIBUTE_LIST;
        let ok = unsafe {
            // SAFETY: attr_list points to attr_buf, sized by the probe call above for `attr_count`.
            InitializeProcThreadAttributeList(attr_list, attr_count, 0, &mut attr_size)
        };
        if ok == 0 {
            let err = unsafe {
                // SAFETY: GetLastError takes no arguments; always safe to call.
                GetLastError()
            };
            return Err(NonoError::SandboxInit(format!(
                "InitializeProcThreadAttributeList failed (GetLastError={err})"
            )));
        }

        // D-02: HANDLE_LIST = the UNIQUE inheritable handles passed via --inherit-handle.
        // Phase 41 D-12 (CR-03): the empty-list case is rejected by parse_args()
        // before reaching here, so inherit_handles is guaranteed non-empty.
        //
        // Bug broker-nopty-createproc-gle87 (2026-05-27): the no-PTY stderr→stdout
        // merge means hStdOutput and hStdError arrive as the SAME handle value, so
        // args.inherit_handles can contain a duplicate. A PROC_THREAD_ATTRIBUTE_HANDLE_LIST
        // with a duplicate handle is rejected by the kernel at CreateProcessAsUserW time
        // with ERROR_INVALID_PARAMETER (87). Dedup (order-preserving) so the HANDLE_LIST
        // gates each unique handle exactly once; the std-handle BIND below is unaffected
        // and may still alias the same handle across hStdOutput/hStdError.
        let handles_array: Vec<HANDLE> = dedup_handles_preserve_order(&args.inherit_handles);
        let handles_byte_size = std::mem::size_of_val(handles_array.as_slice());
        let ok = unsafe {
            // SAFETY: attr_list initialized above; handles_array lives for the duration of the call.
            UpdateProcThreadAttribute(
                attr_list,
                0,
                PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
                handles_array.as_ptr() as *mut _,
                handles_byte_size,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            let err = unsafe {
                // SAFETY: GetLastError takes no arguments; always safe to call.
                GetLastError()
            };
            unsafe {
                // SAFETY: attr_list was initialized successfully above.
                DeleteProcThreadAttributeList(attr_list);
            }
            return Err(NonoError::SandboxInit(format!(
                "UpdateProcThreadAttribute(HANDLE_LIST) failed (GetLastError={err})"
            )));
        }

        // D-30 (Phase 117-07): the force-unavailable seam only exists when
        // built with `--features layer-fault-injection` — in a default build
        // this branch and the function it calls are not compiled in at all,
        // so there is no runtime toggle to read. Short-circuits BEFORE the
        // real SECURITY_CAPABILITIES/PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES
        // construction so a forced-unavailable AppContainer never silently
        // spawns the child with a different (unconfined) attribute set — it
        // refuses to launch at all (T-117-14), matching the crate's existing
        // fail-closed doc comment (`main.rs:84-88`). Only meaningful on the
        // AppContainer path (`app_container_sid.is_some()`) — the legacy/PTY
        // path never constructs `SECURITY_CAPABILITIES` at all.
        #[cfg(feature = "layer-fault-injection")]
        if app_container_sid.is_some() && app_container_force_unavailable() {
            unsafe {
                // SAFETY: attr_list was initialized successfully above (the
                // InitializeProcThreadAttributeList + HANDLE_LIST update both
                // succeeded to reach this point); must be freed before bailing.
                DeleteProcThreadAttributeList(attr_list);
            }
            return Err(NonoError::LayerAttestationFailed {
                layer: "AppContainerProfile".into(),
                reason: "forced unavailable by test seam".into(),
            });
        }

        // Plan 62-12: when spawning a per-run AppContainer, add the second
        // proc-thread attribute PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES
        // carrying SECURITY_CAPABILITIES{ AppContainerSid, CapabilityCount: 0 }.
        // The EMPTY capability set is the security-correct default (the child
        // can reach nothing extra). `security_caps` and `app_container_sid`
        // MUST outlive the CreateProcessW call below — both are owned by `run`'s
        // stack and dropped only after the spawn returns.
        let security_caps: Option<SECURITY_CAPABILITIES> =
            app_container_sid.as_ref().map(|sid| SECURITY_CAPABILITIES {
                AppContainerSid: sid.as_psid(),
                Capabilities: std::ptr::null_mut(),
                CapabilityCount: 0,
                Reserved: 0,
            });
        if let Some(ref caps) = security_caps {
            let ok = unsafe {
                // SAFETY: attr_list was initialized with slot count 2 above (the
                // AppContainer branch sets attr_count=2). `caps` is a valid
                // SECURITY_CAPABILITIES whose AppContainerSid is kept live by
                // `app_container_sid` for the duration of the spawn. The pointer
                // and size describe a single SECURITY_CAPABILITIES value.
                UpdateProcThreadAttribute(
                    attr_list,
                    0,
                    PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES as usize,
                    caps as *const SECURITY_CAPABILITIES as *mut _,
                    size_of::<SECURITY_CAPABILITIES>(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                )
            };
            if ok == 0 {
                let err = unsafe {
                    // SAFETY: GetLastError takes no arguments; always safe to call.
                    GetLastError()
                };
                unsafe {
                    // SAFETY: attr_list was initialized successfully above.
                    DeleteProcThreadAttributeList(attr_list);
                }
                return Err(NonoError::SandboxInit(format!(
                    "UpdateProcThreadAttribute(SECURITY_CAPABILITIES) failed (GetLastError={err})"
                )));
            }
        }

        // Step 7: CreateProcessAsUserW with dwCreationFlags = EXTENDED_STARTUPINFO_PRESENT only.
        // D-01: no new-console flag, no pseudoconsole proc-thread attribute — child inherits
        // the broker's already-attached console; KernelBase skips CSRSS attach at Low IL because
        // a console handle is already inherited (RESEARCH A1, PoC-validated 2026-05-08).
        let mut command_line = build_command_line(&args);
        let cwd_wide = to_u16_null_terminated(args.cwd.as_os_str());

        let mut startup_info_ex: STARTUPINFOEXW = unsafe {
            // SAFETY: STARTUPINFOEXW is #[repr(C)] POD; zero-init is documented Win32 idiom.
            std::mem::zeroed()
        };
        startup_info_ex.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        startup_info_ex.lpAttributeList = attr_list;

        // Phase 51 Plan 02 (T-51B-01 mitigation): bind the three passed pipe handles
        // as the child's stdio when the no-PTY path is active. Without this,
        // `CreateProcessAsUserW` would wire the child's stdio to the broker's console
        // and the supervisor relay would never receive the child's output (Pitfall 7
        // in RESEARCH.md). The guard `args.inherit_handles.len() >= 3` ensures we do
        // not partially bind (which would leave one stdio slot pointing at the console).
        //
        // Security note: BROKER-CR-02 (null/INVALID_HANDLE_VALUE rejection) and
        // BROKER-CR-03 (empty-list rejection) both execute in parse_args() before this
        // branch is reached — they are not bypassed by `--no-pty` (T-51B-03 accepted).
        // STARTF_USESTDHANDLES only changes which fd the child writes stdout to;
        // mandatory-label NO_WRITE_UP enforcement is at token/kernel level, entirely
        // independent of stdio handle binding (T-51B-02 accepted).
        //
        // WR-01 (Phase 51 code review): fail CLOSED if --no-pty is requested
        // without the full set of three stdio handles. Silently skipping the
        // bind would leave the child's stdio pointing at the broker's inherited
        // console — a silent degrade that violates CLAUDE.md "never silently
        // degrade / fail secure". The production nono-cli path always passes
        // exactly three; this guard rejects any malformed invocation.
        //
        // Bug broker-nopty-createproc-gle87: hStdOutput and hStdError MAY be the
        // same handle value (the supervisor merges child stderr into stdout). That
        // aliasing is intentional and correct HERE — only the HANDLE_LIST above is
        // deduped; the bind keeps all three slots.
        if args.no_pty && args.inherit_handles.len() < 3 {
            return Err(NonoError::SandboxInit(format!(
                "--no-pty requires three inherited stdio handles (stdin, stdout, stderr); got {}. \
                 Refusing to bind child stdio to the broker console (fail-closed).",
                args.inherit_handles.len()
            )));
        }
        if args.no_pty && args.inherit_handles.len() >= 3 {
            // SAFETY: hStd* fields accept raw HANDLE values passed from the trusted
            // nono-cli caller via --inherit-handle. BROKER-CR-02 has already validated
            // that each handle is non-null and non-INVALID_HANDLE_VALUE; the HANDLE
            // values themselves are opaque integers — no dereference occurs here.
            startup_info_ex.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
            startup_info_ex.StartupInfo.hStdInput = args.inherit_handles[0];
            startup_info_ex.StartupInfo.hStdOutput = args.inherit_handles[1];
            startup_info_ex.StartupInfo.hStdError = args.inherit_handles[2];
        }

        let mut process_info: PROCESS_INFORMATION = unsafe {
            // SAFETY: PROCESS_INFORMATION zero-init is documented Win32 idiom.
            std::mem::zeroed()
        };

        let lp_startup_info = &startup_info_ex.StartupInfo as *const STARTUPINFOW;

        // Plan 62-12: two spawn shapes.
        //   - AppContainer (no-PTY): CreateProcessW (the broker's Medium-IL token
        //     is the base; SECURITY_CAPABILITIES derives the lowbox child token).
        //     Spawned CREATE_SUSPENDED so we can label the child token Low-IL
        //     before any user code runs, then resume (defence-in-depth /
        //     NO_WRITE_UP parity, D1 step 3). bInheritHandles=1 — the HANDLE_LIST
        //     gates the inherited set.
        //   - Legacy/PTY: CreateProcessAsUserW with the plain Low-IL primary token.
        let (created, is_app_container) = if let Some(_caps) = security_caps.as_ref() {
            let creation_flags = EXTENDED_STARTUPINFO_PRESENT | CREATE_SUSPENDED;
            let rc = unsafe {
                // SAFETY: command_line/cwd_wide are null-terminated UTF-16. The
                // startup struct carries EXTENDED_STARTUPINFO_PRESENT and the
                // 2-slot attribute list (HANDLE_LIST + SECURITY_CAPABILITIES).
                // bInheritHandles=1 is required for the HANDLE_LIST attribute.
                CreateProcessW(
                    std::ptr::null(),
                    command_line.as_mut_ptr(),
                    std::ptr::null(),
                    std::ptr::null(),
                    1, // bInheritHandles=TRUE (HANDLE_LIST gates)
                    creation_flags,
                    std::ptr::null(), // inherit broker env
                    cwd_wide.as_ptr(),
                    lp_startup_info,
                    &mut process_info,
                )
            };
            (rc, true)
        } else {
            // Legacy path requires the plain Low-IL primary token.
            let token = low_il_token.as_ref().ok_or_else(|| {
                NonoError::SandboxInit(
                    "internal: non-AppContainer spawn reached without a Low-IL token".into(),
                )
            })?;
            let rc = unsafe {
                // SAFETY: token.raw() is a valid primary token (RAII-owned).
                // command_line/cwd_wide are null-terminated UTF-16; the startup
                // struct carries EXTENDED_STARTUPINFO_PRESENT + the HANDLE_LIST.
                CreateProcessAsUserW(
                    token.raw(),
                    std::ptr::null(),
                    command_line.as_mut_ptr(),
                    std::ptr::null(),
                    std::ptr::null(),
                    1, // bInheritHandles=TRUE (HANDLE_LIST gates)
                    // Phase 117 review CR-03.1: CREATE_SUSPENDED added so the
                    // legacy/PTY arm has the SAME pre-first-instruction window
                    // the AppContainer arm already had. Without it this arm had
                    // no resume point at all, which is why the D-21 gate ended up
                    // nested inside `if is_app_container` and never ran here.
                    // Still no new-console flag (D-01).
                    EXTENDED_STARTUPINFO_PRESENT | CREATE_SUSPENDED,
                    std::ptr::null(), // lpEnvironment: inherit broker env
                    cwd_wide.as_ptr(),
                    lp_startup_info,
                    &mut process_info,
                )
            };
            (rc, false)
        };

        unsafe {
            // SAFETY: attr_list was initialized above and is no longer needed
            // after the spawn call consumed it.
            DeleteProcThreadAttributeList(attr_list);
        }

        if created == 0 {
            let err = unsafe {
                // SAFETY: GetLastError takes no arguments; always safe to call.
                GetLastError()
            };
            // Debug session `broker-appcontainer-spawn-203`: an AppContainer
            // spawn that fails ERROR_ENVVAR_NOT_FOUND has exactly one known
            // cause, and it used to present as an uninterpretable bare Win32
            // number. Name the cause in the message, and embed the LOCKED
            // marker phrase the core library keys `diagnostic_code()` /
            // `remediation()` off (`nono::WINDOWS_APPCONTAINER_ENV_INCOMPLETE`)
            // so the mapping survives message edits on this side.
            if is_app_container && err == ERROR_ENVVAR_NOT_FOUND {
                return Err(NonoError::SandboxInit(format!(
                    "CreateProcessW (AppContainer) failed (GetLastError={err}, \
                     ERROR_ENVVAR_NOT_FOUND): {marker}. Windows requires that name to be \
                     PRESENT in the block the lowbox child will receive — it reads it from \
                     the CHILD's environment, not the creating process's, and the broker \
                     spawns with lpEnvironment=NULL so the broker's environment IS the \
                     child's. No child was created; this is not a denied path. The \
                     supervisor normally supplies a synthetic per-launch value here even \
                     when the launch grants no writable storage. Workaround: re-run with a \
                     writable directory grant (e.g. --allow-cwd).",
                    marker = nono::WINDOWS_APPCONTAINER_ENV_INCOMPLETE,
                )));
            }
            return Err(NonoError::SandboxInit(format!(
                "{} failed (GetLastError={err})",
                if is_app_container {
                    "CreateProcessW (AppContainer)"
                } else {
                    "CreateProcessAsUserW"
                }
            )));
        }

        // Wrap child handles in OwnedHandle for RAII cleanup.
        let child_process = OwnedHandle(process_info.hProcess);
        let child_thread = OwnedHandle(process_info.hThread);

        // Phase 118 Plan 06 gap-closure (orchestrator follow-up, D-03/RCPT-01):
        // read the wire contract + correlation id EARLY — before the two
        // label-application fail-closed branches immediately below — so a
        // confined session that refuses HERE also gets a receipt. RCPT-01 is
        // "every confined session emits a receipt"; a refuse path that
        // emits nothing is exactly the gap this closes. Best-effort reads
        // (never fail-closed): these two branches' own security decision
        // (terminate + `return Err`) is completely unaffected by whether
        // this wire-contract data is present — it only shapes the CENSUS a
        // receipt carries, never whether the child is terminated.
        let required_layers_raw_for_early_census =
            std::env::var("NONO_BROKER_REQUIRED_LAYERS").unwrap_or_default();
        let not_applicable_raw =
            std::env::var("NONO_BROKER_NOT_APPLICABLE_LAYERS").unwrap_or_default();
        let session_id = std::env::var("NONO_SESSION_ID").unwrap_or_default();
        let pid = process_info.dwProcessId;

        // Plan 62-12 (D1 step 3 / D5 #4): for the AppContainer child, apply the
        // Low-IL mandatory label to the (suspended) child's primary token for
        // explicit NO_WRITE_UP parity, then resume the main thread. FAIL-CLOSED:
        // any failure terminates the child and propagates Err — we never run an
        // unlabeled child.
        if is_app_container {
            let mut child_token: HANDLE = std::ptr::null_mut();
            let opened = unsafe {
                // SAFETY: child_process.raw() is a valid, suspended process
                // handle; &mut child_token is a valid out-pointer.
                OpenProcessToken(
                    child_process.raw(),
                    TOKEN_ADJUST_DEFAULT | TOKEN_QUERY,
                    &mut child_token,
                )
            };
            if opened == 0 {
                let err = unsafe { GetLastError() };
                // Phase 118 Plan 06 gap-closure: a confined session that
                // REFUSED here still gets a receipt (D-03/RCPT-01). Probe
                // read-only (D-19: real OS observation, never fabricated)
                // for the most truthful census this earliest branch can
                // produce — `probe_app_container_sid`/`probe_integrity_level`
                // open their OWN token handle internally, independent of
                // this branch's own failed `OpenProcessToken` call, so a
                // real (possibly also-failing) probe result is genuinely
                // available. D-13: an unknown row stays Unconfirmed/
                // NotApplicable, never fabricated Confirmed. Content-free
                // (D-14): only the bare `GetLastError` numeric code is
                // observed above, and it is never placed on the receipt —
                // the receipt-write path below takes no error-string input
                // at all. Receipt-write failure degrades visibly
                // (`record_broker_receipt`'s own D-04 contract) and never
                // masks this branch's own `TerminateProcess` + `return Err`.
                let app_container_probe = Some(nono::attestation::probe_app_container_sid(
                    child_process.raw(),
                ));
                let integrity_probe = nono::attestation::probe_integrity_level(child_process.raw());
                let expected_sid: Option<String> = match app_container_sid.as_ref() {
                    Some(owned) => nono::package_sid_to_string(owned).ok(),
                    None => None,
                };
                let census = broker_census(
                    &required_layers_raw_for_early_census,
                    &not_applicable_raw,
                    &app_container_probe,
                    expected_sid.as_deref(),
                    &integrity_probe,
                );
                record_broker_receipt(
                    &session_id,
                    pid,
                    nono::SessionOutcome::Refused,
                    census,
                    expected_sid.as_deref(),
                    args.receipt_sink_base.as_deref(),
                );
                unsafe {
                    // SAFETY: terminate the suspended child before bailing so we
                    // never leave an unlabeled (un-resumed) process behind.
                    windows_sys::Win32::System::Threading::TerminateProcess(child_process.raw(), 1);
                }
                return Err(NonoError::SandboxInit(format!(
                    "OpenProcessToken on AppContainer child failed (GetLastError={err})"
                )));
            }
            let child_token = OwnedHandle(child_token);
            if let Err(e) = nono::apply_low_il_label_to_token(child_token.raw()) {
                // Phase 118 Plan 06 gap-closure: same reasoning as the
                // `OpenProcessToken` branch above — `OpenProcessToken`
                // itself succeeded here, so the probes below observe the
                // REAL (still-unlabeled, i.e. genuinely not-yet-Low-IL)
                // state of the child token — a truthful, not fabricated,
                // Unconfirmed outcome for `MandatoryIntegrityLabel`.
                let app_container_probe = Some(nono::attestation::probe_app_container_sid(
                    child_process.raw(),
                ));
                let integrity_probe = nono::attestation::probe_integrity_level(child_process.raw());
                let expected_sid: Option<String> = match app_container_sid.as_ref() {
                    Some(owned) => nono::package_sid_to_string(owned).ok(),
                    None => None,
                };
                let census = broker_census(
                    &required_layers_raw_for_early_census,
                    &not_applicable_raw,
                    &app_container_probe,
                    expected_sid.as_deref(),
                    &integrity_probe,
                );
                record_broker_receipt(
                    &session_id,
                    pid,
                    nono::SessionOutcome::Refused,
                    census,
                    expected_sid.as_deref(),
                    args.receipt_sink_base.as_deref(),
                );
                unsafe {
                    // SAFETY: see above — fail closed by terminating the child.
                    windows_sys::Win32::System::Threading::TerminateProcess(child_process.raw(), 1);
                }
                return Err(e);
            }
        }

        // Plan 117-11 (D-21/D-23, D-02): the broker's own attestation gate.
        // The real Low-IL/AppContainer child is spawned INSIDE this process —
        // a site `nono-cli`'s own `attest_and_decide` (Plan 08/10)
        // structurally cannot see (see that module's Blocker-1 doc comment,
        // `crates/nono-cli/src/exec_strategy_windows/attestation.rs`).
        //
        // Phase 117 review CR-03.1 (class coverage): this block used to sit
        // INSIDE `if is_app_container`, so the legacy/PTY broker arm — which
        // nono-cli nevertheless sends `NONO_BROKER_REQUIRED_LAYERS` on — was
        // never gated at all. It is now hoisted to cover BOTH spawn shapes,
        // and both are spawned `CREATE_SUSPENDED` so the gate always runs
        // before the child executes its first instruction.
        //
        // This reads the wire-contract env var `NONO_BROKER_REQUIRED_LAYERS`
        // — the SAME string literal as that module's
        // `BROKER_REQUIRED_LAYERS_ENV_VAR` constant; this crate cannot import
        // that constant directly (separate binary, no dependency on
        // `nono-sandbox-cli`), so the two are paired by this comment, by the
        // literal string matching, and by `nono-cli`'s
        // `broker_wire_contract_conformance` test (WR-12).
        //
        // CR-03.3: an absent/unreadable variable is fail-CLOSED. The previous
        // `unwrap_or_default()` turned it into `""`, which the gate read as
        // "require nothing" — CLAUDE.md footgun #2 applied to the gate's sole
        // input.
        //
        // D-19: the supervisor (the broker, here) attests; the confined
        // process never does — every probe reads the real child token from
        // outside via the shared `crates/nono` primitives.
        //
        // Phase 118 Plan 06 (D-15/D-27): the sibling `NotApplicable` wire
        // channel and the session-correlation id — `not_applicable_raw`,
        // `session_id`, `pid` — were already read above (before the
        // label-application fail-closed branches, gap-closure), but feed
        // this broker's own receipt CENSUS only — never its resume/
        // terminate DECISION, which stays governed exclusively by
        // `NONO_BROKER_REQUIRED_LAYERS`'s existing fail-closed read below
        // (D-27: an absent/unreadable value here degrades the RECEIPT —
        // rows named in neither channel fail toward `Unconfirmed` — it
        // never blocks resume). `NONO_SESSION_ID` is "audit-correlation
        // only; accept empty" per the house convention
        // `nono::supervisor::aipc_sdk` documents for this exact env var
        // name; D-15's correlation-by-session-id degrades gracefully (an
        // absent id still produces a valid, if uncorrelated, receipt)
        // rather than refusing the launch over a record-quality concern.
        let required_layers_raw = std::env::var("NONO_BROKER_REQUIRED_LAYERS").map_err(|_| {
            NonoError::SandboxInit(
                "NONO_BROKER_REQUIRED_LAYERS absent or unreadable — refusing to resume an \
                 unattested child (fail-closed)"
                    .into(),
            )
        });
        let (gate_result, census, expected_sid) = match required_layers_raw {
            Err(e) => {
                // Phase 118 Plan 06 (D-03): the gate never even ran — still
                // probe (read-only) for the most truthful census this
                // branch can produce, and RECORD `Refused` BEFORE
                // terminating, matching the other two producers' ordering
                // guarantee (a receipt survives even this earliest
                // fail-closed refusal).
                let app_container_probe = if is_app_container {
                    Some(nono::attestation::probe_app_container_sid(
                        child_process.raw(),
                    ))
                } else {
                    None
                };
                let integrity_probe = nono::attestation::probe_integrity_level(child_process.raw());
                let expected_sid: Option<String> = match app_container_sid.as_ref() {
                    Some(owned) => nono::package_sid_to_string(owned).ok(),
                    None => None,
                };
                let census = broker_census(
                    "",
                    &not_applicable_raw,
                    &app_container_probe,
                    expected_sid.as_deref(),
                    &integrity_probe,
                );
                record_broker_receipt(
                    &session_id,
                    pid,
                    nono::SessionOutcome::Refused,
                    census,
                    expected_sid.as_deref(),
                    args.receipt_sink_base.as_deref(),
                );
                unsafe {
                    // SAFETY: fail closed — terminate rather than resume an
                    // unattested child (D-22).
                    windows_sys::Win32::System::Threading::TerminateProcess(child_process.raw(), 1);
                }
                return Err(e);
            }
            Ok(raw) => {
                let app_container_probe = if is_app_container {
                    Some(nono::attestation::probe_app_container_sid(
                        child_process.raw(),
                    ))
                } else {
                    None
                };
                let expected_sid: Option<String> = match app_container_sid.as_ref() {
                    Some(owned) => match nono::package_sid_to_string(owned) {
                        Ok(s) => Some(s),
                        // A failure to render the SID we ourselves derived is
                        // an attestation failure, not a reason to skip the
                        // comparison: leaving it `None` makes the gate refuse.
                        Err(e) => {
                            tracing::warn!(
                                error = %e,
                                "broker: could not render the per-run package SID for comparison"
                            );
                            None
                        }
                    },
                    None => None,
                };
                let integrity_probe = nono::attestation::probe_integrity_level(child_process.raw());
                // Phase 118 Plan 06: build this broker's own receipt census
                // from the SAME probe results the gate below consumes — no
                // re-probing (this plan's interfaces requirement).
                let census = broker_census(
                    &raw,
                    &not_applicable_raw,
                    &app_container_probe,
                    expected_sid.as_deref(),
                    &integrity_probe,
                );
                let gate = broker_resume_gate(
                    &raw,
                    app_container_probe,
                    expected_sid.as_deref(),
                    integrity_probe,
                );
                (gate, census, expected_sid)
            }
        };
        if let Err(reason) = gate_result {
            record_broker_receipt(
                &session_id,
                pid,
                nono::SessionOutcome::Refused,
                census,
                expected_sid.as_deref(),
                args.receipt_sink_base.as_deref(),
            );
            unsafe {
                // SAFETY: fail closed — terminate rather than resume an
                // unattested child (D-22).
                windows_sys::Win32::System::Threading::TerminateProcess(child_process.raw(), 1);
            }
            return Err(NonoError::SandboxInit(format!(
                "startup self-attestation failed for the broker suspended child: {reason}"
            )));
        }

        // Phase 118 Plan 06 (D-03): write the `Ran` receipt BEFORE
        // `ResumeThread` — the same ordering guarantee `nono.exe`/
        // `nono-agentd.exe` use, so a receipt exists before the child could
        // ever execute a single instruction. The census is cloned per
        // record: the ResumeThread-failure branch needs the SAME census for
        // its own (rare) corrective `Refused` record.
        //
        // Plan 126.1-61 (R5-B-WR-02): keep the hold on this broker's own live
        // segment until the child's wait has returned and its exit code has
        // been read (dropped explicitly below), so the Low-IL child cannot
        // delete or rename it. A missing hold is already a visible warning
        // and never changes the outcome (D-04).
        //
        // Plan 126.1-76 (operator decision W6): on the PTY arm the sink's
        // held verdict is read FIRST; beside a sink that is not Hardened no
        // `Ran` record is written, a `Refused` one is, and the child is
        // terminated without ever running. CR-03.1: resume on BOTH arms.
        let suspended = RealSuspendedChild {
            process: child_process.raw(),
            thread: child_thread.raw(),
        };
        let segment_hold = broker_record_and_resume(
            is_app_container,
            || broker_pty_sink_hardened(args.receipt_sink_base.as_deref()),
            &suspended,
            |outcome| {
                record_broker_receipt(
                    &session_id,
                    pid,
                    outcome,
                    census.clone(),
                    expected_sid.as_deref(),
                    args.receipt_sink_base.as_deref(),
                )
            },
        )?;
        let _child_thread = child_thread;
        tracing::info!(
            child_pid = process_info.dwProcessId,
            app_container = is_app_container,
            "broker: spawned child"
        );

        // Step 8: Wait + propagate exit code (D-03).
        let wait_rc = unsafe {
            // SAFETY: child_process.raw() is a valid process handle from CreateProcessAsUserW.
            WaitForSingleObject(child_process.raw(), INFINITE)
        };
        if wait_rc != 0 {
            let err = unsafe {
                // SAFETY: GetLastError takes no arguments; always safe to call.
                GetLastError()
            };
            return Err(NonoError::SandboxInit(format!(
                "WaitForSingleObject failed (rc={wait_rc}, GetLastError={err})"
            )));
        }

        let mut exit_code: u32 = 0;
        let ok = unsafe {
            // SAFETY: child_process.raw() is still valid; exit_code is a valid out-pointer.
            GetExitCodeProcess(child_process.raw(), &mut exit_code)
        };
        if ok == 0 {
            let err = unsafe {
                // SAFETY: GetLastError takes no arguments; always safe to call.
                GetLastError()
            };
            return Err(NonoError::SandboxInit(format!(
                "GetExitCodeProcess failed (GetLastError={err})"
            )));
        }
        // The child has exited and its exit code is read: release the segment.
        drop(segment_hold);

        tracing::info!(child_exit_code = exit_code, "broker: child exited");
        // OwnedHandle Drop closes child_process, child_thread, and low_il_token automatically.
        Ok(exit_code as i32)
    }

    /// Phase 31 Plan 31-02 Task 2 — Nyquist gap-fill: pin the broker argv
    /// parser's behavior at the unit-test layer. Plan 31-05's field-test
    /// validates the end-to-end shape; these tests pin the contract so future
    /// regressions surface at unit-test time, not field-test time.
    #[cfg(test)]
    #[allow(clippy::unwrap_used)]
    mod parse_args_tests {
        use super::*;
        use nono::NonoError;

        fn os(s: &str) -> OsString {
            OsString::from(s)
        }

        /// Helper: argv0 ("broker.exe") followed by the actual flags. The parser
        /// skips argv[0], so the first OsString must always be a placeholder.
        fn argv(rest: &[&str]) -> Vec<OsString> {
            let mut v = vec![os("broker.exe")];
            v.extend(rest.iter().map(|s| os(s)));
            v
        }

        /// Regression guard for debug session `broker-receipt-not-written`
        /// (RCPT-01), the WIRE-CONTRACT half: `--receipt-sink-base` must
        /// round-trip through `parse_args` onto [`BrokerArgs`]. This is the
        /// only channel by which the real, machine-wide `%ProgramData%` root
        /// reaches this binary — `%PROGRAMDATA%` in the broker's own
        /// environment is `nono-cli`'s sandbox-local redirect for the confined
        /// child, not the machine root. Without this flag reaching the struct,
        /// `record_broker_receipt` degrades visibly and RCPT-01 is unmet.
        #[test]
        fn parse_args_round_trips_the_receipt_sink_base() {
            let raw = argv(&[
                "--shell",
                r"C:\Windows\System32\notepad.exe",
                "--cwd",
                r"C:\",
                "--inherit-handle",
                "0x100",
                "--receipt-sink-base",
                r"C:\ProgramData",
            ]);
            let parsed = parse_args(&raw).expect("valid broker argv must parse");
            assert_eq!(
                parsed.receipt_sink_base.as_deref(),
                Some(std::path::Path::new(r"C:\ProgramData")),
                "--receipt-sink-base must reach BrokerArgs verbatim"
            );
        }

        /// The flag is OPTIONAL at parse time (standalone/test invocations do
        /// not supply it) — the fail-closed decision belongs to
        /// `broker_receipt_sink_dir`, not to argv parsing, so that a missing
        /// receipt sink degrades the RECEIPT and never blocks an
        /// otherwise-valid confined launch (D-04).
        #[test]
        fn parse_args_leaves_the_receipt_sink_base_none_when_the_flag_is_absent() {
            let raw = argv(&[
                "--shell",
                r"C:\Windows\System32\notepad.exe",
                "--cwd",
                r"C:\",
                "--inherit-handle",
                "0x100",
            ]);
            let parsed = parse_args(&raw).expect("valid broker argv must parse");
            assert!(parsed.receipt_sink_base.is_none());
        }

        /// D-08: `--shell` is required; absence is fatal with a structured
        /// `SandboxInit` error mentioning the missing flag. Guards against
        /// regressions that would let the broker spawn an arbitrary or
        /// defaulted shell when nono.exe forgets to pass `--shell`.
        #[test]
        fn parse_args_missing_shell_returns_error() {
            let raw = argv(&["--cwd", r"C:\foo"]);
            let Err(NonoError::SandboxInit(msg)) = parse_args(&raw) else {
                panic!("expected SandboxInit error when --shell is omitted");
            };
            assert!(
                msg.contains("missing required --shell"),
                "error message must explicitly call out missing --shell; got: {msg}"
            );
        }

        /// D-08: `--cwd` is required; absence is fatal. Guards against
        /// regressions that would let the broker default the cwd (e.g. to
        /// the broker's own working dir, which is the supervisor's cwd —
        /// a capability leak).
        #[test]
        fn parse_args_missing_cwd_returns_error() {
            let raw = argv(&["--shell", r"C:\Windows\System32\notepad.exe"]);
            let Err(NonoError::SandboxInit(msg)) = parse_args(&raw) else {
                panic!("expected SandboxInit error when --cwd is omitted");
            };
            assert!(
                msg.contains("missing required --cwd"),
                "error message must explicitly call out missing --cwd; got: {msg}"
            );
        }

        /// T-31-20 mitigation: unknown flags MUST hard-fail. The broker is a
        /// minimal-attack-surface binary; silently accepting unknown flags
        /// would let a future bug in nono.exe pass attacker-controlled data
        /// through.
        #[test]
        fn parse_args_unknown_flag_returns_error() {
            let raw = argv(&[
                "--unknown-flag",
                "value",
                "--shell",
                r"C:\foo.exe",
                "--cwd",
                r"C:\",
            ]);
            let Err(NonoError::SandboxInit(msg)) = parse_args(&raw) else {
                panic!("expected SandboxInit error on unknown flag");
            };
            assert!(
                msg.contains("unknown broker arg"),
                "error message must call out 'unknown broker arg'; got: {msg}"
            );
        }

        /// D-08: `--inherit-handle` values are hex-encoded HANDLE values.
        /// Non-hex inputs MUST fail-fast — silently coercing them to 0 would
        /// either break inheritance or worse, accidentally reference a
        /// real handle in the broker's table.
        #[test]
        fn parse_args_invalid_hex_inherit_handle_returns_error() {
            let raw = argv(&[
                "--inherit-handle",
                "xyz",
                "--shell",
                r"C:\foo.exe",
                "--cwd",
                r"C:\",
            ]);
            let Err(NonoError::SandboxInit(msg)) = parse_args(&raw) else {
                panic!("expected SandboxInit error on non-hex --inherit-handle");
            };
            assert!(
                msg.contains("--inherit-handle parse error"),
                "error message must mention --inherit-handle parse error; got: {msg}"
            );
        }

        /// D-08: `--shell-arg` is repeatable and order-preserving. Argv order
        /// determines argv order in the spawned shell — re-ordering would
        /// silently change the meaning of the spawn (e.g. moving `-Command`
        /// past its payload).
        ///
        /// Note: includes one `--inherit-handle` value to satisfy the Phase 41
        /// D-12 (CR-03) requirement that the list be non-empty.
        #[test]
        fn parse_args_shell_arg_preserves_order() {
            let raw = argv(&[
                "--shell",
                "foo.exe",
                "--shell-arg",
                "-A",
                "--shell-arg",
                "-B",
                "--shell-arg",
                "--foo",
                "--inherit-handle",
                "0xa",
                "--cwd",
                r"C:\",
            ]);
            let parsed = parse_args(&raw).expect("parse must succeed");
            assert_eq!(
                parsed.shell_args,
                vec!["-A".to_string(), "-B".to_string(), "--foo".to_string()],
                "shell_args order must match argv order; reordering would silently \
                 change the spawned command's meaning"
            );
        }

        /// D-08: `--inherit-handle` accepts both `0x` and `0X` prefixes (and
        /// strips them before hex parsing). Both are accumulated in argv
        /// order. Guards against the prefix-matching bug where only one case
        /// was stripped → the other case would parse as a different value
        /// (or fail entirely).
        #[test]
        fn parse_args_multiple_inherit_handles_accumulate() {
            let raw = argv(&[
                "--inherit-handle",
                "0xa",
                "--inherit-handle",
                "0X10",
                "--shell",
                "foo",
                "--cwd",
                r"C:\",
            ]);
            let parsed = parse_args(&raw).expect("parse must succeed");
            assert_eq!(
                parsed.inherit_handles.len(),
                2,
                "both --inherit-handle flags must accumulate"
            );
            assert_eq!(
                parsed.inherit_handles[0] as usize, 0xa,
                "first handle must parse from lowercase 0x prefix"
            );
            assert_eq!(
                parsed.inherit_handles[1] as usize, 0x10,
                "second handle must parse from uppercase 0X prefix"
            );
        }

        /// Phase 41 D-12 (CR-03): an empty inherit-handle list is REJECTED at the
        /// broker argv parser. Supersedes Plan 31-02 SUMMARY's "most-restrictive"
        /// claim — the broker now requires at least one inheritable handle, making
        /// the empty-list shape correct-by-construction-rejected.
        #[test]
        fn parse_args_empty_inherit_handle_list_returns_error() {
            let raw = argv(&["--shell", "foo", "--cwd", r"C:\"]);
            let Err(NonoError::SandboxInit(msg)) = parse_args(&raw) else {
                panic!("expected SandboxInit error on empty --inherit-handle list");
            };
            assert!(
                msg.contains("empty"),
                "error message must indicate empty-list rejection, got: {msg}"
            );
        }

        /// Phase 41 D-11 (CR-02): a null or INVALID_HANDLE_VALUE handle is REJECTED
        /// at the broker argv parser. Pseudo-handle confusion at `(HANDLE)0` and
        /// the `(HANDLE)-1` sentinel are blocked before any UpdateProcThreadAttribute
        /// call. Locks the CR-02 fix against regression.
        #[test]
        fn parse_args_null_inherit_handle_returns_error() {
            let raw = argv(&["--shell", "foo", "--cwd", r"C:\", "--inherit-handle", "0x0"]);
            let Err(NonoError::SandboxInit(msg)) = parse_args(&raw) else {
                panic!("expected SandboxInit error on --inherit-handle 0x0");
            };
            assert!(
                msg.contains("null") || msg.contains("INVALID_HANDLE_VALUE"),
                "error message must indicate null-handle rejection, got: {msg}"
            );
        }

        /// Phase 41 D-11 (CR-02): the INVALID_HANDLE_VALUE sentinel (0xFFFFFFFFFFFFFFFF on
        /// 64-bit Windows) is also REJECTED. Defense-in-depth alongside the null check.
        #[test]
        fn parse_args_invalid_handle_value_inherit_handle_returns_error() {
            let raw = argv(&[
                "--shell",
                "foo",
                "--cwd",
                r"C:\",
                "--inherit-handle",
                "0xFFFFFFFFFFFFFFFF",
            ]);
            let Err(NonoError::SandboxInit(msg)) = parse_args(&raw) else {
                panic!("expected SandboxInit error on --inherit-handle 0xFFFFFFFFFFFFFFFF");
            };
            assert!(
                msg.contains("null") || msg.contains("INVALID_HANDLE_VALUE"),
                "error message must indicate INVALID_HANDLE_VALUE rejection, got: {msg}"
            );
        }

        /// Defensive parse: a flag at the end of argv with no following value
        /// MUST fail — silently treating it as an empty string would let a
        /// truncated argv slip through (e.g., from a corrupted IPC channel).
        #[test]
        fn parse_args_dangling_flag_value_returns_error() {
            // `--shell` is the last token; no value follows.
            let raw = argv(&["--cwd", r"C:\", "--shell"]);
            let Err(NonoError::SandboxInit(msg)) = parse_args(&raw) else {
                panic!("expected SandboxInit error when --shell has no value");
            };
            assert!(
                msg.contains("--shell requires a value"),
                "dangling --shell must report 'requires a value'; got: {msg}"
            );
        }

        /// Phase 51 Plan 02 / Plan 62-12: `--no-pty` flag is recognized and sets
        /// `no_pty=true`. When passed alongside three `--inherit-handle` values and
        /// a valid `--app-container-name` (required by the Plan 62-12 fail-closed
        /// gate), the flags must parse without error and the resulting
        /// `BrokerArgs.no_pty` must be `true`. Guards against regressions where
        /// `--no-pty` falls through to the `unknown broker arg` arm, causing the
        /// broker to hard-fail when nono-cli passes the flag via `BrokerLaunchNoPty`.
        #[test]
        fn parse_args_no_pty_flag_accepted() {
            let raw = argv(&[
                "--shell",
                r"C:\foo.exe",
                "--inherit-handle",
                "0x0000000000000100",
                "--inherit-handle",
                "0x0000000000000200",
                "--inherit-handle",
                "0x0000000000000300",
                "--no-pty",
                "--app-container-name",
                "nono.session.deadbeefcafebabe0123456789abcdef",
                "--cwd",
                r"C:\",
            ]);
            let parsed = parse_args(&raw)
                .expect("--no-pty with valid --app-container-name must parse without error");
            assert!(
                parsed.no_pty,
                "BrokerArgs.no_pty must be true when --no-pty is present"
            );
            assert_eq!(
                parsed.inherit_handles.len(),
                3,
                "all three --inherit-handle values must accumulate (needed for STARTF_USESTDHANDLES)"
            );
        }

        /// Phase 51 Plan 02: when `--no-pty` is absent, `BrokerArgs.no_pty`
        /// defaults to `false`. Guards against a regression where the field is
        /// accidentally initialized to `true`, which would silently engage
        /// STARTF_USESTDHANDLES on every spawn regardless of whether nono-cli
        /// requested the no-PTY path.
        #[test]
        fn parse_args_no_pty_absent_defaults_false() {
            let raw = argv(&[
                "--shell",
                r"C:\foo.exe",
                "--inherit-handle",
                "0x0000000000000100",
                "--cwd",
                r"C:\",
            ]);
            let parsed = parse_args(&raw).expect("parse without --no-pty must succeed");
            assert!(
                !parsed.no_pty,
                "BrokerArgs.no_pty must be false when --no-pty is absent"
            );
        }

        // -------------------------------------------------------------------
        // Plan 62-12: --app-container-name tests
        // -------------------------------------------------------------------

        /// Plan 62-12: `--app-container-name` is parsed into
        /// `BrokerArgs.app_container_name`. Pins the flag is recognised (not
        /// falling through to `unknown broker arg`) and that the value survives
        /// into the struct.
        #[test]
        fn parse_args_app_container_name_parsed() {
            let name = "nono.session.deadbeefcafebabe0123456789abcdef";
            let raw = argv(&[
                "--shell",
                r"C:\foo.exe",
                "--inherit-handle",
                "0x0000000000000100",
                "--inherit-handle",
                "0x0000000000000200",
                "--inherit-handle",
                "0x0000000000000300",
                "--no-pty",
                "--app-container-name",
                name,
                "--cwd",
                r"C:\",
            ]);
            let parsed =
                parse_args(&raw).expect("valid --app-container-name must parse without error");
            assert_eq!(
                parsed.app_container_name.as_deref(),
                Some(name),
                "BrokerArgs.app_container_name must equal the provided moniker"
            );
        }

        /// Plan 62-12 FAIL-CLOSED: `--no-pty` without `--app-container-name` MUST
        /// return Err. Spawning a non-AppContainer child means the WFP filter
        /// matches nothing (silent non-enforcement — the worst outcome, D4c).
        #[test]
        fn parse_args_no_pty_without_app_container_name_returns_error() {
            let raw = argv(&[
                "--shell",
                r"C:\foo.exe",
                "--inherit-handle",
                "0x0000000000000100",
                "--inherit-handle",
                "0x0000000000000200",
                "--inherit-handle",
                "0x0000000000000300",
                "--no-pty",
                "--cwd",
                r"C:\",
            ]);
            let Err(NonoError::SandboxInit(msg)) = parse_args(&raw) else {
                panic!(
                    "parse_args must return Err(SandboxInit) when --no-pty is set \
                     without --app-container-name (fail-closed WFP enforcement)"
                );
            };
            assert!(
                msg.contains("--no-pty") && msg.contains("--app-container-name"),
                "error message must name both --no-pty and --app-container-name; got: {msg}"
            );
        }

        /// Plan 62-12 FAIL-CLOSED: an empty `--app-container-name` value MUST
        /// return Err at parse time (derive_app_container_sid rejects empty
        /// monikers before any spawn).
        #[test]
        fn parse_args_empty_app_container_name_returns_error() {
            let raw = argv(&[
                "--shell",
                r"C:\foo.exe",
                "--inherit-handle",
                "0x0000000000000100",
                "--inherit-handle",
                "0x0000000000000200",
                "--inherit-handle",
                "0x0000000000000300",
                "--no-pty",
                "--app-container-name",
                "",
                "--cwd",
                r"C:\",
            ]);
            let Err(NonoError::SandboxInit(_)) = parse_args(&raw) else {
                panic!(
                    "parse_args must return Err(SandboxInit) for an empty --app-container-name value"
                );
            };
        }
    }

    /// Bug `broker-nopty-createproc-gle87` (2026-05-27) regression guard: the
    /// no-PTY stderr→stdout merge makes `nono-cli` pass a `--inherit-handle`
    /// list with a DUPLICATE handle (hStdOutput == hStdError). The broker's
    /// `PROC_THREAD_ATTRIBUTE_HANDLE_LIST` must gate each UNIQUE handle exactly
    /// once or `CreateProcessAsUserW` returns ERROR_INVALID_PARAMETER (87).
    /// These tests pin `dedup_handles_preserve_order` so the fix cannot silently
    /// regress back to the raw `args.inherit_handles.clone()` that caused 87.
    #[cfg(test)]
    #[allow(clippy::unwrap_used)]
    mod dedup_handles_tests {
        use super::*;

        fn h(v: usize) -> HANDLE {
            v as HANDLE
        }

        /// The production no-PTY shape: [stdin_read, stdout_write, stdout_write]
        /// (positions 1 and 2 aliased by the stderr→stdout merge). Dedup MUST
        /// collapse to the two UNIQUE handles in first-seen order, so the
        /// HANDLE_LIST passed to UpdateProcThreadAttribute has no duplicate.
        #[test]
        fn dedup_collapses_merged_stdout_stderr_duplicate() {
            let stdin_read = h(0x100);
            let stdout_write = h(0x200);
            let raw = vec![stdin_read, stdout_write, stdout_write];
            let deduped = dedup_handles_preserve_order(&raw);
            assert_eq!(
                deduped,
                vec![stdin_read, stdout_write],
                "merged-stdio HANDLE_LIST must dedup to the unique set in first-seen order \
                 (else CreateProcessAsUserW returns ERROR_INVALID_PARAMETER 87)"
            );
        }

        /// A list with no duplicates is returned unchanged (order preserved).
        /// Guards against the dedup accidentally reordering or dropping unique
        /// handles on the PTY path (which passes distinct handles).
        #[test]
        fn dedup_preserves_unique_list_unchanged() {
            let raw = vec![h(0xa), h(0xb), h(0xc)];
            let deduped = dedup_handles_preserve_order(&raw);
            assert_eq!(
                deduped,
                vec![h(0xa), h(0xb), h(0xc)],
                "a list with no duplicates must pass through unchanged in order"
            );
        }

        /// A single handle round-trips. Smallest valid HANDLE_LIST.
        #[test]
        fn dedup_single_handle_unchanged() {
            let raw = vec![h(0x42)];
            let deduped = dedup_handles_preserve_order(&raw);
            assert_eq!(deduped, vec![h(0x42)]);
        }
    }

    /// Plan 117-11 (D-21/D-23/D-02, T-117-05/T-117-02/T-117-21) + Phase 117
    /// review CR-03: pins the pure `broker_resume_gate` decision logic — the
    /// third and final D-21 gate insertion site — against synthetic probe
    /// results, no live spawned child required. Mirrors
    /// `decide_from_entries`'s testing pattern in
    /// `crates/nono-cli/src/exec_strategy_windows/attestation.rs`.
    #[cfg(test)]
    #[allow(clippy::unwrap_used)]
    mod broker_resume_gate_tests {
        use super::*;
        use nono::NonoError;

        const EXPECTED_SID: &str = "S-1-15-2-1-2-3";

        fn low_il() -> NonoResult<u32> {
            Ok(SECURITY_MANDATORY_LOW_RID)
        }

        fn medium_il() -> NonoResult<u32> {
            Ok(0x0000_2000)
        }

        fn probe_err() -> NonoError {
            NonoError::LayerAttestationFailed {
                layer: "synthetic".into(),
                reason: "synthetic".into(),
            }
        }

        /// CR-03.3: an empty wire contract is a MISCONFIGURATION, not
        /// "require nothing". The pre-fix pairing of `unwrap_or_default()`
        /// with an "empty list permits resume" gate turned an absent
        /// environment variable into a no-op gate (CLAUDE.md footgun #2).
        #[test]
        fn empty_required_layers_refuses_resume() {
            let decision = broker_resume_gate("", None, None, low_il());
            assert!(
                decision.is_err(),
                "an empty required-layers list must refuse resume (fail-closed), got {decision:?}"
            );
            assert!(broker_resume_gate("  ,  ", None, None, low_il()).is_err());
        }

        /// CR-03.2: a required layer this binary cannot attest must refuse
        /// resume rather than being silently ignored. The pre-fix gate
        /// matched only the literal `"AppContainerProfile"` and dropped
        /// every other name on the floor.
        #[test]
        fn unattestable_required_layer_refuses_resume() {
            let decision = broker_resume_gate("RestrictedToken", None, None, low_il());
            assert!(
                decision.is_err(),
                "a required layer outside BROKER_ATTESTABLE_LAYERS must refuse resume, \
                 got {decision:?}"
            );
        }

        /// CR-03.2: `MandatoryIntegrityLabel` — the layer
        /// `required_layers_for_broker()` emits on BOTH broker arms and the
        /// pre-fix gate ignored entirely — is now genuinely attested against
        /// the child token's integrity RID, and CAN return the negative.
        #[test]
        fn mandatory_integrity_label_is_attested_and_can_fail() {
            assert!(
                broker_resume_gate("MandatoryIntegrityLabel", None, None, low_il()).is_ok(),
                "a Low-IL child token must satisfy MandatoryIntegrityLabel"
            );
            assert!(
                broker_resume_gate("MandatoryIntegrityLabel", None, None, medium_il()).is_err(),
                "a Medium-IL child token must NOT satisfy MandatoryIntegrityLabel — this is \
                 the negative the pre-CR-01/CR-03 code could never produce"
            );
            assert!(
                broker_resume_gate("MandatoryIntegrityLabel", None, None, Err(probe_err()))
                    .is_err(),
                "a failed integrity probe must refuse resume (fail-closed)"
            );
        }

        /// D-21/D-22: when the wire contract requires `AppContainerProfile`
        /// and the probe is unconfirmed — either an authoritative "no SID
        /// present" (`Ok(None)`) or the probe call itself failing (`Err`) —
        /// resume must be refused.
        #[test]
        fn tightened_unconfirmed_app_container_probe_refuses_resume() {
            assert!(broker_resume_gate(
                "AppContainerProfile",
                Some(Ok(None)),
                Some(EXPECTED_SID),
                low_il()
            )
            .is_err());
            assert!(broker_resume_gate(
                "AppContainerProfile",
                Some(Err(probe_err())),
                Some(EXPECTED_SID),
                low_il()
            )
            .is_err());
        }

        /// T-117-21: a probe that positively confirms THE EXPECTED
        /// AppContainer SID permits resume — the genuine attestation
        /// Blocker-1 closes, on the real process.
        #[test]
        fn tightened_confirmed_app_container_probe_permits_resume() {
            assert!(broker_resume_gate(
                "AppContainerProfile",
                Some(Ok(Some(EXPECTED_SID.to_string()))),
                Some(EXPECTED_SID),
                low_il()
            )
            .is_ok());
        }

        /// WR-01: a child in a DIFFERENT AppContainer — one the WFP
        /// `ALE_USER_ID` filters are not scoped to — must not attest
        /// identically to the correct one.
        #[test]
        fn app_container_sid_must_match_the_expected_per_run_value() {
            let decision = broker_resume_gate(
                "AppContainerProfile",
                Some(Ok(Some("S-1-15-2-9-9-9".to_string()))),
                Some(EXPECTED_SID),
                low_il(),
            );
            assert!(
                decision.is_err(),
                "a foreign AppContainer SID must refuse resume, got {decision:?}"
            );
            // No expected value to compare against is also fail-closed.
            assert!(broker_resume_gate(
                "AppContainerProfile",
                Some(Ok(Some(EXPECTED_SID.to_string()))),
                None,
                low_il()
            )
            .is_err());
        }

        /// CR-03.1: requiring `AppContainerProfile` on a broker spawn shape
        /// that creates no AppContainer (the legacy/PTY arm, where
        /// `app_container_probe` is `None`) is a contract violation and
        /// refuses resume rather than passing vacuously.
        #[test]
        fn app_container_required_on_a_non_app_container_shape_refuses_resume() {
            assert!(broker_resume_gate("AppContainerProfile", None, None, low_il()).is_err());
        }

        /// The env var value is comma-separated and whitespace-tolerant, so
        /// `required_layers_for_broker`'s `join(",")` output (no spaces) and
        /// a hand-edited multi-value list (with spaces) both parse
        /// correctly.
        #[test]
        fn required_layers_list_is_comma_split_and_trimmed() {
            assert!(
                broker_resume_gate(
                    "MandatoryIntegrityLabel, AppContainerProfile ",
                    Some(Ok(Some(EXPECTED_SID.to_string()))),
                    Some(EXPECTED_SID),
                    low_il()
                )
                .is_ok(),
                "a whitespace-padded multi-value list must parse"
            );
            assert!(
                broker_resume_gate(
                    "MandatoryIntegrityLabel, AppContainerProfile ",
                    Some(Ok(None)),
                    Some(EXPECTED_SID),
                    low_il()
                )
                .is_err(),
                "AppContainerProfile embedded in a whitespace-padded list must still be \
                 recognized"
            );
        }

        /// Phase 117-12 (D-24): measures the broker-arm gate's real
        /// wall-clock cost — the real `nono::attestation` Win32 calls against
        /// a real process handle (`GetCurrentProcess()`) plus
        /// `broker_resume_gate`'s own pure decision logic. Not a
        /// bound-asserting benchmark (see
        /// `exec_strategy_windows/attestation.rs`'s identical D-24 timing
        /// test for the same reasoning) — produces a real number for the
        /// SPEC's Latency budget table's Broker-arm row.
        #[test]
        fn broker_resume_gate_latency_with_real_probes() {
            use nono::attestation::{probe_app_container_sid, probe_integrity_level};
            use windows_sys::Win32::System::Threading::GetCurrentProcess;

            let real_process = unsafe { GetCurrentProcess() };
            let start = std::time::Instant::now();
            let probe_result = probe_app_container_sid(real_process);
            let integrity = probe_integrity_level(real_process);
            let _ = broker_resume_gate(
                "AppContainerProfile,MandatoryIntegrityLabel",
                Some(probe_result),
                Some(EXPECTED_SID),
                integrity,
            );
            let elapsed = start.elapsed();
            eprintln!(
                "D-24 measured broker-arm gate cost (probe_app_container_sid + \
                 probe_integrity_level + broker_resume_gate, real GetCurrentProcess() \
                 handle): {elapsed:?}"
            );
            assert!(
                elapsed < std::time::Duration::from_millis(250),
                "broker-arm gate took {elapsed:?}, exceeding the generous 250ms sanity bound"
            );
        }
    }

    /// Plan 117-11 Warning-10 fix: RAII guard that saves
    /// `NONO_BROKER_REQUIRED_LAYERS`'s prior value on construction and
    /// restores it (or removes the var if it was previously absent) in
    /// `Drop`, so test env-var mutation cannot leak across the shared
    /// `--test-threads=1` process even on a panicking assertion — per
    /// CLAUDE.md's "Environment variables in tests" save/restore rule
    /// (T-117-23).
    #[cfg(test)]
    struct EnvVarGuard {
        key: &'static str,
        prior: Option<String>,
    }

    // `clippy.toml`'s workspace-wide `disallowed-methods` entry for
    // `std::env::{set_var,remove_var}` points callers at
    // `crate::test_env::EnvVarGuard` (`crates/nono-cli/src/test_env.rs`) —
    // unusable here: `nono-cli` is a binary-only crate with no `[lib]`
    // target, so `nono-shell-broker` cannot depend on it (same crate-
    // boundary constraint the module-level doc comment on
    // `app_container_resume_gate` describes for `BROKER_REQUIRED_LAYERS_ENV_VAR`).
    // This `EnvVarGuard` IS this crate's own local equivalent safe wrapper
    // (mirrors `nono-cli`'s `#[allow(clippy::disallowed_methods)]` idiom on
    // its own guard's impl blocks) — save/restore-disciplined per CLAUDE.md's
    // "Environment variables in tests" rule (T-117-23, Warning-10 fix).
    #[cfg(test)]
    #[allow(clippy::disallowed_methods)]
    impl EnvVarGuard {
        /// Sets `key` to `value`, saving whatever was previously there
        /// (including "nothing") so `Drop` can restore it exactly.
        fn set(key: &'static str, value: &str) -> Self {
            let prior = std::env::var(key).ok();
            std::env::set_var(key, value);
            Self { key, prior }
        }

        /// Removes `key`, saving whatever was previously there so `Drop`
        /// can restore it exactly (a no-op restore if it was already
        /// absent).
        fn unset(key: &'static str) -> Self {
            let prior = std::env::var(key).ok();
            std::env::remove_var(key);
            Self { key, prior }
        }
    }

    #[cfg(test)]
    #[allow(clippy::disallowed_methods)]
    impl Drop for EnvVarGuard {
        fn drop(&mut self) {
            // Restores on every exit path, including panic (Warning-10 fix).
            match &self.prior {
                Some(value) => std::env::set_var(self.key, value),
                None => std::env::remove_var(self.key),
            }
        }
    }

    /// Plan 117-11 Behavior 1/2: exercises the real
    /// `NONO_BROKER_REQUIRED_LAYERS` env-var read path (the exact call
    /// `run()` makes) via the Drop-restoring [`EnvVarGuard`], feeding the
    /// result into [`app_container_resume_gate`] alongside a synthetic
    /// probe result — no live spawned child required, but the env-var
    /// plumbing itself is real, not mocked.
    #[cfg(test)]
    #[allow(clippy::unwrap_used)]
    mod env_wire_contract_tests {
        use super::*;

        const ENV_VAR: &str = "NONO_BROKER_REQUIRED_LAYERS";

        /// Behavior 1: with `NONO_BROKER_REQUIRED_LAYERS` set to
        /// `"AppContainerProfile"` and an unconfirmed probe, the gate
        /// refuses resume — the broker terminates the suspended child and
        /// returns `Err` before `ResumeThread` (verified at the `run()`
        /// call site: `broker_resume_gate`'s `Err` is the exact and only
        /// condition under which `run()` terminates the child instead of
        /// resuming it).
        #[test]
        fn required_layers_env_var_tightens_the_gate() {
            let _guard = EnvVarGuard::set(ENV_VAR, "AppContainerProfile");
            let raw = std::env::var(ENV_VAR).expect("guard just set it");
            assert_eq!(raw, "AppContainerProfile");
            assert!(
                broker_resume_gate(&raw, Some(Ok(None)), Some("S-1-15-2-1"), Ok(0x1000)).is_err(),
                "an unconfirmed probe must refuse resume when the env var requires \
                 AppContainerProfile"
            );
        }

        /// Phase 117 review CR-03.3: with `NONO_BROKER_REQUIRED_LAYERS`
        /// unset, `run()` refuses to resume at all — an absent wire contract
        /// is a misconfiguration, not permission to skip attestation. The
        /// pre-fix `unwrap_or_default()` turned the absent variable into
        /// `""`, which the gate read as "require nothing".
        #[test]
        fn absent_required_layers_env_var_is_fail_closed() {
            let _guard = EnvVarGuard::unset(ENV_VAR);
            let raw = std::env::var(ENV_VAR);
            assert!(raw.is_err(), "the guard must have removed the variable");
            // This is the exact shape `run()` uses: the read itself is the
            // fail-closed point, and the empty string a lenient read would
            // have produced is ALSO refused by the gate.
            assert!(
                broker_resume_gate("", None, None, Ok(0x1000)).is_err(),
                "an absent/empty required-layers env var must refuse resume (fail-closed)"
            );
        }
    }

    /// Phase 118 Plan 06 (D-15/D-27): the broker's own 14-row census,
    /// receipt-record shape, and D-14 sentinel round-trip.
    #[cfg(test)]
    #[allow(clippy::unwrap_used)]
    mod broker_receipt_tests {
        use super::*;

        fn sample_receipt() -> nono::EnforcementReceipt {
            nono::EnforcementReceipt {
                schema_version: nono::RECEIPT_SCHEMA_VERSION,
                session_id: "test-session".to_string(),
                pid: 4242,
                entry_path: nono::EntryPath::Broker,
                token_arm: None,
                outcome: nono::SessionOutcome::Ran,
                layers: nono::LayerId::ALL
                    .iter()
                    .map(|&id| nono::LayerReceiptRow {
                        id,
                        status: nono::LayerAttestationStatus::Confirmed,
                    })
                    .collect(),
            }
        }

        /// D-27: a `LayerId` named in NEITHER wire-contract channel — a
        /// version-skewed nono-cli/nono-shell-broker pair is the real-world
        /// shape this proves safe for — must classify `Unconfirmed`, never
        /// be silently dropped from the 14-row census. Uses a REAL
        /// `LayerId` (`RestrictedToken`) that is genuinely absent from both
        /// test strings.
        #[test]
        fn unrecognized_row_classifies_unconfirmed_never_dropped() {
            let census = broker_census(
                "AppContainerProfile",
                "MandatoryIntegrityLabel",
                &None,
                None,
                &Ok(0x1000),
            );
            assert_eq!(
                census.len(),
                14,
                "the census must always name all 14 rows, never a filtered subset"
            );
            let row = census
                .iter()
                .find(|r| r.id == nono::LayerId::RestrictedToken)
                .expect("RestrictedToken must be present in the census output");
            assert_eq!(
                row.status,
                nono::LayerAttestationStatus::Unconfirmed,
                "a row named in neither wire-contract channel must fail toward Unconfirmed, \
                 not be silently dropped or promoted to Confirmed/NotApplicable"
            );
        }

        #[test]
        fn not_applicable_channel_row_classifies_not_applicable() {
            let census = broker_census(
                "",
                "AppContainerProfile,MandatoryIntegrityLabel",
                &None,
                None,
                &Ok(0x1000),
            );
            let row = census
                .iter()
                .find(|r| r.id == nono::LayerId::AppContainerProfile)
                .expect("present");
            assert_eq!(row.status, nono::LayerAttestationStatus::NotApplicable);
        }

        #[test]
        fn required_app_container_profile_confirms_only_when_sid_matches_expected() {
            let matching = broker_census(
                "AppContainerProfile",
                "",
                &Some(Ok(Some("S-1-15-2-1".to_string()))),
                Some("S-1-15-2-1"),
                &Ok(0x1000),
            );
            let row = matching
                .iter()
                .find(|r| r.id == nono::LayerId::AppContainerProfile)
                .unwrap();
            assert_eq!(row.status, nono::LayerAttestationStatus::Confirmed);

            let mismatching = broker_census(
                "AppContainerProfile",
                "",
                &Some(Ok(Some("S-1-15-2-1".to_string()))),
                Some("S-1-15-2-999"),
                &Ok(0x1000),
            );
            let row = mismatching
                .iter()
                .find(|r| r.id == nono::LayerId::AppContainerProfile)
                .unwrap();
            assert_eq!(
                row.status,
                nono::LayerAttestationStatus::Unconfirmed,
                "an AppContainer SID present but not matching the per-run expected SID must \
                 not classify Confirmed"
            );
        }

        #[test]
        fn required_mandatory_integrity_label_confirms_at_or_below_low_rid() {
            let census = broker_census(
                "MandatoryIntegrityLabel",
                "",
                &None,
                None,
                &Ok(SECURITY_MANDATORY_LOW_RID),
            );
            let row = census
                .iter()
                .find(|r| r.id == nono::LayerId::MandatoryIntegrityLabel)
                .unwrap();
            assert_eq!(row.status, nono::LayerAttestationStatus::Confirmed);

            let census_medium =
                broker_census("MandatoryIntegrityLabel", "", &None, None, &Ok(0x2000));
            let row2 = census_medium
                .iter()
                .find(|r| r.id == nono::LayerId::MandatoryIntegrityLabel)
                .unwrap();
            assert_eq!(row2.status, nono::LayerAttestationStatus::Unconfirmed);
        }

        /// Phase 118 review WR-02: when a layer name appears on BOTH wire
        /// channels — a malformed contract this consumer cannot rule out,
        /// since the two arrive as independent unvalidated env strings — the
        /// census must resolve RESTRICTIVELY and report the layer's probed
        /// status, never `NotApplicable`.
        ///
        /// RCPT-03 requires that an unattested layer can never be read as an
        /// attested one. Reporting a required-but-unconfirmed layer as "not
        /// expected in this configuration" is exactly that misreading, so
        /// this pins the resolution order rather than trusting the producer's
        /// partition to hold on the wire.
        #[test]
        fn overlapping_wire_channels_resolve_restrictively_never_not_applicable() {
            // MandatoryIntegrityLabel on BOTH channels, with an integrity
            // probe reporting MEDIUM (0x2000) — i.e. NOT the Low-IL the
            // layer requires, so its honest probed status is `Unconfirmed`.
            let census = broker_census(
                "MandatoryIntegrityLabel",
                "MandatoryIntegrityLabel",
                &None,
                None,
                &Ok(0x2000),
            );
            let row = census
                .iter()
                .find(|r| r.id == nono::LayerId::MandatoryIntegrityLabel)
                .expect("census must carry a row per LayerId");
            assert_eq!(
                row.status,
                nono::LayerAttestationStatus::Unconfirmed,
                "an overlapping layer must report its PROBED status; reporting NotApplicable \
                 would let an unconfirmed layer read as 'not expected in this configuration' \
                 (RCPT-03)"
            );
            assert_ne!(
                row.status,
                nono::LayerAttestationStatus::NotApplicable,
                "NotApplicable on an overlap is the WR-02 defect"
            );

            // Control: not-applicable ALONE (no overlap) still resolves to
            // NotApplicable, so the fix narrows only the overlap case and
            // does not break the ordinary partitioned contract.
            let clean = broker_census("", "MandatoryIntegrityLabel", &None, None, &Ok(0x2000));
            let clean_row = clean
                .iter()
                .find(|r| r.id == nono::LayerId::MandatoryIntegrityLabel)
                .expect("census must carry a row per LayerId");
            assert_eq!(
                clean_row.status,
                nono::LayerAttestationStatus::NotApplicable,
                "a cleanly-partitioned not-applicable layer must still report NotApplicable"
            );
        }

        /// D-10/Plan 118-09: this crate's hand-rolled `BrokerReceiptRecord`
        /// field names must match `receipt_sink.rs`'s `ReceiptRecord` shape
        /// byte-for-byte, so the future `nono receipt` command family can
        /// read either writer's output with one code path.
        #[test]
        fn broker_receipt_record_field_names_match_receipt_sink_shape() {
            let receipt = sample_receipt();
            let leaf_hash = nono::hash_receipt_event(b"{}");
            let record = BrokerReceiptRecord {
                sequence: 0,
                prev_head: None,
                leaf_hash,
                chain_head: nono::hash_receipt_chain(None, &leaf_hash),
                receipt: &receipt,
            };
            let json = serde_json::to_value(&record).expect("record must serialize");
            let obj = json
                .as_object()
                .expect("record must serialize to a JSON object");
            let mut keys: Vec<&str> = obj.keys().map(String::as_str).collect();
            keys.sort_unstable();
            assert_eq!(
                keys,
                vec![
                    "chain_head",
                    "leaf_hash",
                    "prev_head",
                    "receipt",
                    "sequence"
                ],
                "field names must match receipt_sink.rs's ReceiptRecord shape byte-for-byte"
            );
        }

        #[test]
        fn broker_receipt_writer_chains_two_records_and_recomputes_from_disk() {
            let sink_dir = tempfile::tempdir().expect("tempdir");
            let mut writer = BrokerReceiptWriter::new("test-broker-session", sink_dir.path())
                .expect("writer must construct");

            let receipt_a = sample_receipt();
            let mut receipt_b = sample_receipt();
            receipt_b.outcome = nono::SessionOutcome::Refused;

            writer.write_receipt(&receipt_a).expect("write 1");
            writer.write_receipt(&receipt_b).expect("write 2");

            let contents = std::fs::read_to_string(&writer.file_path).expect("read sink file");
            let lines: Vec<&str> = contents.lines().collect();
            assert_eq!(lines.len(), 2, "expected exactly 2 JSONL records");

            let record_a: serde_json::Value =
                serde_json::from_str(lines[0]).expect("parse record 1");
            let record_b: serde_json::Value =
                serde_json::from_str(lines[1]).expect("parse record 2");
            assert_eq!(record_a["sequence"], 0);
            assert!(record_a["prev_head"].is_null());
            assert_eq!(record_b["sequence"], 1);
            assert_eq!(record_b["prev_head"], record_a["chain_head"]);

            // Recompute the chain independently from the on-disk leaf
            // hashes and confirm it matches what was stored — the
            // fail-closed recompute-and-compare shape `nono receipt verify`
            // will use later (D-10).
            let leaf_a: nono::undo::ContentHash =
                serde_json::from_value(record_a["leaf_hash"].clone()).expect("parse leaf hash");
            let recomputed_head_a = nono::hash_receipt_chain(None, &leaf_a);
            let stored_head_a: nono::undo::ContentHash =
                serde_json::from_value(record_a["chain_head"].clone()).expect("parse chain head");
            assert_eq!(recomputed_head_a, stored_head_a);
        }

        /// Phase 118 review CR-02: a SECOND, independently-constructed
        /// [`BrokerReceiptWriter`] over an EXISTING segment must resume the
        /// chain (`sequence: 1`, `prev_head` = the first writer's
        /// `chain_head`) rather than restarting at genesis — exactly the
        /// broker's own `Ran`-then-`ResumeThread`-fails corrective-record
        /// path exercises in production (`record_broker_receipt` constructs
        /// a fresh `BrokerReceiptWriter` on EVERY call). The test above
        /// reuses one writer for both writes and therefore cannot catch this.
        #[test]
        fn second_broker_writer_over_existing_segment_resumes_the_chain() {
            let sink_dir = tempfile::tempdir().expect("tempdir");
            let session_id = "test-broker-session-tworiters";

            let mut writer_1 = BrokerReceiptWriter::new(session_id, sink_dir.path())
                .expect("writer 1 must construct");
            // Plan 126.1-77: resume is bound to the session, so the records
            // name the writer's session.
            let mut receipt_a = sample_receipt();
            receipt_a.session_id = session_id.to_string();
            writer_1.write_receipt(&receipt_a).expect("write 1");
            drop(writer_1);

            let mut writer_2 = BrokerReceiptWriter::new(session_id, sink_dir.path())
                .expect("writer 2 must construct");
            let mut receipt_b = receipt_a.clone();
            receipt_b.outcome = nono::SessionOutcome::Refused;
            writer_2.write_receipt(&receipt_b).expect("write 2");

            let contents = std::fs::read_to_string(&writer_2.file_path).expect("read sink file");
            let lines: Vec<&str> = contents.lines().collect();
            assert_eq!(lines.len(), 2, "expected exactly 2 JSONL records");

            let record_a: serde_json::Value =
                serde_json::from_str(lines[0]).expect("parse record 1");
            let record_b: serde_json::Value =
                serde_json::from_str(lines[1]).expect("parse record 2");
            assert_eq!(record_a["sequence"], 0);
            assert!(record_a["prev_head"].is_null());
            assert_eq!(
                record_b["sequence"], 1,
                "a second writer over an existing segment must resume sequence, not restart at 0"
            );
            assert_eq!(
                record_b["prev_head"], record_a["chain_head"],
                "a second writer's prev_head must chain from the first writer's chain_head"
            );
        }

        /// Phase 118 review CR-02: fail CLOSED when an existing segment's
        /// tail cannot be parsed, mirroring `receipt_sink.rs`'s identical
        /// fail-closed test.
        #[test]
        fn new_broker_writer_rejects_a_segment_with_an_unparseable_tail_record() {
            let sink_dir = tempfile::tempdir().expect("tempdir");
            let file_path = sink_dir.path().join("test-broker-corrupt.broker.jsonl");
            std::fs::write(&file_path, b"{ this is not valid JSON at all\n")
                .expect("seed corrupt file");

            let err = BrokerReceiptWriter::new("test-broker-corrupt", sink_dir.path())
                .expect_err("a segment with an unparseable tail must be rejected, not restarted");
            assert!(matches!(err, NonoError::Snapshot(_)));
        }

        /// Regression guard for debug session `broker-receipt-not-written`
        /// (RCPT-01), the FAIL-CLOSED half.
        ///
        /// The defect was that this resolver read `%PROGRAMDATA%` — a variable
        /// `nono-cli` deliberately rewrites to the confined child's
        /// sandbox-local redirect before handing the environment to this
        /// binary. The fix moves the base onto argv, and the absent case must
        /// therefore REFUSE rather than fall back to the environment or to a
        /// `C:\ProgramData` literal. A fallback here would silently reinstate
        /// the original defect on any launcher that forgot the flag.
        #[test]
        fn broker_receipt_sink_dir_fails_closed_without_an_argv_supplied_base() {
            let err = broker_receipt_sink_dir(None)
                .expect_err("an absent --receipt-sink-base must fail closed, never fall back");
            let NonoError::Snapshot(msg) = err else {
                panic!("expected NonoError::Snapshot for an absent receipt sink base");
            };
            assert!(
                msg.contains("--receipt-sink-base"),
                "the refusal must name the missing flag so the operator can act on it: {msg}"
            );
        }

        /// CLAUDE.md Path Handling: a relative base is a redirection vector.
        #[test]
        fn broker_receipt_sink_dir_rejects_a_relative_base() {
            let err = broker_receipt_sink_dir(Some(std::path::Path::new(r"relative\programdata")))
                .expect_err("a relative receipt sink base must be rejected");
            assert!(matches!(err, NonoError::Snapshot(_)));
        }

        /// Phase 118 review CR-04, retained as defense in depth after the base
        /// moved to argv: a base the CURRENT user owns is, by definition, one
        /// that user could have created — exactly the redirection shape that
        /// produced this bug (`<workdir>\.nono-runtime\programdata`). The
        /// broker re-validates even though `nono.exe` already did.
        #[test]
        fn broker_receipt_sink_dir_rejects_a_base_owned_by_the_current_user() {
            let dir = tempfile::tempdir().expect("tempdir");
            let err = broker_receipt_sink_dir(Some(dir.path())).expect_err(
                "a user-owned base is not the machine-wide ProgramData root and must be refused",
            );
            let NonoError::Snapshot(msg) = err else {
                panic!("expected NonoError::Snapshot for a user-owned receipt sink base");
            };
            assert!(
                msg.contains("owned by the current user"),
                "the refusal must explain the ownership signal: {msg}"
            );
        }

        /// D-15 shape: the broker joins `nono\receipts` onto the base itself
        /// (never shared code with `receipt_sink.rs`, byte-identical result).
        /// Skipped when the host's real ProgramData root cannot be validated —
        /// the assertion is on the JOIN, and the ownership rules are pinned by
        /// the three tests above.
        #[test]
        fn broker_receipt_sink_dir_joins_nono_receipts_onto_a_validated_base() {
            let base = std::path::Path::new(r"C:\ProgramData");
            match broker_receipt_sink_dir(Some(base)) {
                // Plan 126.1-60: the known folder (long form) is joined, never
                // the argv spelling.
                Ok(dir) => assert_eq!(
                    dir,
                    nono::long_path_name(&nono::known_folder_program_data().unwrap())
                        .unwrap()
                        .join("nono")
                        .join("receipts")
                ),
                Err(e) => eprintln!(
                    "skipping join assertion: this host's C:\\ProgramData did not validate: {e}"
                ),
            }
        }

        #[test]
        fn ensure_broker_receipt_sink_guarded_applies_label_even_with_no_sid() {
            let dir = tempfile::tempdir().expect("tempdir");
            ensure_broker_receipt_sink_guarded(dir.path(), None)
                .expect("guard must apply the mandatory label unconditionally");
            // Plan 126.1-74: the Medium NO_WRITE_UP label.
            assert_eq!(
                nono::low_integrity_label_and_mask(dir.path()),
                Some((0x2000, 0x1)),
                "the Medium NO_WRITE_UP label must be applied even when no package SID was \
                 minted"
            );
        }

        /// D-14 half 2 (sentinel round-trip), THIRD producer, class
        /// coverage (RESEARCH.md's three-audit-questions discipline): the
        /// broker's closest analog to the CLI's `expected_session_sid` and
        /// the daemon's `expected_package_sid` sentinel-injection points is
        /// the PROBED (not merely expected/compared) AppContainer package
        /// SID string — arguably higher-risk since it originates from a
        /// live OS probe, not a caller-supplied comparison value.
        ///
        /// Negative-control demonstration (per this plan's required
        /// evidence, NOT committed — see `118-06-SUMMARY.md`): a temporary
        /// `raw_app_container_sid: String` field was added to
        /// `EnforcementReceipt`, populated verbatim from
        /// `app_container_probe`, and this test re-run to confirm it FAILS
        /// before the field was reverted.
        #[test]
        fn sentinel_seeded_app_container_sid_never_leaks_into_the_serialized_broker_receipt() {
            const SENTINEL: &str = "S-1-15-2-1-SENTINEL-BROKER-4f1a";
            let census = broker_census(
                "AppContainerProfile,MandatoryIntegrityLabel",
                "",
                &Some(Ok(Some(SENTINEL.to_string()))),
                Some(SENTINEL),
                &Ok(0x1000),
            );
            let receipt = nono::EnforcementReceipt {
                schema_version: nono::RECEIPT_SCHEMA_VERSION,
                session_id: "sentinel-session".to_string(),
                pid: 4242,
                entry_path: nono::EntryPath::Broker,
                token_arm: None,
                outcome: nono::SessionOutcome::Ran,
                layers: census,
            };
            let json = serde_json::to_string(&receipt).expect("receipt must serialize");
            assert!(
                !json.contains("SENTINEL-BROKER-4f1a"),
                "the sentinel-seeded AppContainer SID must never appear in a serialized \
                 broker receipt: {json}"
            );
        }
    }

    /// Phase 118 verifier gap-closure (CR-05, third producer): `nono-cli`'s
    /// `receipt_sink::SinkSidGuard` got these three regression tests
    /// (`sink_sid_guard_revokes_its_own_deny_ace_on_drop`,
    /// `..._drop_never_touches_a_different_sids_deny_ace`,
    /// `..._drop_is_a_safe_no_op_when_nothing_was_ever_applied` in
    /// `receipt_sink.rs`); this crate's hand-rolled `BrokerSinkSidGuard`
    /// mirror gets the identical coverage below, plus the N-guards class
    /// assertion CR-05 itself suggested and which was never added on the
    /// `nono-cli` side.
    #[cfg(test)]
    #[allow(clippy::unwrap_used)]
    mod sink_sid_guard_tests {
        use super::*;
        use windows_sys::Win32::Foundation::LocalFree;
        use windows_sys::Win32::Security::Authorization::{
            ConvertStringSidToSidW, GetNamedSecurityInfoW, SE_FILE_OBJECT,
        };
        use windows_sys::Win32::Security::{
            EqualSid, GetAce, ACCESS_DENIED_ACE, ACL, DACL_SECURITY_INFORMATION,
            PSECURITY_DESCRIPTOR, PSID,
        };
        use windows_sys::Win32::System::SystemServices::ACCESS_DENIED_ACE_TYPE;

        // Synthetic package-SID-shaped strings for tests (mirrors the
        // "S-1-15-2-*" fixtures in `broker_receipt_tests` above). Pre-exist
        // in NO real ACE.
        const TEST_PACKAGE_SID: &str = "S-1-15-2-1-2-3-4-5-6-7-8-1";
        const TEST_OTHER_PACKAGE_SID: &str = "S-1-15-2-9-9-9-9-9-9-9-9-9";

        /// Returns `true` iff `path`'s DACL contains a DENY-type ACE for
        /// `sid`. Mirrors `receipt_sink.rs`'s test helper of the same shape
        /// byte-for-byte (explicit `AceType == ACCESS_DENIED_ACE_TYPE` check
        /// before reading the embedded SID — the Phase 118 Plan 02 fix to
        /// the core crate's own test helper).
        fn dacl_contains_deny_ace_for_sid(path: &std::path::Path, sid: &str) -> bool {
            let wide_path: Vec<u16> = path
                .as_os_str()
                .encode_wide()
                .chain(std::iter::once(0))
                .collect();
            let wide_sid: Vec<u16> = sid.encode_utf16().chain(std::iter::once(0)).collect();

            let mut want_sid: PSID = std::ptr::null_mut();
            // SAFETY: valid nul-terminated UTF-16 SID string + valid out-pointer.
            let ok = unsafe { ConvertStringSidToSidW(wide_sid.as_ptr(), &mut want_sid) };
            assert!(ok != 0 && !want_sid.is_null(), "parse test SID");

            let mut dacl: *mut ACL = std::ptr::null_mut();
            let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
            // SAFETY: valid path buffer + valid out-pointers; SD freed below.
            let status = unsafe {
                GetNamedSecurityInfoW(
                    wide_path.as_ptr(),
                    SE_FILE_OBJECT,
                    DACL_SECURITY_INFORMATION,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    &mut dacl,
                    std::ptr::null_mut(),
                    &mut sd,
                )
            };
            assert_eq!(status, 0, "GetNamedSecurityInfoW(DACL) must succeed");

            let mut found = false;
            if !dacl.is_null() {
                // SAFETY: `dacl` points into the SD we own until LocalFree below.
                let ace_count = unsafe { (*dacl).AceCount };
                for index in 0..ace_count {
                    let mut ace = std::ptr::null_mut();
                    // SAFETY: `dacl` is valid; `ace` is a valid out-pointer.
                    let got = unsafe { GetAce(dacl, u32::from(index), &mut ace) };
                    if got == 0 || ace.is_null() {
                        continue;
                    }
                    // SAFETY: `ace` was populated by GetAce above.
                    let header =
                        unsafe { &*(ace as *const windows_sys::Win32::Security::ACE_HEADER) };
                    if u32::from(header.AceType) != ACCESS_DENIED_ACE_TYPE {
                        continue;
                    }
                    // SAFETY: AceType checked above; bytes are an ACCESS_DENIED_ACE.
                    let ace_sid = unsafe {
                        (&(*(ace as *const ACCESS_DENIED_ACE)).SidStart) as *const u32 as PSID
                    };
                    // SAFETY: both SIDs are valid for the duration of the call.
                    if unsafe { EqualSid(ace_sid, want_sid) } != 0 {
                        found = true;
                        break;
                    }
                }
            }

            // SAFETY: both allocations came from Win32 and must be LocalFree'd.
            unsafe {
                if !want_sid.is_null() {
                    let _ = LocalFree(want_sid as _);
                }
                if !sd.is_null() {
                    let _ = LocalFree(sd as _);
                }
            }
            found
        }

        /// Helper for the class-assertion test below: the raw ACE count on
        /// `path`'s current DACL, independent of any particular SID.
        fn current_dacl_ace_count(path: &std::path::Path) -> u32 {
            let wide_path: Vec<u16> = path
                .as_os_str()
                .encode_wide()
                .chain(std::iter::once(0))
                .collect();
            let mut dacl: *mut ACL = std::ptr::null_mut();
            let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
            // SAFETY: valid path buffer + valid out-pointers; SD freed below.
            let status = unsafe {
                GetNamedSecurityInfoW(
                    wide_path.as_ptr(),
                    SE_FILE_OBJECT,
                    DACL_SECURITY_INFORMATION,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    &mut dacl,
                    std::ptr::null_mut(),
                    &mut sd,
                )
            };
            assert_eq!(status, 0, "GetNamedSecurityInfoW(DACL) must succeed");
            let count = if dacl.is_null() {
                0
            } else {
                // SAFETY: `dacl` points into the SD we own until LocalFree below.
                u32::from(unsafe { (*dacl).AceCount })
            };
            // SAFETY: `sd` came from Win32 and must be LocalFree'd.
            unsafe {
                if !sd.is_null() {
                    let _ = LocalFree(sd as _);
                }
            }
            count
        }

        /// CR-05 (third producer): a session's own DENY ACE is present while
        /// its `BrokerSinkSidGuard` is alive, and GONE once the guard drops —
        /// proving the guard actually performs the missing revoke
        /// `ensure_broker_receipt_sink_guarded` never did on its own.
        #[test]
        fn broker_sink_sid_guard_revokes_its_own_deny_ace_on_drop() {
            let dir = tempfile::tempdir().expect("tempdir");
            let path = dir.path();

            ensure_broker_receipt_sink_guarded(path, Some(TEST_PACKAGE_SID))
                .expect("guard must apply");
            assert!(
                dacl_contains_deny_ace_for_sid(path, TEST_PACKAGE_SID),
                "sink dir DACL must contain the session's DENY ACE while the session is live"
            );

            {
                let _guard =
                    BrokerSinkSidGuard::new(path.to_path_buf(), TEST_PACKAGE_SID.to_string());
                assert!(
                    dacl_contains_deny_ace_for_sid(path, TEST_PACKAGE_SID),
                    "the ACE must still be present for the guard's entire lifetime"
                );
            }
            // `_guard` has dropped here.

            assert!(
                !dacl_contains_deny_ace_for_sid(path, TEST_PACKAGE_SID),
                "CR-05: the session's own DENY ACE must be revoked once its BrokerSinkSidGuard \
                 drops (this is the regression this fix closes — without it, the ACE \
                 accumulates forever)"
            );
        }

        /// CR-05 rule 1 (own-only): revoking THIS session's package SID must
        /// never touch a DIFFERENT SID's pre-existing DENY ACE on the same
        /// shared directory — simulating a concurrent broker session (or a
        /// CLI/daemon session sharing the same sink) whose guard has not yet
        /// run. Without this test, an implementation that (incorrectly)
        /// walked the whole DACL revoking every deny ACE it found would pass
        /// the drop-on-revoke test above while silently un-guarding every
        /// OTHER session sharing the directory.
        #[test]
        fn broker_sink_sid_guard_drop_never_touches_a_different_sids_deny_ace() {
            let dir = tempfile::tempdir().expect("tempdir");
            let path = dir.path();

            // Simulate a different session's own, still-live DENY ACE.
            ensure_broker_receipt_sink_guarded(path, Some(TEST_OTHER_PACKAGE_SID))
                .expect("other session's guard must apply");
            // This session's own DENY ACE, on the same directory.
            ensure_broker_receipt_sink_guarded(path, Some(TEST_PACKAGE_SID))
                .expect("this session's guard must apply");

            assert!(dacl_contains_deny_ace_for_sid(path, TEST_OTHER_PACKAGE_SID));
            assert!(dacl_contains_deny_ace_for_sid(path, TEST_PACKAGE_SID));

            drop(BrokerSinkSidGuard::new(
                path.to_path_buf(),
                TEST_PACKAGE_SID.to_string(),
            ));

            assert!(
                !dacl_contains_deny_ace_for_sid(path, TEST_PACKAGE_SID),
                "this session's own ACE must be gone after its guard drops"
            );
            assert!(
                dacl_contains_deny_ace_for_sid(path, TEST_OTHER_PACKAGE_SID),
                "own-only (CR-05 rule 1): a DIFFERENT session's DENY ACE must SURVIVE this \
                 guard's drop — this guard must revoke ONLY the SID it was constructed with"
            );
        }

        /// Safe-no-op proof: constructing (and immediately dropping) a guard
        /// for a SID that was NEVER granted an ACE must be a safe no-op,
        /// never an error and never a panic (D-04: a revoke-time failure only
        /// warns). This independently confirms `BrokerSinkSidGuard::new` is a
        /// pure constructor with no apply side effect of its own — without
        /// it, a same-shaped defect (revoking by walking the DACL instead of
        /// by exact SID) would still pass the own-only test above.
        #[test]
        fn broker_sink_sid_guard_drop_is_a_safe_no_op_when_nothing_was_ever_applied() {
            let dir = tempfile::tempdir().expect("tempdir");
            let path = dir.path();
            assert!(!dacl_contains_deny_ace_for_sid(path, TEST_PACKAGE_SID));

            drop(BrokerSinkSidGuard::new(
                path.to_path_buf(),
                TEST_PACKAGE_SID.to_string(),
            ));

            assert!(!dacl_contains_deny_ace_for_sid(path, TEST_PACKAGE_SID));
        }

        /// CR-05's own suggested class assertion, NOT added on the
        /// `nono-cli` side: applying N DISTINCT package SIDs and dropping
        /// their guards must leave the DACL's ACE count exactly where it
        /// started — proving the guard is a true per-SID apply/revoke round
        /// trip at scale, not merely correct for a single SID in isolation.
        #[test]
        fn n_distinct_sink_sid_guards_leave_the_ace_count_where_it_started() {
            let dir = tempfile::tempdir().expect("tempdir");
            let path = dir.path();

            let baseline_ace_count = current_dacl_ace_count(path);

            let sids: Vec<String> = (0..8)
                .map(|i| format!("S-1-15-2-100-200-300-400-500-600-700-{i}"))
                .collect();

            for sid in &sids {
                ensure_broker_receipt_sink_guarded(path, Some(sid.as_str()))
                    .unwrap_or_else(|e| panic!("guard must apply for {sid}: {e}"));
                assert!(
                    dacl_contains_deny_ace_for_sid(path, sid),
                    "DENY ACE for {sid} must be present immediately after applying it"
                );
            }
            assert_eq!(
                current_dacl_ace_count(path),
                baseline_ace_count + sids.len() as u32,
                "the DACL must carry exactly one new ACE per distinct SID applied"
            );

            for sid in &sids {
                drop(BrokerSinkSidGuard::new(path.to_path_buf(), sid.clone()));
            }

            for sid in &sids {
                assert!(
                    !dacl_contains_deny_ace_for_sid(path, sid),
                    "DENY ACE for {sid} must be gone after its guard drops"
                );
            }
            assert_eq!(
                current_dacl_ace_count(path),
                baseline_ace_count,
                "CR-05 class assertion: N distinct SIDs applied then revoked must leave the \
                 DACL's ACE count exactly where it started — never growing without bound"
            );
        }
    }

    /// Phase 126.1 plan 46 (R4-B-CR-01): the broker's hardened-sink mirror
    /// gets the plan-45 tests of the CLI model it mirrors.
    #[cfg(test)]
    #[allow(clippy::unwrap_used)]
    mod hardened_sink_mirror_tests {
        use super::*;

        const TEST_PACKAGE_SID: &str = "S-1-15-2-46-46-46-46-46-46-46-1";

        fn sample_receipt() -> nono::EnforcementReceipt {
            nono::EnforcementReceipt {
                schema_version: nono::RECEIPT_SCHEMA_VERSION,
                session_id: "mirror-session".to_string(),
                pid: 4646,
                entry_path: nono::EntryPath::Broker,
                token_arm: None,
                outcome: nono::SessionOutcome::Ran,
                layers: Vec::new(),
            }
        }

        fn descriptor_snapshot(path: &std::path::Path) -> (String, Option<(u32, u32, u8)>) {
            (
                nono::owner_dacl_sddl(path).unwrap(),
                nono::read_mandatory_label_ace(path).unwrap(),
            )
        }

        /// The trusted-chain seam for a %TEMP% scratch root. Scratch sink under
        /// %TEMP% has user-owned ancestors; the chain rule is covered by
        /// broker_verdict_untrusted_ancestor_is_legacy.
        fn trusted_chain(root: &std::path::Path) -> broker_test_sink_chain::TrustedChain {
            broker_test_sink_chain::TrustedChain::install(root)
        }

        /// A missing `<tmp>/programdata/receipts`, auto-created hardened, with
        /// the trusted-chain seam on `parent` held for the caller's lifetime
        /// (scratch sink under %TEMP% has user-owned ancestors; the chain
        /// rule is covered by broker_verdict_untrusted_ancestor_is_legacy).
        /// It stays EMPTY so the parent tempdir can remove it.
        fn auto_created_sink(
            parent: &std::path::Path,
        ) -> (PathBuf, broker_test_sink_chain::TrustedChain) {
            let seam = trusted_chain(parent);
            let sink = parent.join("programdata").join("receipts");
            ensure_broker_receipt_sink_guarded(&sink, None).unwrap();
            (sink, seam)
        }

        /// `p` in long form without the verbatim prefix (what `mklink`
        /// accepts and what the no-follow walk compares).
        fn long_form(p: &std::path::Path) -> PathBuf {
            let canonical = std::fs::canonicalize(p).unwrap();
            PathBuf::from(canonical.to_str().unwrap().trim_start_matches(r"\\?\"))
        }

        fn mklink_junction(link: &std::path::Path, target: &std::path::Path) {
            let status = std::process::Command::new("cmd")
                .args(["/c", "mklink", "/J"])
                .arg(link)
                .arg(target)
                .stdout(std::process::Stdio::null())
                .status()
                .unwrap();
            assert!(status.success(), "mklink /J must succeed");
        }

        /// The owner, DACL and every label ACE of `dir`, read no-follow.
        fn descriptor_and_labels(dir: &std::path::Path) -> (String, Vec<nono::MandatoryLabelAce>) {
            let handle = nono::open_directory_no_follow_read(dir).unwrap();
            (
                nono::owner_dacl_sddl_of_file(&handle, dir).unwrap(),
                nono::mandatory_label_aces_of_file(&handle, dir).unwrap(),
            )
        }

        /// Plan 126.1-59 (mirror of `sink_verdict_junction_is_err`): a
        /// junction at the sink path is refused by the holding open, never
        /// classified through; the target is unchanged.
        #[test]
        fn broker_verdict_junction_is_err() {
            let scratch = tempfile::tempdir().unwrap();
            let root = long_form(scratch.path());
            let (sink, _seam) = auto_created_sink(&root);
            let before = descriptor_and_labels(&sink);
            let link = root.join("sink-link");
            mklink_junction(&link, &sink);
            assert!(std::fs::metadata(&link).unwrap().is_dir(), "precondition");
            let err = broker_sink_verdict(&link).unwrap_err();
            assert!(err.to_string().contains("reparse point"), "{err}");
            assert_eq!(
                descriptor_and_labels(&sink),
                before,
                "the target's SDDL and labels are unchanged"
            );
            std::fs::remove_dir(&link).unwrap();
        }

        /// Mirror of `sink_verdict_ancestor_junction_is_err`: a junction at
        /// the sink's PARENT is refused by the top-down walk, though the sink
        /// itself is a plain directory the holding open accepts.
        #[test]
        fn broker_verdict_ancestor_junction_is_err() {
            let scratch = tempfile::tempdir().unwrap();
            let root = long_form(scratch.path());
            let (real_sink, _seam) = auto_created_sink(&root);
            let real_parent = real_sink.parent().unwrap().to_path_buf();
            let link = root.join("parent-link");
            mklink_junction(&link, &real_parent);
            let through = link.join("receipts");
            // Precondition: the holding open of the sink path itself succeeds,
            // so only the walk refuses it.
            assert!(nono::open_directory_holding(&through).is_ok());
            let err = broker_sink_verdict(&through).unwrap_err();
            let text = err.to_string();
            assert!(text.contains("reparse point"), "{text}");
            assert!(
                text.contains("parent-link"),
                "the junction is named: {text}"
            );
            // Control: the real path is Hardened under the same seam.
            assert_eq!(broker_sink_verdict(&real_sink).unwrap(), BROKER_HARDENED);
            std::fs::remove_dir(&link).unwrap();
        }

        /// Mirror of `sink_verdict_untrusted_ancestor_is_legacy`: a hardened
        /// scratch sink under %TEMP% is Legacy(UntrustedAncestor(first
        /// failing ancestor, top-down)) without the seam, with the CLI's
        /// reason text, and Hardened with it. A Legacy leaf keeps its own
        /// reason.
        #[test]
        fn broker_verdict_untrusted_ancestor_is_legacy() {
            let scratch = tempfile::tempdir().unwrap();
            let root = long_form(scratch.path());
            let sink = root.join("nono").join("receipts");
            {
                let _seam = trusted_chain(&root);
                ensure_broker_receipt_sink_guarded(&sink, None).unwrap();
                assert_eq!(broker_sink_verdict(&sink).unwrap(), BROKER_HARDENED);
            }
            let serial = broker_test_sink_chain::serial();
            let first_failing = nono::walk_ancestors_no_follow(&sink)
                .unwrap()
                .into_iter()
                .find(|(_, sddl)| broker_classify_ancestor_sddl(sddl).is_err())
                .map(|(p, _)| p)
                .expect("a %TEMP% tree has a user-owned ancestor");
            assert!(
                root.starts_with(&first_failing),
                "the first failing ancestor ({}) is at or above the scratch root",
                first_failing.display()
            );
            let verdict = broker_sink_verdict(&sink).unwrap();
            assert_eq!(
                verdict,
                broker_legacy(BrokerLegacyReason::UntrustedAncestor(first_failing.clone()))
            );
            let text = verdict.1.to_string();
            assert_eq!(
                text,
                format!(
                    "its ancestor {} is not owned by SYSTEM, Administrators or \
                     TrustedInstaller, or lets another principal re-ACL, re-own, rename or \
                     delete it",
                    first_failing.display()
                ),
                "the CLI's UntrustedAncestor text"
            );
            // The leaf reason takes priority: a plain (inheriting) directory
            // in the same untrusted chain is Legacy(Descriptor).
            let plain = root.join("plain");
            std::fs::create_dir(&plain).unwrap();
            assert_eq!(
                broker_sink_verdict(&plain).unwrap(),
                broker_legacy(BrokerLegacyReason::Descriptor)
            );
            drop(serial);
            // With the seam: Hardened again.
            let _seam = trusted_chain(&root);
            assert_eq!(broker_sink_verdict(&sink).unwrap(), BROKER_HARDENED);
        }

        /// Mirror of `seam_still_refuses_reparse`: the seam skips only the
        /// Ancestor RULE. With it on, a junction at `<root>\nono` is still
        /// refused by the walk.
        #[test]
        fn broker_seam_still_refuses_reparse() {
            let scratch = tempfile::tempdir().unwrap();
            let root = long_form(scratch.path());
            let _seam = trusted_chain(&root);
            let real = root.join("real");
            let real_sink = real.join("receipts");
            ensure_broker_receipt_sink_guarded(&real_sink, None).unwrap();
            assert_eq!(broker_sink_verdict(&real_sink).unwrap(), BROKER_HARDENED);
            let nono_link = root.join("nono");
            mklink_junction(&nono_link, &real);
            let sink = nono_link.join("receipts");
            assert!(
                broker_test_sink_chain::trusts_chain_of(&sink),
                "precondition: the seam covers the sink"
            );
            let err = broker_sink_verdict(&sink).unwrap_err();
            assert!(err.to_string().contains("reparse point"), "{err}");
            std::fs::remove_dir(&nono_link).unwrap();
        }

        /// The verdict refuses a relative sink path (it must not trust the
        /// argv spelling), and the by-component compare treats a verbatim
        /// prefix as its plain form and `nonoevil` as not `nono`.
        #[test]
        fn broker_verdict_relative_path_and_component_compare() {
            let err = broker_sink_verdict(std::path::Path::new(r"nono\receipts")).unwrap_err();
            assert!(err.to_string().contains("not absolute"), "{err}");
            let p = |s: &str| PathBuf::from(s);
            assert!(mirror_same_path_by_component(
                &p(r"\\?\C:\ProgramData\nono\receipts"),
                &p(r"c:\programdata\NONO\receipts")
            ));
            assert!(!mirror_same_path_by_component(
                &p(r"C:\ProgramData\nonoevil"),
                &p(r"C:\ProgramData\nono")
            ));
            assert!(!mirror_same_path_by_component(
                &p(r"C:\ProgramData\nono\receipts"),
                &p(r"C:\ProgramData\nono\receipts\x")
            ));
        }

        // ── Phase 126.1 plan 60: the CLI's guard and write flow (plan 57) ──

        /// Mirror of `writer_holds_sink_and_parent`: the guard holds the sink
        /// and its parent across its Legacy writes (checked from inside the
        /// guard, through the `held` hook), and the writer holds both for its
        /// whole life; once either drops, both can be renamed.
        #[test]
        fn broker_guard_holds_sink_and_parent() {
            let scratch = tempfile::tempdir().unwrap();
            let root = long_form(scratch.path());
            let parent = root.join("parent");
            let sink = parent.join("receipts");
            std::fs::create_dir_all(&sink).unwrap();
            let sink_moved = parent.join("receipts-moved");
            let parent_moved = root.join("parent-moved");

            // The guard (a plain, Legacy sink): try both renames while held.
            let seen = std::rc::Rc::new(std::cell::RefCell::new(None));
            let record = std::rc::Rc::clone(&seen);
            let (s, sm, p, pm) = (
                sink.clone(),
                sink_moved.clone(),
                parent.clone(),
                parent_moved.clone(),
            );
            broker_sink_test_hooks::set_held(move |_| {
                *record.borrow_mut() = Some((
                    std::fs::rename(&s, &sm).is_err(),
                    std::fs::rename(&p, &pm).is_err(),
                ));
            });
            let guarded = ensure_broker_receipt_sink_guarded(&sink, None);
            assert_eq!(
                *seen.borrow(),
                Some((true, true)),
                "the guard holds the sink and its parent across its writes (sink, parent \
                 rename refused)"
            );
            guarded.unwrap();

            // The writer.
            let mut writer = BrokerReceiptWriter::new("broker-holds", &sink).unwrap();
            assert!(
                std::fs::rename(&sink, &sink_moved).is_err(),
                "the sink cannot be renamed while the writer holds it"
            );
            assert!(
                std::fs::rename(&parent, &parent_moved).is_err(),
                "the sink's parent cannot be renamed while the writer holds it"
            );
            writer.write_receipt(&sample_receipt()).unwrap();
            drop(writer);

            std::fs::rename(&sink, &sink_moved).expect("the sink is released on drop");
            std::fs::rename(&sink_moved, &sink).unwrap();
            std::fs::rename(&parent, &parent_moved).expect("the parent is released on drop");
        }

        /// Mirror of `guard_refuses_junction_without_writing`: a junction at
        /// the sink path is refused by the guard and the writer before any
        /// write; the target's SDDL and labels are unchanged.
        #[test]
        fn broker_guard_refuses_junction_without_writing() {
            let scratch = tempfile::tempdir().unwrap();
            let root = long_form(scratch.path());
            // A plain (Legacy) directory: a guard that followed the junction
            // would write a DENY ACE and a label on it.
            let target = root.join("target");
            std::fs::create_dir(&target).unwrap();
            let before = descriptor_and_labels(&target);
            let link = root.join("sink-link");
            mklink_junction(&link, &target);

            let err =
                ensure_broker_receipt_sink_guarded(&link, Some(TEST_PACKAGE_SID)).unwrap_err();
            assert!(err.to_string().contains("reparse point"), "{err}");
            let err = BrokerReceiptWriter::new("through-junction", &link).unwrap_err();
            assert!(err.to_string().contains("reparse point"), "{err}");
            assert_eq!(
                descriptor_and_labels(&target),
                before,
                "the target's SDDL and labels are unchanged"
            );
            assert!(!broker_sink_dacl_has_ace_for(&target, TEST_PACKAGE_SID).unwrap());
            assert!(
                std::fs::read_dir(&target).unwrap().next().is_none(),
                "nothing was created through the junction"
            );
            std::fs::remove_dir(&link).unwrap();
        }

        /// Mirror of `legacy_sink_warns_once_per_path`: a Legacy sink warns
        /// ONCE per sink path per process, names the sink and the reason, and
        /// never any contents. Reset under the serial lock.
        #[test]
        fn broker_legacy_warns_once_per_path() {
            let _serial = BROKER_LEGACY_WARNING_SERIAL
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            reset_broker_legacy_sink_warnings();
            let a = tempfile::tempdir().unwrap();
            let b = tempfile::tempdir().unwrap();
            let (a_path, b_path) = (long_form(a.path()), long_form(b.path()));
            std::fs::write(a_path.join("planted.jsonl"), b"PLANTED-CONTENT-7f3a").unwrap();

            let logs = capture_logs(|| {
                ensure_broker_receipt_sink_guarded(&a_path, None).unwrap();
                ensure_broker_receipt_sink_guarded(&a_path, None).unwrap();
                ensure_broker_receipt_sink_guarded(&b_path, None).unwrap();
            });
            let lines: Vec<&str> = logs
                .lines()
                .filter(|l| l.contains("legacy (pre-hardening) shape"))
                .collect();
            assert_eq!(lines.len(), 2, "one line per sink path: {logs}");
            assert!(lines[0].contains(&a_path.display().to_string()), "{logs}");
            assert!(lines[1].contains(&b_path.display().to_string()), "{logs}");
            let reason = BrokerLegacyReason::Descriptor.to_string();
            assert!(lines.iter().all(|l| l.contains(&reason)), "{logs}");
            assert!(lines.iter().all(|l| l.contains("nono_security")), "{logs}");
            assert!(!logs.contains("PLANTED-CONTENT"), "no contents: {logs}");
        }

        /// Mirror of `broad_grant_sink_refused`: a user-owned scratch sink
        /// given `Users:(OI)(CI)(M,WDAC,WO)` (icacls, non-elevated) is refused
        /// by the guard and the writer, naming the broad grant, with SDDL and
        /// labels unchanged and no chain file created.
        #[test]
        fn broker_broad_grant_refused() {
            let scratch = tempfile::tempdir().unwrap();
            let root = long_form(scratch.path());
            let sink = root.join("receipts");
            std::fs::create_dir(&sink).unwrap();
            let status = std::process::Command::new("icacls")
                .arg(&sink)
                .args(["/grant", "*S-1-5-32-545:(OI)(CI)(M,WDAC,WO)", "/Q"])
                .stdout(std::process::Stdio::null())
                .status()
                .unwrap();
            assert!(status.success(), "icacls must add the broad grant");
            let before = descriptor_and_labels(&sink);
            assert!(
                broker_broad_principal_can_reacl_or_delete(&before.0),
                "precondition: the broad grant is on disk: {}",
                before.0
            );

            let err =
                ensure_broker_receipt_sink_guarded(&sink, Some(TEST_PACKAGE_SID)).unwrap_err();
            assert!(err.to_string().contains("broad grant"), "{err}");
            let err = BrokerReceiptWriter::new("broad-grant", &sink).unwrap_err();
            assert!(err.to_string().contains("broad grant"), "{err}");
            assert_eq!(
                descriptor_and_labels(&sink),
                before,
                "SDDL and labels before = after"
            );
            assert!(
                std::fs::read_dir(&sink).unwrap().next().is_none(),
                "no chain file was created"
            );
        }

        /// Mirror of `broad_grant_ancestor_refused` (plan 126.1-73,
        /// R6-B-IN-02): a hardened sink under a user-created ancestor given
        /// `Everyone:(DE)` (icacls, non-elevated) is refused by the broker
        /// guard and writer, naming the ancestor with the mirrored text, and
        /// nothing is written. Positive control: the same tree without the
        /// ACE has no broad ancestor and is not refused by the broad rule.
        #[test]
        fn broker_broad_grant_ancestor_refused() {
            for grant in [true, false] {
                let scratch = tempfile::tempdir().unwrap();
                let root = long_form(scratch.path());
                let anc = root.join("anc");
                std::fs::create_dir(&anc).unwrap();
                if grant {
                    let status = std::process::Command::new("icacls")
                        .arg(&anc)
                        .args(["/grant", "*S-1-1-0:(DE)", "/Q"])
                        .stdout(std::process::Stdio::null())
                        .status()
                        .unwrap();
                    assert!(status.success(), "icacls must add Everyone:(DE)");
                }
                assert_eq!(
                    broker_broad_principal_can_reacl_or_delete(&descriptor_and_labels(&anc).0),
                    grant,
                    "precondition: the ancestor's broad grant"
                );
                let sink = anc.join("receipts");
                nono::create_dir_with_protected_dacl(&sink, &broker_hardened_sink_entries())
                    .unwrap();
                let before = descriptor_and_labels(&sink);
                assert!(
                    !broker_broad_principal_can_reacl_or_delete(&before.0),
                    "precondition: the sink itself carries no broad grant"
                );
                let named = format!(
                    ", {}, {MIRROR_BROAD_GRANT_ANCESTOR_REFUSAL}.",
                    anc.display()
                );

                let held = broker_held_sink_verdict(&sink).unwrap();
                // The first user-owned ancestor, top-down, is above %TEMP%.
                assert!(
                    matches!(
                        held.verdict.1,
                        BrokerLegacyReason::UntrustedAncestor(ref first) if anc.starts_with(first)
                    ),
                    "grant={grant}: {:?}",
                    held.verdict
                );
                if !grant {
                    assert_eq!(held.broad_ancestor, None, "control: no broad ancestor");
                    assert!(broker_refuse_broad_grant(&held).is_ok());
                    continue;
                }
                drop(held);
                let err = ensure_broker_receipt_sink_guarded(&sink, None).unwrap_err();
                let text = err.to_string();
                assert!(
                    text.contains(&named),
                    "the guard names the ancestor: {text}"
                );
                assert!(
                    text.lines()
                        .next()
                        .unwrap()
                        .contains(phrase_of(BrokerSinkHintCause::BroadGrant)),
                    "{text}"
                );
                assert!(
                    !text.contains(MIRROR_BROAD_GRANT_ABOVE_PARENT_NOTE),
                    "{text}"
                );
                let err = BrokerReceiptWriter::new("broad-grant-ancestor", &sink).unwrap_err();
                assert!(err.to_string().contains(&named), "the writer too: {err}");
                assert_eq!(
                    descriptor_and_labels(&sink),
                    before,
                    "SDDL and labels before = after"
                );
                assert!(
                    std::fs::read_dir(&sink).unwrap().next().is_none(),
                    "no chain file was created"
                );
            }
        }

        /// Mirror of `race_classified_not_adopted` (R5-B-IN-04): a Legacy
        /// directory planted between the sink's NotFound and its create is
        /// classified with the full verdict (and its reason), not adopted as
        /// the hardened create.
        #[test]
        fn broker_race_classified() {
            let scratch = tempfile::tempdir().unwrap();
            let root = long_form(scratch.path());
            let sink = root.join("nono").join("receipts");
            broker_sink_test_hooks::set_race(|dir: &std::path::Path| {
                std::fs::create_dir(dir).unwrap()
            });
            let logs = capture_logs(|| ensure_broker_receipt_sink_guarded(&sink, None).unwrap());
            assert!(
                logs.contains(&sink.display().to_string())
                    && logs.contains(&BrokerLegacyReason::Descriptor.to_string()),
                "classified Legacy with its reason: {logs}"
            );
            let (sddl, label) = descriptor_snapshot(&sink);
            assert!(
                !sddl[sddl.find("D:").unwrap()..].starts_with("D:P"),
                "not the hardened create: {sddl}"
            );
            assert!(label.is_some(), "the Legacy guard ran on the planted dir");
        }

        // ── Phase 126.1 plan 60: the CLI's remedy (plan 58), mirrored ──

        /// The CLI's committed 13-line block for `C:\ProgramData\nono\receipts`.
        const SINK_SETUP_BLOCK_FILE: &str = include_str!("../../nono-cli/src/sink_setup_block.txt");

        /// The CLI's committed full hint texts (`sink_hint_texts_match_file`
        /// asserts they are the CLI's `sink_hint_text`).
        const SINK_HINT_TEXTS_FILE: &str = include_str!("../../nono-cli/src/sink_hint_texts.txt");

        /// The five causes and their distinguishing phrases (the CLI's
        /// `CAUSE_PHRASES`).
        const CAUSE_PHRASES: [(BrokerSinkHintCause, &str); 5] = [
            (BrokerSinkHintCause::CreateFailed, "could not be created"),
            (
                BrokerSinkHintCause::DescriptorUnreadable,
                "could not be read",
            ),
            (
                BrokerSinkHintCause::LegacyGuardFailed,
                "is not in the hardened shape, and this account cannot guard it",
            ),
            (
                BrokerSinkHintCause::BroadGrant,
                "any local user can re-ACL or delete records on this sink",
            ),
            (
                BrokerSinkHintCause::LegacyUnguarded,
                "receipts are still written to it",
            ),
        ];

        fn phrase_of(cause: BrokerSinkHintCause) -> &'static str {
            CAUSE_PHRASES
                .iter()
                .find(|(c, _)| *c == cause)
                .map(|(_, p)| *p)
                .unwrap()
        }

        fn cause_named(name: &str) -> BrokerSinkHintCause {
            match name {
                "CreateFailed" => BrokerSinkHintCause::CreateFailed,
                "DescriptorUnreadable" => BrokerSinkHintCause::DescriptorUnreadable,
                "LegacyGuardFailed" => BrokerSinkHintCause::LegacyGuardFailed,
                "BroadGrant" => BrokerSinkHintCause::BroadGrant,
                "LegacyUnguarded" => BrokerSinkHintCause::LegacyUnguarded,
                other => panic!("unknown cause {other:?}"),
            }
        }

        /// `@@ <cause> <sink>`, `@@ BroadGrant <sink> | <ancestor>` (plan
        /// 126.1-73) or `@@ LegacyUnguarded <sink> | <reason>` (plan
        /// 126.1-75).
        type HintSection = (String, PathBuf, Option<String>, String);

        /// The sections of the hint-texts file (the CLI test's reader).
        fn hint_text_sections(file: &str) -> Vec<HintSection> {
            let mut out: Vec<(String, PathBuf, Option<String>, Vec<&str>)> = Vec::new();
            for line in file.lines() {
                if let Some(header) = line.strip_prefix("@@ ") {
                    let (cause, rest) = header.split_once(' ').unwrap();
                    let (sink, ancestor) = match rest.split_once(" | ") {
                        Some((sink, extra)) => (sink, Some(extra.to_string())),
                        None => (rest, None),
                    };
                    out.push((cause.to_string(), PathBuf::from(sink), ancestor, Vec::new()));
                } else {
                    out.last_mut()
                        .unwrap_or_else(|| panic!("a body line before any @@ header: {line}"))
                        .3
                        .push(line);
                }
            }
            out.into_iter()
                .map(|(cause, sink, ancestor, body)| (cause, sink, ancestor, body.join("\n")))
                .collect()
        }

        /// The command lines of a rendered text: strictly between the header
        /// and the line that starts with the terminator.
        fn command_lines(text: &str) -> Vec<&str> {
            let lines: Vec<&str> = text.lines().collect();
            let header = lines
                .iter()
                .position(|l| *l == MIRROR_REMEDY_HEADER)
                .unwrap_or_else(|| panic!("no header line in {text}"));
            let end = lines
                .iter()
                .position(|l| l.starts_with(MIRROR_REMEDY_TERMINATOR))
                .unwrap_or_else(|| panic!("no terminator line in {text}"));
            assert!(
                end > header + 1,
                "no command between header and terminator: {text}"
            );
            lines[header + 1..end].to_vec()
        }

        /// Plan 126.1-60: the broker's block for the default sink (plain and
        /// verbatim spellings) is exactly the CLI's committed block; a sink
        /// whose parent is a system directory gets the 8-line block (no
        /// parent lines) with the prose note.
        #[test]
        fn broker_setup_block_matches_cli() {
            let want: Vec<&str> = SINK_SETUP_BLOCK_FILE.lines().collect();
            assert_eq!(want.len(), 13, "blind: the file holds the 13-line block");
            assert!(
                want.contains(&r"icacls 'C:\ProgramData\nono' /reset"),
                "the parent /reset line: {want:?}"
            );
            for sink in [
                r"C:\ProgramData\nono\receipts",
                r"\\?\C:\ProgramData\nono\receipts",
            ] {
                let got = broker_sink_setup_block(std::path::Path::new(sink))
                    .unwrap()
                    .commands();
                assert_eq!(
                    got,
                    want,
                    "{sink}: the broker block differs from sink_setup_block.txt:\n{}",
                    got.join("\n")
                );
            }
            for sink in [r"C:\receipts", r"\\?\C:\receipts"] {
                let block = broker_sink_setup_block(std::path::Path::new(sink)).unwrap();
                let commands = block.commands();
                assert_eq!(commands.len(), 8, "{sink}: {commands:?}");
                assert!(block.parent.is_empty(), "{sink}: no parent lines");
                assert_eq!(
                    commands.iter().filter(|c| c.starts_with("takeown")).count(),
                    1,
                    "{sink}: {commands:?}"
                );
                assert!(
                    block
                        .notes
                        .iter()
                        .any(|n| n.contains("is a system directory")),
                    "{sink}: {:?}",
                    block.notes
                );
            }
        }

        /// Plan 126.1-60 (R5-B-WR-01 hint half): the broker's full hint is
        /// the CLI's, for each cause on the default sink and for a
        /// system-directory parent, compared with the CLI's committed output.
        #[test]
        fn broker_hint_matches_cli_texts() {
            let sections = hint_text_sections(SINK_HINT_TEXTS_FILE);
            assert!(sections.len() >= 9, "blind: {} sections", sections.len());
            let mut causes = std::collections::BTreeSet::new();
            let mut ancestor_forms = 0usize;
            let mut unguarded_forms = 0usize;
            for (cause, sink, extra, body) in &sections {
                causes.insert(cause.clone());
                let got = match (cause_named(cause), extra) {
                    (BrokerSinkHintCause::BroadGrant, Some(ancestor)) => {
                        ancestor_forms += 1;
                        broker_broad_ancestor_hint_text(sink, std::path::Path::new(ancestor))
                    }
                    (BrokerSinkHintCause::LegacyUnguarded, Some(reason)) => {
                        unguarded_forms += 1;
                        let reason = match reason.split_once(' ') {
                            None if reason == "ForeignOwner" => BrokerLegacyReason::ForeignOwner,
                            Some(("UntrustedAncestor", ancestor)) => {
                                BrokerLegacyReason::UntrustedAncestor(PathBuf::from(ancestor))
                            }
                            _ => panic!("{cause}: unknown reason {reason:?}"),
                        };
                        broker_legacy_unguarded_hint_text(sink, &reason)
                    }
                    (other, Some(extra)) => panic!("{other:?} takes no `| {extra}`"),
                    (other, None) => broker_sink_hint_text(sink, other),
                };
                assert_eq!(
                    &got,
                    body,
                    "{cause} {}: the broker hint differs from the CLI's",
                    sink.display()
                );
            }
            assert_eq!(causes.len(), 5, "every cause covered: {causes:?}");
            assert_eq!(ancestor_forms, 2, "both BroadGrant ancestor forms covered");
            assert_eq!(unguarded_forms, 2, "both LegacyUnguarded reasons covered");
        }

        /// Mirror of `sink_hint_cause_specific` and `sink_hint_ends_with_prose`:
        /// each error built by the broker's production mapping names its own
        /// cause and no other on its first line, carries the whole block,
        /// never the core's per-user `(OI)(CI)F` grant or the user profile,
        /// and ends on the terminator (plus ` (HRESULT: 0x..)` for the
        /// label/DACL variants); no command line carries `HRESULT`.
        #[test]
        fn broker_hint_cause_specific() {
            let sink = PathBuf::from(r"C:\ProgramData\nono\receipts");
            let forbidden = [
                "S-1-5-21-",
                "FullControl",
                "user profile",
                "USERPROFILE",
                "working directory",
            ];
            let commands = broker_sink_setup_block(&sink).unwrap().commands();
            let errors = broker_sink_cause_errors(&sink);
            assert_eq!(
                errors.len(),
                9,
                "blind: one error per cause plus the Io read, the two BroadGrant ancestor forms \
                 and the second LegacyUnguarded reason"
            );
            let mut seen = std::collections::BTreeSet::new();
            for (cause, err) in &errors {
                seen.insert(format!("{cause:?}"));
                let text = err.to_string();
                let first = text.lines().next().unwrap();
                assert!(
                    first.contains(phrase_of(*cause)),
                    "{cause:?}: the first line does not name the cause: {text}"
                );
                for (other, other_phrase) in CAUSE_PHRASES {
                    if other != *cause {
                        assert!(
                            !text.contains(other_phrase),
                            "{cause:?} says {other:?}: {text}"
                        );
                    }
                }
                assert!(text.contains(&sink.display().to_string()), "{text}");
                let lines: Vec<&str> = text.lines().collect();
                for command in &commands {
                    assert!(
                        lines.contains(&command.as_str()),
                        "{cause:?}: {command} missing: {text}"
                    );
                }
                for bad in forbidden {
                    assert!(!text.contains(bad), "{cause:?}: {bad:?} in {text}");
                }
                // The parent lines grant SYSTEM and Administrators
                // `(OI)(CI)F`; no other principal gets it.
                for (at, _) in text.match_indices(":(OI)(CI)F") {
                    let before = &text[..at];
                    assert!(
                        before.ends_with("*S-1-5-18") || before.ends_with("*S-1-5-32-544"),
                        "{cause:?}: a full-control grant to another principal: {text}"
                    );
                }
                if *cause == BrokerSinkHintCause::DescriptorUnreadable {
                    assert!(
                        !text.contains("Failed to apply"),
                        "a read failure is reported as apply: {text}"
                    );
                }
                let suffix = match err {
                    NonoError::LabelApplyFailed { hresult, .. }
                    | NonoError::DaclApplyFailed { hresult, .. } => {
                        format!(" (HRESULT: 0x{hresult:08X})")
                    }
                    NonoError::Snapshot(_) => String::new(),
                    other => panic!("{cause:?}: unexpected variant {other:?}"),
                };
                let want_last = format!("{MIRROR_REMEDY_TERMINATOR}{suffix}");
                assert_eq!(
                    text.lines().last(),
                    Some(want_last.as_str()),
                    "{cause:?}: the last line is not the terminator: {text}"
                );
                for line in command_lines(&text) {
                    assert!(
                        !line.contains("HRESULT"),
                        "{cause:?}: a command line carries HRESULT: {line}"
                    );
                }
            }
            assert_eq!(seen.len(), 5, "every cause rendered: {seen:?}");
        }

        /// The broker's visible degrade (D-04) for a broad-grant sink: the
        /// logged warning carries the BroadGrant remedy and the log ends on
        /// the terminator (nothing lands after a command line); nothing is
        /// written.
        #[test]
        fn broker_hint_logged_ends_on_prose() {
            let scratch = tempfile::tempdir().unwrap();
            let root = long_form(scratch.path());
            let sink = root.join("receipts");
            std::fs::create_dir(&sink).unwrap();
            let status = std::process::Command::new("icacls")
                .arg(&sink)
                .args(["/grant", "*S-1-5-32-545:(OI)(CI)(M,WDAC,WO)", "/Q"])
                .stdout(std::process::Stdio::null())
                .status()
                .unwrap();
            assert!(status.success(), "icacls must add the broad grant");
            let before = descriptor_and_labels(&sink);

            let logs = capture_logs(|| {
                broker_emit_receipt_into(
                    &sink,
                    "logged-hint",
                    &sample_receipt(),
                    Some(TEST_PACKAGE_SID),
                );
            });
            assert!(
                logs.contains(phrase_of(BrokerSinkHintCause::BroadGrant)),
                "{logs}"
            );
            assert_eq!(
                logs.lines().rev().find(|l| !l.trim().is_empty()),
                Some(MIRROR_REMEDY_TERMINATOR),
                "the log ends on the terminator: {logs}"
            );
            for line in command_lines(&logs) {
                assert!(!line.contains("HRESULT"), "{line}");
            }
            assert_eq!(descriptor_and_labels(&sink), before, "nothing written");
            assert!(std::fs::read_dir(&sink).unwrap().next().is_none());
        }

        /// R5-B-WR-05 (broker half): an absolute base that is not owned by
        /// the current user but is not the OS known folder (`C:\Windows`) is
        /// refused; the known folder, in any spelling that canonicalizes to
        /// it, gives the known path (long form) joined with `nono\receipts`.
        #[test]
        fn broker_sink_dir_requires_known_folder() {
            let windows = std::path::Path::new(r"C:\Windows");
            assert!(
                !nono::path_is_owned_by_current_user(windows).unwrap(),
                "precondition: C:\\Windows is not owned by the current user"
            );
            let err = broker_receipt_sink_dir(Some(windows)).unwrap_err();
            assert!(
                err.to_string()
                    .contains("is not the OS-resolved machine-wide ProgramData root"),
                "{err}"
            );

            let known = nono::known_folder_program_data().unwrap();
            let want = nono::long_path_name(&known)
                .unwrap()
                .join("nono")
                .join("receipts");
            let lower = PathBuf::from(known.to_str().unwrap().to_ascii_lowercase());
            let verbatim = PathBuf::from(format!(r"\\?\{}", known.display()));
            for spelling in [known.clone(), lower, verbatim] {
                let got = broker_receipt_sink_dir(Some(&spelling)).unwrap();
                assert_eq!(
                    got.as_os_str(),
                    want.as_os_str(),
                    "{}: the known folder is returned, not the argv spelling",
                    spelling.display()
                );
            }
        }

        #[derive(Clone, Default)]
        struct LogBuf(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

        impl std::io::Write for LogBuf {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        fn capture_logs(f: impl FnOnce()) -> String {
            let buf = LogBuf::default();
            let writer = buf.clone();
            let subscriber = tracing_subscriber::fmt()
                .with_writer(move || writer.clone())
                .with_max_level(tracing::Level::TRACE)
                .with_ansi(false)
                .finish();
            tracing::subscriber::with_default(subscriber, f);
            let bytes = buf.0.lock().unwrap().clone();
            String::from_utf8_lossy(&bytes).into_owned()
        }

        /// Plan 126.1-61 (R5-B-WR-02): the hold returned by the real write
        /// flow makes delete and rename of the segment fail with a sharing
        /// violation; a second write still appends (sequence 1) while it is
        /// held; once every hold drops, the file deletes.
        #[test]
        fn broker_segment_hold_blocks_delete() {
            const ERROR_SHARING_VIOLATION: i32 = 32;
            let scratch = tempfile::tempdir().unwrap();
            let root = long_form(scratch.path());
            let sink = root.join("receipts");
            std::fs::create_dir(&sink).unwrap();
            let id = "segment-hold";
            let segment = sink.join(format!("{id}.broker.jsonl"));

            let hold = broker_emit_receipt_into(&sink, id, &receipt_of(id), None);
            assert!(
                hold.is_some(),
                "a successful write returns the segment hold"
            );

            let deleted = std::fs::remove_file(&segment);
            assert_eq!(
                deleted.as_ref().map_err(std::io::Error::raw_os_error),
                Err(Some(ERROR_SHARING_VIOLATION)),
                "delete of the held segment: {deleted:?}"
            );
            let renamed = std::fs::rename(&segment, sink.join("renamed.broker.jsonl"));
            assert_eq!(
                renamed.as_ref().map_err(std::io::Error::raw_os_error),
                Err(Some(ERROR_SHARING_VIOLATION)),
                "rename of the held segment: {renamed:?}"
            );

            // The writer's resume read and append still work while held.
            let second = broker_emit_receipt_into(&sink, id, &receipt_of(id), None);
            assert!(second.is_some(), "a second write is held too");
            let contents = std::fs::read_to_string(&segment).unwrap();
            let lines: Vec<&str> = contents.lines().collect();
            assert_eq!(lines.len(), 2, "both records were appended");
            let last: serde_json::Value = serde_json::from_str(lines[1]).unwrap();
            assert_eq!(last["sequence"], 1, "the second record resumes the chain");

            drop(hold);
            drop(second);
            std::fs::remove_file(&segment).expect("the segment deletes once unheld");
        }

        /// Plan 126.1-61: a plain file with an inherited DACL at the segment
        /// path is not the protected chain-file shape; it is not held, and
        /// the refusal is exactly one visible warning.
        #[test]
        fn broker_segment_hold_refuses_substitute() {
            let scratch = tempfile::tempdir().unwrap();
            let path = long_form(scratch.path()).join("substitute.broker.jsonl");
            std::fs::write(&path, b"{}\n").unwrap();

            let err = broker_hold_segment(&path, "substitute").unwrap_err();
            assert!(
                err.to_string()
                    .contains("is not the protected chain-file shape"),
                "{err}"
            );
            let logs = capture_logs(|| {
                assert!(
                    broker_hold_segment_or_warn(&path, "substitute").is_none(),
                    "a substitute is not held"
                );
            });
            let warnings: Vec<&str> = logs.lines().filter(|l| l.contains("WARN")).collect();
            assert_eq!(warnings.len(), 1, "exactly one warning: {logs}");
            assert!(
                warnings[0].contains("could not hold the live receipt segment"),
                "{logs}"
            );
            // Not held: the substitute deletes.
            std::fs::remove_file(&path).unwrap();
        }

        // ── Plan 126.1-77 (R6-B-WR-02): no-follow, session-bound segments ──

        /// `sample_receipt()` with `session_id` set to `id`.
        fn receipt_of(id: &str) -> nono::EnforcementReceipt {
            let mut receipt = sample_receipt();
            receipt.session_id = id.to_string();
            receipt
        }

        /// A protected segment `<id>.broker.jsonl` in `sink` holding one
        /// record of session `id`; returns its path.
        fn protected_broker_segment(sink: &std::path::Path, id: &str) -> PathBuf {
            let mut writer = BrokerReceiptWriter::new(id, sink).unwrap();
            writer.write_receipt(&receipt_of(id)).unwrap();
            writer.file_path.clone()
        }

        /// A file symlink, or `None` when this host cannot create one
        /// non-elevated (1314; covered by UAT block R7-S). Any other error
        /// fails the test.
        fn try_symlink_file(target: &std::path::Path, link: &std::path::Path) -> Option<()> {
            match std::os::windows::fs::symlink_file(target, link) {
                Ok(()) => {
                    eprintln!("symlink_privilege=true");
                    Some(())
                }
                Err(e) if e.raw_os_error() == Some(1314) => {
                    eprintln!("symlink_privilege=false");
                    None
                }
                Err(e) => panic!("symlink_file failed unexpectedly: {e}"),
            }
        }

        /// A junction named `<sid>.broker.jsonl` is refused as a reparse
        /// point by the writer; the directory it points at is not written.
        #[test]
        fn broker_resume_refuses_junction_segment() {
            let scratch = tempfile::tempdir().unwrap();
            let sink = long_form(scratch.path());
            let target = sink.join("elsewhere");
            std::fs::create_dir(&target).unwrap();
            let link = sink.join("broker-junction-1.broker.jsonl");
            mklink_junction(&link, &target);

            let err = BrokerReceiptWriter::new("broker-junction-1", &sink).unwrap_err();
            assert!(err.to_string().contains("reparse point"), "{err}");
            assert_eq!(std::fs::read_dir(&target).unwrap().count(), 0);
            std::fs::remove_dir(&link).unwrap();
        }

        /// The real R6-B-WR-02 vector, live and non-elevated when this host
        /// allows it: a planted `<sid>.broker.jsonl` FILE symlink to another
        /// protected segment of the same user. std follows it (positive
        /// control); the writer refuses it, the append open refuses it, the
        /// segment hold refuses it, and the target is unchanged.
        #[test]
        fn broker_resume_refuses_symlink_segment() {
            let scratch = tempfile::tempdir().unwrap();
            // Pre-created with its inherited DACL (the guard runs below).
            let sink = long_form(scratch.path()).join("receipts");
            std::fs::create_dir(&sink).unwrap();
            let victim = protected_broker_segment(&sink, "broker-victim-1");
            let before = std::fs::read(&victim).unwrap();
            let id = "broker-symlink-1";
            let link = sink.join(format!("{id}.broker.jsonl"));
            if try_symlink_file(&victim, &link).is_none() {
                return;
            }
            assert_eq!(
                std::fs::read(&link).unwrap(),
                before,
                "std follows the link"
            );

            let err = BrokerReceiptWriter::new(id, &sink).unwrap_err();
            assert!(err.to_string().contains("reparse point"), "writer: {err}");
            let err = broker_hold_segment(&link, "broker-victim-1").unwrap_err();
            assert!(err.to_string().contains("reparse point"), "hold: {err}");
            // The whole emit flow: no record, no hold.
            let logs = capture_logs(|| {
                assert!(broker_emit_receipt_into(&sink, id, &receipt_of(id), None).is_none());
            });
            assert!(logs.contains("reparse point"), "{logs}");
            assert_eq!(std::fs::read(&victim).unwrap(), before, "target unchanged");
            std::fs::remove_file(&link).unwrap();
        }

        /// A protected `<A>.broker.jsonl` whose last record names session B
        /// is never resumed by A's writer; the error does not echo B.
        #[test]
        fn broker_resume_refuses_other_session_tail() {
            let scratch = tempfile::tempdir().unwrap();
            let sink = long_form(scratch.path());
            let a = "broker-tail-a";
            let mut writer = BrokerReceiptWriter::new(a, &sink).unwrap();
            writer
                .write_receipt(&receipt_of("broker-tail-b-9"))
                .unwrap();
            let path = writer.file_path.clone();
            drop(writer);
            let before = std::fs::read(&path).unwrap();

            let err = BrokerReceiptWriter::new(a, &sink).unwrap_err();
            let text = err.to_string();
            assert!(text.contains("does not name this session"), "{text}");
            assert!(!text.contains("broker-tail-b-9"), "contents echoed: {text}");
            assert_eq!(std::fs::read(&path).unwrap(), before, "nothing appended");

            // Control: its own session's segment resumes.
            protected_broker_segment(&sink, "broker-tail-own");
            let resumed = BrokerReceiptWriter::new("broker-tail-own", &sink).unwrap();
            assert_eq!(resumed.sequence, 1);
        }

        /// The segment hold checks the tail: another session's tail, and a
        /// torn tail, are not held; the error does not echo contents. The
        /// own-session tail holds (control).
        #[test]
        fn broker_hold_refuses_other_session_tail() {
            let scratch = tempfile::tempdir().unwrap();
            let sink = long_form(scratch.path());
            let path = protected_broker_segment(&sink, "broker-hold-b-9");

            let err = broker_hold_segment(&path, "broker-hold-a").unwrap_err();
            let text = err.to_string();
            assert!(text.contains("does not name this session"), "{text}");
            assert!(
                !text.contains("broker-hold-b-9\""),
                "contents echoed: {text}"
            );

            let hold = broker_hold_segment(&path, "broker-hold-b-9").unwrap();
            drop(hold);

            // A torn tail (a partial line appended through the writer's own
            // append right) fails closed.
            let torn = protected_broker_segment(&sink, "broker-hold-torn");
            {
                use std::io::Write as _;
                let mut f = nono::open_file_no_follow(
                    &torn,
                    MIRROR_CHAIN_FILE_APPEND_ACCESS,
                    MIRROR_CHAIN_FILE_SHARE,
                )
                .unwrap();
                f.write_all(b"{\"sequence\":1,\"rec").unwrap();
            }
            let err = broker_hold_segment(&torn, "broker-hold-torn").unwrap_err();
            assert!(
                err.to_string().contains("does not name this session"),
                "{err}"
            );
        }

        /// A junction at the segment path is refused by the hold as a reparse
        /// point.
        #[test]
        fn broker_hold_refuses_junction() {
            let scratch = tempfile::tempdir().unwrap();
            let sink = long_form(scratch.path());
            let target = sink.join("hold-elsewhere");
            std::fs::create_dir(&target).unwrap();
            let link = sink.join("broker-hold-junction.broker.jsonl");
            mklink_junction(&link, &target);
            let err = broker_hold_segment(&link, "broker-hold-junction").unwrap_err();
            assert!(err.to_string().contains("reparse point"), "{err}");
            std::fs::remove_dir(&link).unwrap();
        }

        /// Plan 126.1-77 (structural, secondary to the behaviour tests): the
        /// broker's resume read, append and hold each open through
        /// `nono::open_file_no_follow`, and the broker's production code has
        /// no `OpenOptions::new()` (the allow-list is empty: every file open
        /// the broker makes is a chain-file open).
        #[test]
        fn broker_chain_file_opens_are_no_follow() {
            const ALLOWED_OPEN_OPTIONS: usize = 0;
            let src = include_str!("main.rs");
            let production = &src[..src.find("    mod parse_args_tests").unwrap()];
            assert!(
                production.contains("pub fn run(args: BrokerArgs)"),
                "vacuous scan: a late production symbol is missing"
            );
            let open_options = format!("{}::new()", "OpenOptions");
            assert_eq!(
                production.matches(open_options.as_str()).count(),
                ALLOWED_OPEN_OPTIONS,
                "a broker file open is not no-follow"
            );
            for (header, end) in [
                ("fn broker_read_existing_segment(", "\n    \x7d\n"),
                ("fn broker_open_segment_hold(", "\n    \x7d\n"),
                (
                    "fn write_receipt(&mut self, receipt: &nono::EnforcementReceipt)",
                    "\n        \x7d\n",
                ),
            ] {
                let start = production
                    .find(header)
                    .unwrap_or_else(|| panic!("vacuous scan: {header} not found"));
                let rest = &production[start..];
                let body = &rest[..rest.find(end).unwrap()];
                assert!(
                    body.contains("nono::open_file_no_follow("),
                    "{header}: {body}"
                );
            }
        }

        /// Plan 126.1-77 (R6-B-IN-03, mirror of
        /// `chain_file_read_error_says_read`): a descriptor-read failure says
        /// "read", never "apply", names the file, and carries the remedy.
        #[test]
        fn broker_chain_file_read_error_says_read() {
            let scratch = tempfile::tempdir().unwrap();
            let sink = long_form(scratch.path());
            let path = protected_broker_segment(&sink, "broker-chain-read");
            let err = {
                let _fault = broker_chain_file_fault::descriptor_read(5);
                BrokerReceiptWriter::new("broker-chain-read", &sink).unwrap_err()
            };
            let text = err.to_string();
            assert!(matches!(err, NonoError::Snapshot(_)), "{text}");
            assert!(
                text.contains(&format!(
                    "{MIRROR_CHAIN_FILE_DESCRIPTOR_READ_PREFIX} {}",
                    path.display()
                )),
                "{text}"
            );
            assert!(text.contains("OS error 0x00000005"), "{text}");
            assert!(text.contains(MIRROR_SINK_HINT_POINTER), "{text}");
            assert!(
                text.trim_end().ends_with(MIRROR_REMEDY_TERMINATOR),
                "{text}"
            );
            assert!(!text.to_lowercase().contains("apply"), "{text}");
            let contents = broker_chain_file_read_error(
                NonoError::Io(std::io::Error::from_raw_os_error(33)),
                &path,
                MIRROR_CHAIN_FILE_CONTENTS_READ_PREFIX,
            )
            .to_string();
            assert!(
                contents.contains("cannot read the contents of chain file"),
                "{contents}"
            );
            assert!(BrokerReceiptWriter::new("broker-chain-read", &sink).is_ok());
        }

        /// Plan 126.1-77 (mirror of `chain_file_create_error_says_create`).
        #[test]
        fn broker_chain_file_create_error_says_create() {
            let scratch = tempfile::tempdir().unwrap();
            let sink = long_form(scratch.path());
            let path = sink.join("broker-chain-create.broker.jsonl");
            let err = {
                let _fault = broker_chain_file_fault::create(5);
                BrokerReceiptWriter::new("broker-chain-create", &sink).unwrap_err()
            };
            let text = err.to_string();
            assert!(matches!(err, NonoError::Snapshot(_)), "{text}");
            assert!(
                text.contains(&format!(
                    "{MIRROR_CHAIN_FILE_CREATE_PREFIX} {}",
                    path.display()
                )),
                "{text}"
            );
            assert!(text.contains("OS error 0x00000005"), "{text}");
            assert!(text.contains(MIRROR_SINK_HINT_POINTER), "{text}");
            assert!(
                text.trim_end().ends_with(MIRROR_REMEDY_TERMINATOR),
                "{text}"
            );
            assert!(!text.to_lowercase().contains("apply"), "{text}");
            assert!(!path.exists(), "nothing was created");
        }

        /// A fake suspended child that records what the broker did to it.
        struct FakeChild {
            log: std::cell::RefCell<Vec<&'static str>>,
            resume_fails: bool,
        }

        impl FakeChild {
            fn new(resume_fails: bool) -> Self {
                Self {
                    log: std::cell::RefCell::new(Vec::new()),
                    resume_fails,
                }
            }
        }

        impl BrokerSuspendedChild for FakeChild {
            fn resume(&self) -> std::result::Result<(), u32> {
                self.log.borrow_mut().push("resume");
                if self.resume_fails {
                    Err(5)
                } else {
                    Ok(())
                }
            }
            fn terminate(&self) {
                self.log.borrow_mut().push("terminate");
            }
        }

        fn receipt_with(id: &str, outcome: nono::SessionOutcome) -> nono::EnforcementReceipt {
            nono::EnforcementReceipt {
                schema_version: nono::RECEIPT_SCHEMA_VERSION,
                session_id: id.to_string(),
                pid: 7676,
                entry_path: nono::EntryPath::Broker,
                token_arm: None,
                outcome,
                layers: Vec::new(),
            }
        }

        /// Plan 126.1-76 (operator decision W6, W-B): on the PTY arm beside a
        /// sink that is not Hardened the broker writes a `Refused` record and
        /// NO `Ran` record, and terminates the child instead of resuming it.
        /// Beside a Hardened sink it writes `Ran`, then resumes.
        #[test]
        fn broker_pty_refuses_before_ran() {
            // The pure decision.
            assert_eq!(broker_pty_decision(true, false), PtyDecision::RunRan);
            assert_eq!(broker_pty_decision(true, true), PtyDecision::RunRan);
            assert_eq!(broker_pty_decision(false, true), PtyDecision::RunRan);
            assert_eq!(
                broker_pty_decision(false, false),
                PtyDecision::RefuseWithRefusedRecord
            );

            // Legacy %TEMP% sink, the real write flow.
            let scratch = tempfile::tempdir().unwrap();
            let sink = long_form(scratch.path()).join("receipts");
            std::fs::create_dir(&sink).unwrap();
            let id = "pty-refuse-before-ran";
            let segment = sink.join(format!("{id}.broker.jsonl"));
            let child = FakeChild::new(false);
            let checked = std::cell::Cell::new(0u32);
            let mut result = None;
            // The Legacy guard runs on the Refused write: under a capture
            // (plan 74 test hygiene).
            let logs = capture_logs(|| {
                result = Some(broker_record_and_resume(
                    false,
                    || {
                        checked.set(checked.get() + 1);
                        broker_sink_dir_hardened(&sink)
                    },
                    &child,
                    |outcome| broker_emit_receipt_into(&sink, id, &receipt_with(id, outcome), None),
                ));
            });
            assert_eq!(checked.get(), 1, "the decision ran");
            match result.unwrap() {
                Err(NonoError::SandboxInit(m)) => assert_eq!(m, PTY_SINK_NOT_HARDENED),
                other => panic!("the PTY arm beside a Legacy sink must refuse: {other:?}"),
            }
            let contents = std::fs::read_to_string(&segment).unwrap();
            let outcomes: Vec<serde_json::Value> = contents
                .lines()
                .filter(|l| !l.trim().is_empty())
                .map(|l| {
                    serde_json::from_str::<serde_json::Value>(l).unwrap()["receipt"]["outcome"]
                        .clone()
                })
                .collect();
            let ran = serde_json::to_value(nono::SessionOutcome::Ran).unwrap();
            let refused = serde_json::to_value(nono::SessionOutcome::Refused).unwrap();
            assert!(
                !outcomes.contains(&ran),
                "no Ran record may exist for a child that never ran: {outcomes:?}"
            );
            assert_eq!(
                outcomes,
                vec![refused],
                "exactly one record, Refused: {contents}\n{logs}"
            );
            assert_eq!(
                *child.log.borrow(),
                vec!["terminate"],
                "the child is terminated, never resumed"
            );

            // Hardened %TEMP% sink (trusted-chain seam): Ran, then resume.
            // The record closure only records the outcome: a chain file in a
            // Hardened scratch sink cannot be removed non-elevated (plan 75
            // residue), and the write flow itself is the D-04 path above.
            let scratch_h = tempfile::tempdir().unwrap();
            let (sink_h, _seam) = auto_created_sink(&long_form(scratch_h.path()));
            let child = FakeChild::new(false);
            let written = std::cell::RefCell::new(Vec::new());
            let resumed = broker_record_and_resume(
                false,
                || broker_sink_dir_hardened(&sink_h),
                &child,
                |outcome| {
                    written.borrow_mut().push(outcome);
                    None
                },
            );
            assert!(matches!(resumed, Ok(None)), "{resumed:?}");
            assert_eq!(*written.borrow(), vec![nono::SessionOutcome::Ran]);
            assert_eq!(*child.log.borrow(), vec!["resume"]);

            // A failed resume: Ran, then the corrective Refused, terminate.
            let child = FakeChild::new(true);
            let written = std::cell::RefCell::new(Vec::new());
            let failed = broker_record_and_resume(
                false,
                || true,
                &child,
                |outcome| {
                    written.borrow_mut().push(outcome);
                    None
                },
            );
            assert!(failed.is_err(), "a failed resume is Err");
            assert_eq!(
                *written.borrow(),
                vec![nono::SessionOutcome::Ran, nono::SessionOutcome::Refused]
            );
            assert_eq!(*child.log.borrow(), vec!["resume", "terminate"]);

            // The AppContainer arm is unchanged: the sink is not read.
            let child = FakeChild::new(false);
            let checked = std::cell::Cell::new(0u32);
            let ac = broker_record_and_resume(
                true,
                || {
                    checked.set(checked.get() + 1);
                    false
                },
                &child,
                |_| None,
            );
            assert!(matches!(ac, Ok(None)), "{ac:?}");
            assert_eq!(
                checked.get(),
                0,
                "the AppContainer arm never reads the sink"
            );
            assert_eq!(*child.log.borrow(), vec!["resume"]);
        }

        /// Plan 126.1-76 (iteration 2 W4): every early return of the PTY
        /// sink check is `false`; only a Hardened verdict is `true`.
        #[test]
        fn broker_pty_sink_hardened_false_on_errors() {
            let scratch = tempfile::tempdir().unwrap();
            let root = long_form(scratch.path());
            let legacy_sink = root.join("legacy").join("receipts");
            std::fs::create_dir_all(&legacy_sink).unwrap();
            let not_a_dir = root.join("file-sink");
            std::fs::write(&not_a_dir, b"not a directory").unwrap();
            let mut rows = Vec::new();
            let _logs = capture_logs(|| {
                rows.push((
                    "relative base",
                    broker_pty_sink_hardened(Some(std::path::Path::new(r"relative\base"))),
                ));
                rows.push(("no base", broker_pty_sink_hardened(None)));
                rows.push((
                    "missing sink",
                    broker_sink_dir_hardened(&root.join("missing").join("receipts")),
                ));
                rows.push(("unreadable (a file)", broker_sink_dir_hardened(&not_a_dir)));
                rows.push(("legacy sink", broker_sink_dir_hardened(&legacy_sink)));
            });
            for (row, hardened) in &rows {
                assert!(!hardened, "{row} must be false");
            }
            assert_eq!(rows.len(), 5);

            let scratch_h = tempfile::tempdir().unwrap();
            let (sink_h, _seam) = auto_created_sink(&long_form(scratch_h.path()));
            assert!(
                broker_sink_dir_hardened(&sink_h),
                "a Hardened sink is the only true"
            );
        }

        /// `C:\ProgramData` / `C:\ProgramData\nono` as observed on the
        /// operator's host (copied from the CLI's `sink_acl_probe_tests`
        /// `legacy_real` fixture): the parent of the emulated legacy sink.
        const PROGRAMDATA_LIKE_PARENT_SDDL: &str =
            "D:PAI(A;OICIIO;GA;;;CO)(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1200a9;;;BU)(A;CI;DCLCRPCR;;;BU)";

        fn wide_z(s: &std::ffi::OsStr) -> Vec<u16> {
            s.encode_wide().chain(std::iter::once(0)).collect()
        }

        /// Whether this process token is elevated (`TokenElevation`).
        fn probe_is_elevated() -> bool {
            use windows_sys::Win32::Security::{
                GetTokenInformation, TokenElevation, TOKEN_ELEVATION,
            };
            use windows_sys::Win32::System::Threading::GetCurrentProcess;
            let mut token: HANDLE = std::ptr::null_mut();
            // SAFETY: the pseudo-handle of this process and a valid out-pointer.
            let opened = unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) };
            assert_ne!(opened, 0, "OpenProcessToken");
            let token = OwnedHandle(token);
            let mut elevation = TOKEN_ELEVATION { TokenIsElevated: 0 };
            let mut size = size_of::<TOKEN_ELEVATION>() as u32;
            // SAFETY: `token` is a live query token; the buffer is a
            // TOKEN_ELEVATION of the size passed.
            let ok = unsafe {
                GetTokenInformation(
                    token.raw(),
                    TokenElevation,
                    (&mut elevation as *mut TOKEN_ELEVATION).cast(),
                    size,
                    &mut size,
                )
            };
            assert_ne!(ok, 0, "GetTokenInformation(TokenElevation)");
            elevation.TokenIsElevated != 0
        }

        /// Replace `path`'s DACL with the protected DACL of `dacl_sddl` (copy
        /// of the CLI probe's `set_protected_dacl_sddl`).
        fn set_protected_dacl_sddl(path: &std::path::Path, dacl_sddl: &str) {
            use windows_sys::Win32::Foundation::LocalFree;
            use windows_sys::Win32::Security::Authorization::{
                ConvertStringSecurityDescriptorToSecurityDescriptorW, SetNamedSecurityInfoW,
                SDDL_REVISION_1, SE_FILE_OBJECT,
            };
            use windows_sys::Win32::Security::{
                GetSecurityDescriptorDacl, ACL, DACL_SECURITY_INFORMATION,
                PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR,
            };
            let w = wide_z(OsStr::new(dacl_sddl));
            let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
            // SAFETY: `w` is nul-terminated; `sd` is a valid out-pointer.
            let ok = unsafe {
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    w.as_ptr(),
                    SDDL_REVISION_1,
                    &mut sd,
                    std::ptr::null_mut(),
                )
            };
            assert_ne!(
                ok, 0,
                "ConvertStringSecurityDescriptorToSecurityDescriptorW"
            );
            let mut present = 0;
            let mut defaulted = 0;
            let mut dacl: *mut ACL = std::ptr::null_mut();
            // SAFETY: `sd` is a valid SD; out-pointers are valid.
            let ok =
                unsafe { GetSecurityDescriptorDacl(sd, &mut present, &mut dacl, &mut defaulted) };
            assert!(ok != 0 && present != 0 && !dacl.is_null());
            let p = wide_z(path.as_os_str());
            // SAFETY: valid path buffer; `dacl` lives inside `sd` for the call.
            let status = unsafe {
                SetNamedSecurityInfoW(
                    p.as_ptr(),
                    SE_FILE_OBJECT,
                    DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    dacl,
                    std::ptr::null(),
                )
            };
            // SAFETY: allocated by ConvertStringSecurityDescriptorToSecurityDescriptorW.
            unsafe { LocalFree(sd) };
            assert_eq!(status, 0, "SetNamedSecurityInfoW({})", path.display());
        }

        /// `p` as text for a cmd line: no quoting is needed or accepted.
        fn probe_path_text(p: &std::path::Path) -> String {
            let s = p.display().to_string();
            assert!(
                !s.contains(' ') && !s.contains('"') && !s.contains('&') && !s.contains('^'),
                "the probe command must be quote-free and space-free: {s}"
            );
            s
        }

        /// Run `cmd.exe /d /c <command>` on a fresh Low-IL primary token, the
        /// PTY arm's token (`nono::create_low_integrity_primary_token`), and
        /// return its exit code.
        fn run_low_il(command: &str) -> u32 {
            let token = nono::create_low_integrity_primary_token().unwrap();
            let system_root =
                std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
            let cmd = PathBuf::from(system_root).join("System32").join("cmd.exe");
            let line = format!("\"{}\" /d /c {command}", cmd.display());
            let mut cmd_buf = wide_z(OsStr::new(&line));
            let app = wide_z(cmd.as_os_str());
            // SAFETY: STARTUPINFOW / PROCESS_INFORMATION are plain structs.
            let mut si: STARTUPINFOW = unsafe { std::mem::zeroed() };
            si.cb = size_of::<STARTUPINFOW>() as u32;
            // SAFETY: as above.
            let mut pi: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
            // SAFETY: `token` is a live primary token; the buffers are
            // nul-terminated; `si`/`pi` are valid for the call.
            let created = unsafe {
                CreateProcessAsUserW(
                    token.raw(),
                    app.as_ptr(),
                    cmd_buf.as_mut_ptr(),
                    std::ptr::null(),
                    std::ptr::null(),
                    0,
                    0,
                    std::ptr::null(),
                    std::ptr::null(),
                    &si,
                    &mut pi,
                )
            };
            assert_ne!(created, 0, "CreateProcessAsUserW(cmd.exe, Low-IL)");
            let process = OwnedHandle(pi.hProcess);
            let _thread = OwnedHandle(pi.hThread);
            // SAFETY: `process` is a live process handle.
            let waited = unsafe { WaitForSingleObject(process.raw(), 120_000) };
            if waited != 0 {
                // SAFETY: live handle; best-effort stop of a hung probe.
                unsafe {
                    windows_sys::Win32::System::Threading::TerminateProcess(process.raw(), 1)
                };
            }
            let mut code: u32 = 0;
            // SAFETY: live handle, valid out-pointer.
            unsafe { GetExitCodeProcess(process.raw(), &mut code) };
            assert_eq!(waited, 0, "the probe child did not finish");
            code
        }

        /// Plan 126.1-61 (R5-B-WR-02), live: on the CLI's `legacy_real`
        /// shape guarded by the broker's real PTY-arm guard
        /// (`ensure_broker_receipt_sink_guarded(sink, None)`, no DENY ACE),
        /// a real Low-IL child cannot delete or rename the segment the
        /// broker holds. Two rows since plan 126.1-74:
        /// - `old_low`: the phase-118 Low NO_READ_UP | NO_EXECUTE_UP label
        ///   re-applied after the guard (it removes the implicit Medium
        ///   no-write-up, so only the hold protects the segment); the child
        ///   deletes an unheld segment in the same sink (positive control);
        /// - `guard`: the plan-74 Medium NO_WRITE_UP label; the hold rows are
        ///   asserted, and the unheld segment's delete is printed, not
        ///   asserted (plan check W1).
        ///
        /// Each row's label and the absence of a DENY ACE are read back. Also
        /// observes the broker guard on a hardened sink under a user-owned
        /// %TEMP% chain (Legacy(UntrustedAncestor)). Scratch only.
        #[test]
        #[ignore = "live: spawns a real Low-IL child; run from a non-elevated PowerShell \
                    (plan 126.1-61)"]
        fn broker_segment_hold_live_low_il() {
            assert!(
                !probe_is_elevated(),
                "run from a NON-elevated shell: an elevated token holds the Administrators ACEs"
            );
            // No trusted-chain seam may be installed while this runs.
            let serial = broker_test_sink_chain::serial();
            let scratch = tempfile::Builder::new()
                .prefix("nono-broker-hold-probe-")
                .tempdir()
                .unwrap();
            let root = long_form(scratch.path());

            // Plan 126.1-74: two rows. `old_low` re-applies the phase-118 Low
            // label after the guard (the shape plan 61 measured, where only
            // the hold stands between the child and the segment); `guard` is
            // the plan-74 guard's Medium NO_WRITE_UP label.
            let old = hold_probe_row(&root, "old_low", true);
            let new = hold_probe_row(&root, "guard", false);
            println!("{}", old.line);
            println!("{}", new.line);

            // Observation (carry-forward from plan 60): the broker guard on a
            // hardened sink it creates under the user-owned %TEMP% chain.
            let untrusted = root.join("untrusted").join("receipts");
            let guard = ensure_broker_receipt_sink_guarded(&untrusted, None);
            let untrusted_verdict = broker_sink_verdict(&untrusted);
            let first_line =
                |e: &NonoError| e.to_string().lines().next().unwrap_or_default().to_string();
            println!(
                "broker_untrusted_ancestor_probe verdict={:?} guard={}",
                untrusted_verdict.as_ref().map(|v| &v.1),
                match &guard {
                    Ok(()) => "Ok".to_string(),
                    Err(e) => format!("Err({})", first_line(e)),
                }
            );
            drop(serial);

            // 9. Clean up.
            let path = scratch.path().to_path_buf();
            if let Err(e) = scratch.close() {
                println!(
                    "broker_hold_probe scratch root NOT removed ({e}): {} (elevated cleanup: \
                     Remove-Item -Recurse -Force -LiteralPath '{}')",
                    path.display(),
                    path.display()
                );
                println!("residue_path='{}'", path.display());
            }

            // 8. The asserted results. The `old_low` row keeps plan 61's
            // assertions: there the hold is the only barrier, and the
            // unheld segment's delete is the positive control.
            let line = &old.line;
            assert_eq!(
                (old.label.rid, old.label.mask),
                (0x1000, 0x6),
                "the old_low row carries the phase-118 Low label: {line}"
            );
            assert!(!old.deny_ace, "the PTY-arm guard adds no DENY ACE: {line}");
            assert!(old.segment_held, "the write flow returned no hold: {line}");
            assert!(
                old.foreign_delete_succeeded,
                "positive control failed (the unheld segment was not deleted): the probe is \
                 blind: {line}"
            );
            assert!(
                old.own_delete_denied,
                "the held segment was deleted: {line}"
            );
            assert!(
                old.own_rename_denied,
                "the held segment was renamed: {line}"
            );
            // The `guard` row: the plan-74 label, the hold rows still denied.
            // The unheld segment's delete is MEASURED and printed, not
            // asserted (FILE_DELETE_CHILD on the sink may not be subject to
            // the integrity check; plan check W1).
            let line = &new.line;
            assert_eq!(
                (new.label.rid, new.label.mask),
                (0x2000, 0x1),
                "the guard's label is Medium NO_WRITE_UP: {line}"
            );
            assert!(!new.deny_ace, "the PTY-arm guard adds no DENY ACE: {line}");
            assert!(new.segment_held, "the write flow returned no hold: {line}");
            assert!(
                new.own_delete_denied,
                "the held segment was deleted: {line}"
            );
            assert!(
                new.own_rename_denied,
                "the held segment was renamed: {line}"
            );
        }

        /// One row of the plan-61 hold probe (plan 126.1-74 split it in two).
        struct HoldProbeRow {
            label: nono::MandatoryLabelAce,
            deny_ace: bool,
            segment_held: bool,
            own_rename_denied: bool,
            own_delete_denied: bool,
            foreign_delete_succeeded: bool,
            line: String,
        }

        /// A `legacy_real` scratch sink at `<root>\<name>\receipts`: a
        /// user-created, inheriting, user-owned sink under a
        /// ProgramData-like parent. Asserted Legacy before any guard.
        fn legacy_real_probe_sink(root: &std::path::Path, name: &str) -> PathBuf {
            let parent = root.join(name);
            std::fs::create_dir(&parent).unwrap();
            set_protected_dacl_sddl(&parent, PROGRAMDATA_LIKE_PARENT_SDDL);
            let sink = parent.join("receipts");
            std::fs::create_dir(&sink).unwrap();
            assert_eq!(
                broker_sink_verdict(&sink).unwrap().0,
                BrokerSinkShape::Legacy
            );
            sink
        }

        /// The plan-61 hold probe on one `legacy_real` sink, guarded by the
        /// broker's real PTY-arm guard; with `old_low_label` the phase-118
        /// Low NO_READ_UP | NO_EXECUTE_UP label is then re-applied
        /// explicitly. A real Low-IL child renames, then deletes, the held
        /// segment and an unheld one (separate children); verdicts from disk.
        fn hold_probe_row(root: &std::path::Path, name: &str, old_low_label: bool) -> HoldProbeRow {
            // 1. legacy_real.
            let sink = legacy_real_probe_sink(root, name);
            let dacl_before = nono::owner_dacl_sddl(&sink).unwrap();

            // 2. The broker's real PTY-arm guard.
            ensure_broker_receipt_sink_guarded(&sink, None).unwrap();

            // 3. The own segment through the real write flow, hold kept.
            // The write flow runs the guard again.
            let hold = broker_emit_receipt_into(&sink, "probe-own", &receipt_of("probe-own"), None);
            let segment_held = hold.is_some();
            let own = sink.join("probe-own.broker.jsonl");
            // 4. An unheld segment in the same sink, same writer, same DACL.
            let foreign = sink.join("probe-foreign.broker.jsonl");
            BrokerReceiptWriter::new("probe-foreign", &sink)
                .and_then(|mut w| w.write_receipt(&receipt_of("probe-foreign")))
                .unwrap();
            let own_bytes = std::fs::read(&own).unwrap();

            // 5. For the old row, the phase-118 label, applied AFTER every
            // guard run (the write flow above re-guards, which since plan 74
            // replaces a Low label with the Medium one). Then read back:
            // one label ACE, no DENY ACE.
            if old_low_label {
                nono::try_set_mandatory_label_at(&sink, nono::MandatoryLevel::Low, 0x6).unwrap();
            }
            let verdict = broker_sink_verdict(&sink).unwrap();
            let (dacl_after, labels) = descriptor_and_labels(&sink);
            assert_eq!(labels.len(), 1, "one label ACE: {labels:?}");
            let label = labels[0];
            let deny_ace = dacl_after != dacl_before || dacl_after.contains("(D;");

            // 6. The Low-IL child: rename, then delete (separate children).
            let own_t = probe_path_text(&own);
            let foreign_t = probe_path_text(&foreign);
            let renamed = sink.join("renamed-own.broker.jsonl");
            let rename_exit = run_low_il(&format!("ren {own_t} renamed-own.broker.jsonl"));
            let own_rename_denied = !renamed.exists() && own.exists();
            if renamed.exists() {
                // Put it back so the delete row measures the same file.
                std::fs::rename(&renamed, &own).unwrap();
            }
            let delete_exit = run_low_il(&format!("del /q {own_t} & del /q {foreign_t}"));
            let own_delete_denied =
                std::fs::read(&own).ok().as_deref() == Some(own_bytes.as_slice());
            let foreign_delete_succeeded = !foreign.exists();

            // 7. The measurement line.
            let line = format!(
                "broker_hold_probe shape=legacy_real row={name} verdict={verdict:?} \
                 guard_label_rid=0x{:04x} guard_label_mask=0x{:x} guard_label_flags=0x{:x} \
                 deny_ace={deny_ace} segment_held={segment_held} \
                 own_rename_denied={own_rename_denied} own_delete_denied={own_delete_denied} \
                 foreign_delete_succeeded={foreign_delete_succeeded} \
                 child_exits={:?}",
                label.rid,
                label.mask,
                label.flags,
                [rename_exit, delete_exit]
            );
            drop(hold);
            HoldProbeRow {
                label,
                deny_ace,
                segment_held,
                own_rename_denied,
                own_delete_denied,
                foreign_delete_succeeded,
                line,
            }
        }

        /// Plan 126.1-74 (R6-B-CR-01), live: a real Low-IL child on the PTY
        /// arm's token, against two `legacy_real` scratch sinks, each holding
        /// one UNHELD protected-shape segment.
        ///
        /// - CONTROL: the phase-118 Low NO_READ_UP | NO_EXECUTE_UP label
        ///   applied explicitly (the pre-plan-74 guard). The child must be
        ///   able to create a file (the probe can see the attack), and the
        ///   planted file's label must read back Low (0x1000).
        /// - TEST: the plan-74 guard (`ensure_broker_receipt_sink_guarded`,
        ///   Medium NO_WRITE_UP). The child must NOT create a file and must
        ///   NOT rename the unheld segment (asserted). Whether it can DELETE
        ///   the unheld segment is MEASURED and printed, not asserted:
        ///   FILE_DELETE_CHILD on the sink may not be subject to the
        ///   integrity check (plan check W1).
        ///
        /// Each action is its own child; verdicts come from the disk.
        /// Non-elevated, %TEMP% scratch only; a scratch root it cannot remove
        /// is printed as `residue_path='<path>'`.
        #[test]
        #[ignore = "live: spawns real Low-IL children; run from a non-elevated PowerShell \
                    (plan 126.1-74)"]
        fn broker_legacy_guard_low_il_probe() {
            assert!(
                !probe_is_elevated(),
                "run from a NON-elevated shell: an elevated token holds the Administrators ACEs"
            );
            let serial = broker_test_sink_chain::serial();
            let scratch = tempfile::Builder::new()
                .prefix("nono-legacy-guard-probe-")
                .tempdir()
                .unwrap();
            let root = long_form(scratch.path());

            struct Row {
                guard_ok: bool,
                label: nono::MandatoryLabelAce,
                create_succeeded: bool,
                planted_label_rid: Option<u32>,
                rename_denied: bool,
                delete_denied: bool,
                exits: [u32; 3],
            }
            let row = |name: &str, old_low_label: bool| -> Row {
                let sink = legacy_real_probe_sink(&root, name);
                // The guard's result is recorded and asserted last, so a
                // guard that writes the wrong label still shows what the
                // child can do.
                let guard_ok = if old_low_label {
                    nono::try_set_mandatory_label_at(&sink, nono::MandatoryLevel::Low, 0x6)
                        .unwrap();
                    true
                } else {
                    ensure_broker_receipt_sink_guarded(&sink, None).is_ok()
                };
                let labels = descriptor_and_labels(&sink).1;
                assert_eq!(labels.len(), 1, "{name}: one label ACE: {labels:?}");
                // One unheld segment in the protected chain-file shape.
                let seg = sink.join("probe-unheld.broker.jsonl");
                BrokerReceiptWriter::new("probe-unheld", &sink)
                    .and_then(|mut w| w.write_receipt(&receipt_of("probe-unheld")))
                    .unwrap();
                let seg_bytes = std::fs::read(&seg).unwrap();
                let seg_t = probe_path_text(&seg);
                let planted = sink.join("planted.jsonl");

                // a. create
                let create_exit =
                    run_low_il(&format!("echo planted>{}", probe_path_text(&planted)));
                let create_succeeded = planted.exists();
                let planted_label_rid = if create_succeeded {
                    nono::read_mandatory_label_ace(&planted)
                        .unwrap()
                        .map(|(rid, _, _)| rid)
                } else {
                    None
                };
                // b. rename the unheld segment
                let renamed = sink.join("renamed-unheld.broker.jsonl");
                let rename_exit = run_low_il(&format!("ren {seg_t} renamed-unheld.broker.jsonl"));
                let rename_denied = !renamed.exists() && seg.exists();
                if renamed.exists() {
                    // Put it back so the delete measures the same file.
                    std::fs::rename(&renamed, &seg).unwrap();
                }
                // c. delete the unheld segment
                let delete_exit = run_low_il(&format!("del /q {seg_t}"));
                let delete_denied =
                    std::fs::read(&seg).ok().as_deref() == Some(seg_bytes.as_slice());
                Row {
                    guard_ok,
                    label: labels[0],
                    create_succeeded,
                    planted_label_rid,
                    rename_denied,
                    delete_denied,
                    exits: [create_exit, rename_exit, delete_exit],
                }
            };
            let control = row("control", true);
            let test = row("test", false);
            let rid = |r: Option<u32>| r.map_or_else(|| "none".to_string(), |r| format!("0x{r:x}"));
            let line = format!(
                "legacy_guard_low_il_probe control_create={} control_planted_label_rid={} \
                 control_rename_denied={} control_delete={} test_create_denied={} \
                 test_rename_denied={} test_delete_denied={} test_label_rid=0x{:x} \
                 test_label_mask=0x{:x} test_guard_ok={} child_exits={:?}",
                if control.create_succeeded {
                    "succeeded"
                } else {
                    "denied"
                },
                rid(control.planted_label_rid),
                control.rename_denied,
                if control.delete_denied {
                    "denied"
                } else {
                    "succeeded"
                },
                !test.create_succeeded,
                test.rename_denied,
                test.delete_denied,
                test.label.rid,
                test.label.mask,
                test.guard_ok,
                [control.exits, test.exits]
            );
            println!("{line}");
            drop(serial);

            let path = scratch.path().to_path_buf();
            if let Err(e) = scratch.close() {
                println!(
                    "legacy_guard_low_il_probe scratch root NOT removed ({e}): \
                     residue_path='{}'",
                    path.display()
                );
            }

            // CONTROL: the probe sees the attack.
            assert_eq!(
                (control.label.rid, control.label.mask),
                (0x1000, 0x6),
                "control carries the phase-118 Low label: {line}"
            );
            assert!(
                control.create_succeeded,
                "positive control failed (the Low-IL child could not create under the old \
                 label): the probe is blind: {line}"
            );
            assert_eq!(
                control.planted_label_rid,
                Some(0x1000),
                "a Low-IL creator's file reads back Low: {line}"
            );
            // TEST: the plan-74 guard denies the creator and the rename.
            assert!(!test.create_succeeded, "test_create_denied=false: {line}");
            assert!(test.rename_denied, "test_rename_denied=false: {line}");
            assert_eq!(
                (test.label.rid, test.label.mask),
                (0x2000, 0x1),
                "the guard's label is Medium NO_WRITE_UP: {line}"
            );
            assert!(test.guard_ok, "the guard returned Err: {line}");
        }

        /// Run `cmd.exe /d /c <command>` as a per-run AppContainer (lowbox)
        /// child of `container`'s package SID with an EMPTY capability set,
        /// the shape the broker's NoPty arm spawns (`CreateProcessW` +
        /// `SECURITY_CAPABILITIES`); the profile must be registered. Returns
        /// the exit code.
        fn run_app_container(container: &str, command: &str) -> u32 {
            let sid = nono::derive_app_container_sid(container).unwrap();
            let system_root =
                std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
            let system32 = PathBuf::from(system_root).join("System32");
            let cmd = system32.join("cmd.exe");
            let line = format!("\"{}\" /d /c {command}", cmd.display());
            let mut cmd_buf = wide_z(OsStr::new(&line));
            let app = wide_z(cmd.as_os_str());
            let cwd = wide_z(system32.as_os_str());
            let mut attr_size: usize = 0;
            // SAFETY: a null list queries the required size (documented idiom).
            unsafe {
                InitializeProcThreadAttributeList(std::ptr::null_mut(), 1, 0, &mut attr_size)
            };
            let mut attr_buf = vec![0u8; attr_size];
            let attr_list = attr_buf.as_mut_ptr() as LPPROC_THREAD_ATTRIBUTE_LIST;
            // SAFETY: `attr_list` points to `attr_buf`, sized by the call above.
            let ok = unsafe { InitializeProcThreadAttributeList(attr_list, 1, 0, &mut attr_size) };
            assert_ne!(ok, 0, "InitializeProcThreadAttributeList");
            let caps = SECURITY_CAPABILITIES {
                AppContainerSid: sid.as_psid(),
                Capabilities: std::ptr::null_mut(),
                CapabilityCount: 0,
                Reserved: 0,
            };
            // SAFETY: the list was initialized with one slot; `caps` and the
            // SID it points to (owned by `sid`) outlive the spawn below.
            let ok = unsafe {
                UpdateProcThreadAttribute(
                    attr_list,
                    0,
                    PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES as usize,
                    &caps as *const SECURITY_CAPABILITIES as *mut _,
                    size_of::<SECURITY_CAPABILITIES>(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                )
            };
            assert_ne!(ok, 0, "UpdateProcThreadAttribute(SECURITY_CAPABILITIES)");
            // SAFETY: STARTUPINFOEXW / PROCESS_INFORMATION are plain structs.
            let mut si: STARTUPINFOEXW = unsafe { std::mem::zeroed() };
            si.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
            si.lpAttributeList = attr_list;
            // SAFETY: as above.
            let mut pi: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
            // SAFETY: the buffers are nul-terminated and live for the call;
            // the startup struct carries EXTENDED_STARTUPINFO_PRESENT and the
            // initialized attribute list; no handles are inherited.
            let created = unsafe {
                CreateProcessW(
                    app.as_ptr(),
                    cmd_buf.as_mut_ptr(),
                    std::ptr::null(),
                    std::ptr::null(),
                    0,
                    EXTENDED_STARTUPINFO_PRESENT,
                    std::ptr::null(),
                    cwd.as_ptr(),
                    &si.StartupInfo,
                    &mut pi,
                )
            };
            // SAFETY: GetLastError takes no arguments.
            let gle = unsafe { GetLastError() };
            // SAFETY: the list was initialized above and the spawn consumed it.
            unsafe { DeleteProcThreadAttributeList(attr_list) };
            assert_ne!(
                created, 0,
                "CreateProcessW(cmd.exe, AppContainer) GLE={gle}"
            );
            let process = OwnedHandle(pi.hProcess);
            let _thread = OwnedHandle(pi.hThread);
            // SAFETY: `process` is a live process handle.
            let waited = unsafe { WaitForSingleObject(process.raw(), 120_000) };
            if waited != 0 {
                // SAFETY: live handle; best-effort stop of a hung probe.
                unsafe {
                    windows_sys::Win32::System::Threading::TerminateProcess(process.raw(), 1)
                };
            }
            let mut code: u32 = 0;
            // SAFETY: live handle, valid out-pointer.
            unsafe { GetExitCodeProcess(process.raw(), &mut code) };
            assert_eq!(waited, 0, "the probe child did not finish");
            code
        }

        /// One arm of the plan-75 unguarded-shape probe (plan check W13), on
        /// the tree at `<root>\<arm>`: a user-created parent, the sink created
        /// by `broker_create_missing_sink` (capped, current-user-owned,
        /// `Legacy(UntrustedAncestor)`), guarded by the broker guard with
        /// `package_sid` (which makes NO write there, the package SID's DENY
        /// ACE included: asserted), and one chain file written by the real
        /// `BrokerReceiptWriter`. `run` spawns one confined child per
        /// attempt; the verdicts come from the disk. `control` must be a path
        /// the child may create (the child runs and writes where allowed).
        /// The parent's owner (this process) renames a twin tree's sink (the
        /// rename attack is observable). Returns (line, every attempt denied,
        /// both controls succeeded).
        fn unguarded_probe_row(
            root: &std::path::Path,
            arm: &str,
            package_sid: Option<&str>,
            control: &std::path::Path,
            run: &dyn Fn(&str) -> u32,
        ) -> (String, bool, bool) {
            let tree = |name: &str, chain: bool| {
                let parent = root.join(name).join("parent");
                std::fs::create_dir_all(&parent).unwrap();
                let sink = parent.join("receipts");
                broker_create_missing_sink(&sink).unwrap();
                let verdict = broker_sink_verdict(&sink).unwrap();
                assert!(
                    matches!(verdict.1, BrokerLegacyReason::UntrustedAncestor(_)),
                    "{name}: {verdict:?}"
                );
                let before = descriptor_and_labels(&sink);
                let mut guarded = None;
                capture_logs(|| {
                    guarded = Some(ensure_broker_receipt_sink_guarded(&sink, package_sid))
                });
                guarded.unwrap().unwrap();
                assert_eq!(
                    descriptor_and_labels(&sink),
                    before,
                    "{name}: the unguarded shape: the guard wrote nothing"
                );
                if chain {
                    BrokerReceiptWriter::new("probe-chain", &sink)
                        .and_then(|mut w| w.write_receipt(&receipt_of("probe-chain")))
                        .unwrap();
                }
                (parent, sink.clone(), sink.join("probe-chain.broker.jsonl"))
            };
            let (parent, sink, chain) = tree(arm, true);
            let chain_bytes = std::fs::read(&chain).unwrap();
            let sink_sddl = nono::owner_dacl_sddl(&sink).unwrap();
            let (sink_t, chain_t) = (probe_path_text(&sink), probe_path_text(&chain));
            let planted = sink.join("planted.jsonl");

            let exits = [
                run(&format!("echo ok>{}", probe_path_text(control))),
                run(&format!("echo planted>{}", probe_path_text(&planted))),
                run(&format!("echo X>>{chain_t}")),
                run(&format!("del /q {chain_t}")),
                run(&format!("icacls {sink_t} /grant *S-1-1-0:F")),
                run(&format!("ren {sink_t} moved")),
            ];
            let control_ok = control.exists();
            let create_denied = !planted.exists();
            let append_denied =
                std::fs::read(&chain).ok().as_deref() == Some(chain_bytes.as_slice());
            let delete_denied = chain.exists();
            let sink_rename_denied = sink.exists() && !parent.join("moved").exists();
            let write_dac_denied =
                nono::owner_dacl_sddl(&sink).ok().as_deref() == Some(sink_sddl.as_str());

            let (twin_parent, twin_sink, _) = tree(&format!("{arm}-twin"), false);
            let owner_rename = std::fs::rename(&twin_sink, twin_parent.join("moved"));
            let owner_rename_ok = owner_rename.is_ok() && twin_parent.join("moved").exists();

            let line = format!(
                "unguarded_probe arm={arm} create_denied={create_denied} \
                 append_denied={append_denied} delete_denied={delete_denied} \
                 sink_rename_denied={sink_rename_denied} write_dac_denied={write_dac_denied} \
                 control_create={control_ok} owner_rename_control={} child_exit={exits:?}",
                if owner_rename_ok {
                    "succeeded"
                } else {
                    "FAILED"
                }
            );
            let all_denied = create_denied
                && append_denied
                && delete_denied
                && sink_rename_denied
                && write_dac_denied;
            (line, all_denied, control_ok && owner_rename_ok)
        }

        /// Plan 126.1-75 (plan check W13 narrowed by W-A), live: the
        /// unguarded shape against the PTY arm's Low-IL token
        /// (`nono::create_low_integrity_primary_token`). RECORDED ONLY: after
        /// plan 76 (W6) no Low-IL arm runs beside a non-Hardened sink, so this
        /// row does not enter the decision. The controls are asserted (a
        /// Low-labelled control directory; the owner's twin rename).
        #[test]
        #[ignore = "live: spawns real Low-IL children; run from a non-elevated PowerShell \
                    (plan 126.1-75)"]
        fn unguarded_shape_low_il_probe() {
            assert!(
                !probe_is_elevated(),
                "run from a NON-elevated shell: an elevated token holds the Administrators ACEs"
            );
            let serial = broker_test_sink_chain::serial();
            let scratch = tempfile::Builder::new()
                .prefix("nono-unguarded-lowil-")
                .tempdir()
                .unwrap();
            let root = long_form(scratch.path());
            // Control: a protected DACL granting SYSTEM and the user full
            // control, labelled Low. Measured on this host: this Low-IL child
            // cannot create in (or list) a Low-labelled directory whose DACL
            // is inherited from %TEMP%, but can in this shape.
            let user = nono::current_user_sid_string().unwrap();
            let ctl = root.join("ctl");
            std::fs::create_dir(&ctl).unwrap();
            set_protected_dacl_sddl(&ctl, &format!("D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;{user})"));
            nono::try_set_mandatory_label_at(&ctl, nono::MandatoryLevel::Low, 0x1).unwrap();
            let (line, _all_denied, controls_ok) =
                unguarded_probe_row(&root, "lowil", None, &ctl.join("control.txt"), &run_low_il);
            println!("{line}");
            drop(serial);
            let path = scratch.path().to_path_buf();
            if let Err(e) = scratch.close() {
                println!(
                    "unguarded_probe scratch root NOT removed ({e}): residue_path='{}'",
                    path.display()
                );
            }
            assert!(controls_ok, "a control failed: the probe is blind: {line}");
        }

        /// Plan 126.1-75 (plan check W13), live: the unguarded shape against
        /// an AppContainer child (a per-test package registered with
        /// `nono::create_app_container_profile`, empty capabilities, the
        /// broker NoPty / nono-agentd shape), with NO package-SID DENY ACE on
        /// the sink (the guard skipped it: asserted). Every attempt must be
        /// denied for the skip to stay. Control: a directory granting the
        /// package SID full control, labelled Low (the lowbox token is
        /// Low-IL). The profile is deleted afterwards (RAII).
        #[test]
        #[ignore = "live: spawns real AppContainer children; run from a non-elevated PowerShell \
                    (plan 126.1-75)"]
        fn unguarded_shape_appcontainer_probe() {
            assert!(
                !probe_is_elevated(),
                "run from a NON-elevated shell: an elevated token holds the Administrators ACEs"
            );
            let serial = broker_test_sink_chain::serial();
            let scratch = tempfile::Builder::new()
                .prefix("nono-unguarded-ac-")
                .tempdir()
                .unwrap();
            let root = long_form(scratch.path());
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let container = format!("nono.probe75.{}.{nanos}", std::process::id());
            let profile = nono::create_app_container_profile(&container).unwrap();
            let package_sid =
                nono::package_sid_to_string(&nono::derive_app_container_sid(&container).unwrap())
                    .unwrap();
            let user = nono::current_user_sid_string().unwrap();
            let ctl = root.join("ctl");
            std::fs::create_dir(&ctl).unwrap();
            let full = |sid: &str| nono::ProtectedAce {
                sid: sid.to_string(),
                mask: nono::PROTECTED_ACE_FULL_CONTROL,
                inherit: true,
            };
            nono::apply_protected_dacl(&ctl, &[full("S-1-5-18"), full(&user), full(&package_sid)])
                .unwrap();
            nono::try_set_mandatory_label_at(&ctl, nono::MandatoryLevel::Low, 0x1).unwrap();
            let run = |command: &str| run_app_container(&container, command);
            let (line, all_denied, controls_ok) = unguarded_probe_row(
                &root,
                "appcontainer",
                Some(&package_sid),
                &ctl.join("control.txt"),
                &run,
            );
            println!("{line}");
            drop(profile);
            drop(serial);
            let path = scratch.path().to_path_buf();
            if let Err(e) = scratch.close() {
                println!(
                    "unguarded_probe scratch root NOT removed ({e}): residue_path='{}'",
                    path.display()
                );
            }
            assert!(controls_ok, "a control failed: the probe is blind: {line}");
            assert!(all_denied, "an attempt was not denied: {line}");
        }

        /// Plan 126.1-74: the broker's Legacy guard writes exactly the Medium
        /// NO_WRITE_UP label on a `legacy_real` sink, replacing a Low label
        /// already there, and the read-back (test seam: label write skipped)
        /// fails closed with the LegacyGuardFailed first sentence.
        #[test]
        fn broker_legacy_guard_writes_medium() {
            // The guard runs under a thread-local log capture (output
            // discarded). This test emits the Legacy warning; hitting that
            // tracing callsite for the first time on a thread with NO
            // subscriber, while a log-capturing test (broker_race_classified,
            // broker_legacy_warns_once_per_path) registers its own, can cache
            // the callsite's interest as "never", and that test then captures
            // nothing (measured: 1 of 12 runs of these two tests alone, about
            // half the full runs).
            let guard = |sink: &std::path::Path, sid: Option<&str>| {
                let mut out = None;
                capture_logs(|| out = Some(ensure_broker_receipt_sink_guarded(sink, sid)));
                out.unwrap()
            };
            let scratch = tempfile::tempdir().unwrap();
            let root = long_form(scratch.path());
            let medium = nono::MandatoryLabelAce {
                rid: 0x2000,
                mask: 0x1,
                flags: 0,
            };

            // No label before: exactly Medium NO_WRITE_UP after.
            let sink = legacy_real_probe_sink(&root, "plain");
            assert!(descriptor_and_labels(&sink).1.is_empty(), "precondition");
            guard(&sink, Some(TEST_PACKAGE_SID)).unwrap();
            assert_eq!(descriptor_and_labels(&sink).1, vec![medium]);
            assert!(
                descriptor_and_labels(&sink).0.contains("(D;"),
                "the DENY ACE for the package SID is present"
            );

            // The phase-118 Low label is replaced: one ACE remains.
            let sink = legacy_real_probe_sink(&root, "low");
            nono::try_set_mandatory_label_at(&sink, nono::MandatoryLevel::Low, 0x6).unwrap();
            guard(&sink, None).unwrap();
            assert_eq!(descriptor_and_labels(&sink).1, vec![medium]);

            // Read-back fails closed when the label did not land.
            let sink = legacy_real_probe_sink(&root, "skipped");
            nono::try_set_mandatory_label_at(&sink, nono::MandatoryLevel::Low, 0x6).unwrap();
            broker_sink_test_hooks::skip_next_label();
            let err = guard(&sink, None).unwrap_err();
            let text = err.to_string();
            let first =
                BrokerSinkHintCause::LegacyGuardFailed.first_sentence(&sink.display().to_string());
            assert!(text.lines().next().unwrap().contains(&first), "{text}");
            assert!(
                text.contains("did not read back as Medium NO_WRITE_UP (read [rid=0x1000 mask=0x6"),
                "{text}"
            );
            assert!(!broker_sink_test_hooks::take_skip_label(), "one-shot");
        }

        /// Plan 126.1-74 (R6-B-IN-04), mirror of
        /// `create_missing_sink_refuses_parent_junction`: a junction at the
        /// sink's parent is refused before the sink is created, naming a
        /// reparse point; nothing is created at the junction's target. A
        /// junction above the parent is refused too, and a real parent is
        /// accepted (positive control).
        #[test]
        fn broker_create_missing_sink_refuses_parent_junction() {
            let scratch = tempfile::tempdir().unwrap();
            let root = long_form(scratch.path());
            let elsewhere = root.join("elsewhere");
            std::fs::create_dir(&elsewhere).unwrap();
            let link = root.join("nono");
            mklink_junction(&link, &elsewhere);
            let sink = link.join("receipts");

            let err = broker_create_missing_sink(&sink).unwrap_err();
            let text = err.to_string();
            assert!(matches!(err, NonoError::Snapshot(_)), "{err:?}");
            assert!(
                text.contains("the sink's parent is a link or resolves elsewhere")
                    && text.contains("reparse point"),
                "{text}"
            );
            assert!(
                text.lines().next().unwrap().contains(
                    &BrokerSinkHintCause::CreateFailed.first_sentence(&sink.display().to_string())
                ),
                "{text}"
            );
            assert!(!elsewhere.join("receipts").exists(), "nothing created");
            assert!(ensure_broker_receipt_sink_guarded(&sink, None).is_err());
            assert!(!elsewhere.join("receipts").exists());

            // A junction above the parent.
            let real = root.join("real");
            std::fs::create_dir(&real).unwrap();
            let above = root.join("above");
            mklink_junction(&above, &real);
            let text = broker_create_missing_sink(&above.join("nono").join("receipts"))
                .unwrap_err()
                .to_string();
            assert!(text.contains("opens as"), "{text}");
            assert!(!real.join("nono").join("receipts").exists());

            // Positive control: a real parent.
            let sink = root.join("plain").join("receipts");
            broker_create_missing_sink(&sink).unwrap();
            assert!(sink.is_dir());
        }

        /// Plan 126.1-61 (structural secondary guard): in `run`, the `Ran`
        /// write's return value is bound to `segment_hold` before the child's
        /// `WaitForSingleObject(`, and the only `drop(segment_hold)` comes
        /// after `GetExitCodeProcess(`. The Refused writes are not bound.
        /// Plan 126.1-76: the `Ran` write moved into
        /// `broker_record_and_resume`, which returns its hold; `run` binds
        /// that return to `segment_hold`.
        #[test]
        fn run_keeps_hold_until_wait() {
            let src = include_str!("main.rs");
            let helper_start = src
                .find("fn broker_record_and_resume(")
                .expect("the decision-to-records step exists");
            let helper_end = helper_start + src[helper_start..].find("\n    \x7d\n").unwrap();
            let helper = &src[helper_start..helper_end];
            let ran = "let hold = record(nono::SessionOutcome::Ran);";
            assert_eq!(helper.matches(ran).count(), 1, "one Ran write: {helper}");
            assert!(helper.contains("Ok(hold)"), "the Ran hold is returned");
            assert_eq!(
                helper
                    .matches("drop(record(nono::SessionOutcome::Refused))")
                    .count(),
                2,
                "the Refused writes are not bound: {helper}"
            );

            let start = src.find("pub fn run(args: BrokerArgs)").unwrap();
            let end = start + src[start..].find("mod parse_args_tests").unwrap();
            let body = &src[start..end];

            let bind = "let segment_hold = broker_record_and_resume(";
            assert_eq!(body.matches(bind).count(), 1, "one hold binding in run");
            let bind_at = body.find(bind).unwrap();
            let call = &body[bind_at..bind_at + body[bind_at..].find(")?;").unwrap()];
            assert!(
                call.contains("record_broker_receipt("),
                "the hold comes from the real record write: {call}"
            );
            let wait_at = body
                .find("WaitForSingleObject(child_process.raw(), INFINITE)")
                .unwrap();
            let exit_at = body
                .find("GetExitCodeProcess(child_process.raw(), &mut exit_code)")
                .unwrap();
            assert!(bind_at < wait_at, "the hold is bound before the wait");
            let drop_stmt = "drop(segment_hold)";
            assert_eq!(body.matches(drop_stmt).count(), 1, "one explicit release");
            let drop_at = body.find(drop_stmt).unwrap();
            assert!(
                drop_at > exit_at,
                "the hold is released only after the exit code is read"
            );
            let between = &body[bind_at + bind.len()..wait_at];
            assert!(
                !between.contains("segment_hold"),
                "segment_hold is not moved or dropped before the wait"
            );
        }

        #[test]
        fn broker_chain_file_created_protected() {
            let sink = tempfile::tempdir().unwrap();
            let id = "mirror-protected";
            let mut writer = BrokerReceiptWriter::new(id, sink.path()).unwrap();
            for _ in 0..3 {
                writer.write_receipt(&receipt_of(id)).unwrap();
            }
            let path = sink.path().join(format!("{id}.broker.jsonl"));
            assert_eq!(std::fs::read_to_string(&path).unwrap().lines().count(), 3);

            let user = nono::current_user_sid_string().unwrap();
            let sddl = nono::owner_dacl_sddl(&path).unwrap();
            let dacl = &sddl[sddl.find("D:").unwrap()..];
            assert!(dacl.starts_with("D:P"), "protected: {sddl}");
            assert!(!dacl.contains("ID;"), "no inherited ACE: {sddl}");
            assert_eq!(dacl.matches("(A;").count(), 4, "{sddl}");
            for ace in [
                "(A;;FA;;;SY)".to_string(),
                "(A;;FA;;;BA)".to_string(),
                format!("(A;;0x12008d;;;{user})"),
                "(A;;FR;;;OW)".to_string(),
            ] {
                assert!(dacl.contains(&ace), "{ace} missing: {sddl}");
            }
            // Append only on disk: a FILE_WRITE_DATA open is denied.
            let write = std::fs::OpenOptions::new().write(true).open(&path);
            assert_eq!(write.map(|_| ()).unwrap_err().raw_os_error(), Some(5));
            // A second writer resumes the chain through the shape check.
            let mut again = BrokerReceiptWriter::new(id, sink.path()).unwrap();
            assert_eq!(again.sequence, 3);
            again.write_receipt(&receipt_of(id)).unwrap();
        }

        #[test]
        fn broker_resume_refuses_foreign_shape() {
            let sink = tempfile::tempdir().unwrap();

            // Inherited DACL (plain write).
            let inherited = "mirror-inherited";
            std::fs::write(sink.path().join(format!("{inherited}.broker.jsonl")), b"").unwrap();
            let err = BrokerReceiptWriter::new(inherited, sink.path()).unwrap_err();
            assert!(
                err.to_string()
                    .contains("not the protected chain-file shape"),
                "{err}"
            );

            // Protected, but with an extra allow ACE.
            let extra = "mirror-extra-ace";
            let user = nono::current_user_sid_string().unwrap();
            let mut entries = broker_chain_file_entries(&user);
            entries.push(nono::ProtectedAce {
                sid: "S-1-1-0".to_string(),
                mask: 0x0012_0089,
                inherit: false,
            });
            drop(
                nono::create_file_with_protected_dacl(
                    &sink.path().join(format!("{extra}.broker.jsonl")),
                    &entries,
                    MIRROR_CHAIN_FILE_APPEND_ACCESS,
                )
                .unwrap(),
            );
            let err = BrokerReceiptWriter::new(extra, sink.path()).unwrap_err();
            assert!(
                err.to_string()
                    .contains("not the protected chain-file shape"),
                "{err}"
            );

            // Positive control: the exact shape resumes.
            let good = "mirror-good-shape";
            drop(
                nono::create_file_with_protected_dacl(
                    &sink.path().join(format!("{good}.broker.jsonl")),
                    &broker_chain_file_entries(&user),
                    MIRROR_CHAIN_FILE_APPEND_ACCESS,
                )
                .unwrap(),
            );
            BrokerReceiptWriter::new(good, sink.path()).expect("the exact shape resumes");
        }

        #[test]
        fn broker_hardened_sink_writes_nothing() {
            let parent = tempfile::tempdir().unwrap();
            let (sink, _seam) = auto_created_sink(parent.path());
            assert_eq!(broker_sink_verdict(&sink).unwrap(), BROKER_HARDENED);
            let before = descriptor_snapshot(&sink);
            assert!(before.1.is_none(), "the auto-create writes no label");
            let user = nono::current_user_sid_string().unwrap();
            let dacl = &before.0[before.0.find("D:").unwrap()..];
            assert!(
                !dacl.contains(&user),
                "the creating user holds no ACE of its own: {}",
                before.0
            );
            ensure_broker_receipt_sink_guarded(&sink, Some(TEST_PACKAGE_SID)).unwrap();
            assert_eq!(descriptor_snapshot(&sink), before, "no DENY ACE, no label");
            assert!(!broker_sink_dacl_has_ace_for(&sink, TEST_PACKAGE_SID).unwrap());
            // Measured: the creating user cannot re-ACL its own auto-created sink.
            assert!(nono::revoke_sid_on_path(&sink, TEST_PACKAGE_SID).is_err());

            // A plain tempdir (inherited DACL) is Legacy and still gets both guards.
            let legacy = tempfile::tempdir().unwrap();
            assert_eq!(
                broker_sink_verdict(legacy.path()).unwrap(),
                broker_legacy(BrokerLegacyReason::Descriptor)
            );
            ensure_broker_receipt_sink_guarded(legacy.path(), Some(TEST_PACKAGE_SID)).unwrap();
            assert!(broker_sink_dacl_has_ace_for(legacy.path(), TEST_PACKAGE_SID).unwrap());
            assert!(nono::read_mandatory_label_ace(legacy.path())
                .unwrap()
                .is_some());
            nono::revoke_sid_on_path(legacy.path(), TEST_PACKAGE_SID).unwrap();
        }

        /// Plan 126.1-75 (R6-B-WR-01, mirror of
        /// `unguarded_sink_no_descriptor_write` and
        /// `unguarded_revoke_writes_nothing`): on a writer-created capped
        /// sink forced to `Legacy(ForeignOwner)` (test seam), and on the same
        /// sink unforced (`Legacy(UntrustedAncestor)`: its %TEMP% ancestors
        /// are user-owned), the broker guard returns Ok and writes nothing;
        /// dropping a `BrokerSinkSidGuard` writes and logs nothing.
        #[test]
        fn broker_unguarded_sink_no_descriptor_write() {
            let guard = |sink: &std::path::Path| {
                let mut out = None;
                capture_logs(|| {
                    out = Some(ensure_broker_receipt_sink_guarded(
                        sink,
                        Some(TEST_PACKAGE_SID),
                    ))
                });
                out.unwrap()
            };
            let scratch = tempfile::tempdir().unwrap();
            let sink = long_form(scratch.path()).join("nono").join("receipts");
            broker_create_missing_sink(&sink).unwrap();
            let before = descriptor_and_labels(&sink);
            assert!(before.1.is_empty(), "no label: {:?}", before.1);

            let force = broker_sink_test_hooks::ForceForeignOwner::sink(&sink);
            assert_eq!(
                broker_sink_verdict(&sink).unwrap(),
                broker_legacy(BrokerLegacyReason::ForeignOwner)
            );
            guard(&sink).unwrap();
            assert_eq!(descriptor_and_labels(&sink), before, "nothing written");
            assert!(!broker_sink_dacl_has_ace_for(&sink, TEST_PACKAGE_SID).unwrap());
            let logs = capture_logs(|| {
                drop(BrokerSinkSidGuard::new(
                    sink.clone(),
                    TEST_PACKAGE_SID.to_string(),
                ));
            });
            assert!(logs.is_empty(), "nothing logged: {logs}");
            assert_eq!(descriptor_and_labels(&sink), before, "no revoke write");
            drop(force);

            let serial = broker_test_sink_chain::serial();
            assert!(matches!(
                broker_sink_verdict(&sink).unwrap().1,
                BrokerLegacyReason::UntrustedAncestor(_)
            ));
            guard(&sink).unwrap();
            drop(serial);
            assert_eq!(descriptor_and_labels(&sink), before, "nothing written");
        }

        #[test]
        fn broker_sink_sid_guard_no_write_without_ace() {
            // Hardened: no revoke attempt (it would be denied and warn).
            let parent = tempfile::tempdir().unwrap();
            let (sink, _seam) = auto_created_sink(parent.path());
            assert!(
                nono::revoke_sid_on_path(&sink, TEST_PACKAGE_SID).is_err(),
                "precondition: a revoke write on the hardened sink is denied, so any attempt logs"
            );
            let before = descriptor_snapshot(&sink);
            let logs = capture_logs(|| {
                drop(BrokerSinkSidGuard::new(
                    sink.clone(),
                    TEST_PACKAGE_SID.to_string(),
                ));
            });
            assert!(logs.is_empty(), "nothing logged: {logs}");
            assert_eq!(descriptor_snapshot(&sink), before);

            // Legacy with the ACE applied: drop removes it.
            let legacy = tempfile::tempdir().unwrap();
            ensure_broker_receipt_sink_guarded(legacy.path(), Some(TEST_PACKAGE_SID)).unwrap();
            assert!(broker_sink_dacl_has_ace_for(legacy.path(), TEST_PACKAGE_SID).unwrap());
            drop(BrokerSinkSidGuard::new(
                legacy.path().to_path_buf(),
                TEST_PACKAGE_SID.to_string(),
            ));
            assert!(!broker_sink_dacl_has_ace_for(legacy.path(), TEST_PACKAGE_SID).unwrap());
        }

        /// The mirrored classifier agrees with the CLI's on the same rows
        /// (the CLI's `sink_shape_*_variants` cover the full table).
        #[test]
        fn broker_classifier_mirror_rows() {
            let base = "(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;;0x1200af;;;BU)";
            let user = "S-1-5-21-1-2-3-1001";
            for (sddl, want) in [
                (format!("O:BAD:P{base}"), BrokerSinkShape::Hardened),
                (
                    format!("O:{user}D:P{base}(A;;0x1200a9;;;OW)"),
                    BrokerSinkShape::Hardened,
                ),
                (format!("O:{user}D:P{base}"), BrokerSinkShape::Legacy),
                (format!("O:BAD:{base}"), BrokerSinkShape::Legacy),
                (
                    "O:BAD:P(A;OICI;FA;;;SY)(A;OICI;0x1301bf;;;BU)".to_string(),
                    BrokerSinkShape::Legacy,
                ),
                (
                    "O:BAD:P(A;OICI;FA;;;SY)(A;OICI;0x1f01ff;;;BU)".to_string(),
                    BrokerSinkShape::Legacy,
                ),
                (
                    format!("O:BAD:P{base}(A;OICI;FA;;;CO)"),
                    BrokerSinkShape::Legacy,
                ),
                (
                    "O:BAD:NO_ACCESS_CONTROL".to_string(),
                    BrokerSinkShape::Legacy,
                ),
            ] {
                assert_eq!(
                    broker_classify_sink_sddl(&sddl, &[], user).0,
                    want,
                    "{sddl}"
                );
            }
            // Plan 59: the classifier now takes every label ACE (was a
            // `has_low_label` bool); an effective Low label is Legacy(Label).
            let low = nono::MandatoryLabelAce {
                rid: 0x1000,
                mask: 0x1,
                flags: 0,
            };
            assert_eq!(
                broker_classify_sink_sddl(&format!("O:BAD:P{base}"), &[low], user),
                broker_legacy(BrokerLegacyReason::Label),
                "a Low label is Legacy"
            );
        }

        /// The shared rule table, read from the CLI crate (plan 126.1-59):
        /// the broker's copy of the rule is asserted against the SAME rows as
        /// the CLI's `sink_rule_rows_cli`, `sink_rule_rows_ancestor` and
        /// `broad_grant_rows`.
        const SINK_RULE_ROWS: &str = include_str!("../../nono-cli/src/sink_rule_rows.txt");

        /// The row kinds this reader knows; any other kind panics (mirror of
        /// `rule_table::KNOWN_KINDS`).
        const KNOWN_KINDS: [&str; 4] = ["sink", "ancestor", "broad", "guard"];

        /// Every data row of `kind`, as (line, 7 trimmed columns). Panics on
        /// a malformed row or an unknown kind, so no row is silently dropped.
        fn table_rows<'a>(table: &'a str, kind: &str) -> Vec<(usize, Vec<&'a str>)> {
            let mut out = Vec::new();
            for (i, raw) in table.lines().enumerate() {
                let line = i + 1;
                let text = raw.trim();
                if text.is_empty() || text.starts_with('#') {
                    continue;
                }
                let cols: Vec<&str> = text.split('|').map(str::trim).collect();
                assert_eq!(cols.len(), 7, "line {line}: 7 columns expected: {raw}");
                assert!(
                    KNOWN_KINDS.contains(&cols[0]),
                    "line {line}: unknown row kind {:?}",
                    cols[0]
                );
                if cols[0] == kind {
                    out.push((line, cols));
                }
            }
            out
        }

        fn parse_hex(field: &str, line: usize) -> u32 {
            u32::from_str_radix(field, 16)
                .unwrap_or_else(|_| panic!("line {line}: {field:?} is not hex"))
        }

        fn parse_labels(field: &str, line: usize) -> Vec<nono::MandatoryLabelAce> {
            if field == "-" {
                return Vec::new();
            }
            field
                .split(',')
                .map(|ace| {
                    let parts: Vec<&str> = ace.split(':').collect();
                    assert_eq!(parts.len(), 3, "line {line}: label {ace:?}");
                    nono::MandatoryLabelAce {
                        rid: parse_hex(parts[0], line),
                        mask: parse_hex(parts[1], line),
                        flags: u8::try_from(parse_hex(parts[2], line))
                            .unwrap_or_else(|_| panic!("line {line}: flags {ace:?}")),
                    }
                })
                .collect()
        }

        /// Plan 126.1-59 (R5-B-WR-01 rule half): every row of the CLI's rule
        /// table, of all three kinds, gives the expected result through the
        /// broker's functions.
        #[test]
        fn broker_sink_rule_rows() {
            let mut failures = Vec::new();

            let sink = table_rows(SINK_RULE_ROWS, "sink");
            for (line, cols) in &sink {
                let shape = match cols[1] {
                    "Hardened" => BrokerSinkShape::Hardened,
                    "Legacy" => BrokerSinkShape::Legacy,
                    other => panic!("line {line}: unknown verdict {other:?}"),
                };
                let reason = match cols[2] {
                    "None" => BrokerLegacyReason::None,
                    "Descriptor" => BrokerLegacyReason::Descriptor,
                    "ForeignOwner" => BrokerLegacyReason::ForeignOwner,
                    "Label" => BrokerLegacyReason::Label,
                    other => panic!("line {line}: unknown sink reason {other:?}"),
                };
                assert_eq!(
                    shape == BrokerSinkShape::Hardened,
                    reason == BrokerLegacyReason::None,
                    "line {line}: Hardened exactly when the reason is None"
                );
                let labels = parse_labels(cols[4], *line);
                let got = broker_classify_sink_sddl(cols[5], &labels, cols[3]);
                let want = (shape, reason);
                if got != want {
                    failures.push(format!(
                        "sink line {line} ({}): want {want:?}, got {got:?}",
                        cols[6]
                    ));
                }
            }

            let ancestor = table_rows(SINK_RULE_ROWS, "ancestor");
            for (line, cols) in &ancestor {
                let ok = match cols[1] {
                    "Ok" => true,
                    "Err" => false,
                    other => panic!("line {line}: ancestor verdict {other:?} is not Ok or Err"),
                };
                assert!(
                    cols[2..5].iter().all(|c| *c == "-"),
                    "line {line}: an ancestor row has no reason, user or labels"
                );
                let got = broker_classify_ancestor_sddl(cols[5]);
                if got.is_ok() != ok {
                    failures.push(format!(
                        "ancestor line {line} ({}): want ok={ok}, got {got:?}",
                        cols[6]
                    ));
                }
            }

            let broad = table_rows(SINK_RULE_ROWS, "broad");
            for (line, cols) in &broad {
                let want = match cols[1] {
                    "true" => true,
                    "false" => false,
                    other => panic!("line {line}: broad verdict {other:?} is not true or false"),
                };
                assert!(
                    cols[2..5].iter().all(|c| *c == "-"),
                    "line {line}: a broad row has no reason, user or labels"
                );
                let got = broker_broad_principal_can_reacl_or_delete(cols[5]);
                if got != want {
                    failures.push(format!(
                        "broad line {line} ({}): want {want}, got {got}",
                        cols[6]
                    ));
                }
            }

            assert!(failures.is_empty(), "{}", failures.join("\n"));
            // Floors, so an emptied or renamed kind cannot pass vacuously.
            assert!(sink.len() >= 34, "sink rows: {}", sink.len());
            assert!(ancestor.len() >= 17, "ancestor rows: {}", ancestor.len());
            assert!(broad.len() >= 16, "broad rows: {}", broad.len());
            for reason in ["None", "Descriptor", "ForeignOwner", "Label"] {
                assert!(
                    sink.iter().any(|(_, c)| c[2] == reason),
                    "no sink row covers {reason}"
                );
            }
            assert!(ancestor.iter().any(|(_, c)| c[1] == "Ok"));
            assert!(ancestor.iter().any(|(_, c)| c[1] == "Err"));
            assert!(broad.iter().any(|(_, c)| c[1] == "true"));
            assert!(broad.iter().any(|(_, c)| c[1] == "false"));
            println!(
                "broker_sink_rule_rows checked sink={} ancestor={} broad={}",
                sink.len(),
                ancestor.len(),
                broad.len()
            );
        }

        /// Plan 126.1-75 (R6-B-WR-01): the broker's decision over the SAME
        /// `guard` rows as the CLI's `guard_rows_cli`.
        #[test]
        fn broker_guard_rows() {
            let rows = table_rows(SINK_RULE_ROWS, "guard");
            assert!(rows.len() >= 6, "at least 6 guard rows, got {}", rows.len());
            let mut failures = Vec::new();
            for (line, cols) in &rows {
                let want = match cols[1] {
                    "Unguarded" => BrokerLegacyGuardAction::Unguarded,
                    "Guard" => BrokerLegacyGuardAction::Guard,
                    other => panic!("line {line}: guard action {other:?}"),
                };
                let reason = match cols[2] {
                    "Descriptor" => BrokerLegacyReason::Descriptor,
                    "ForeignOwner" => BrokerLegacyReason::ForeignOwner,
                    "Label" => BrokerLegacyReason::Label,
                    "UntrustedAncestor" => {
                        BrokerLegacyReason::UntrustedAncestor(PathBuf::from(r"C:\ProgramData\nono"))
                    }
                    other => panic!("line {line}: unknown guard reason {other:?}"),
                };
                assert!(
                    cols[3] == "-" && cols[5] == "-",
                    "line {line}: a guard row has no user or SDDL"
                );
                let got = broker_legacy_guard_action(&reason, &parse_labels(cols[4], *line));
                if got != want {
                    failures.push(format!(
                        "guard line {line} ({}): want {want:?}, got {got:?}",
                        cols[6]
                    ));
                }
            }
            assert!(failures.is_empty(), "{}", failures.join("\n"));
            assert!(rows.iter().any(|(_, c)| c[1] == "Unguarded"));
            assert!(rows.iter().any(|(_, c)| c[1] == "Guard"));
            println!("broker_guard_rows checked={}", rows.len());
        }

        /// A kind the reader does not know panics instead of being skipped.
        #[test]
        #[should_panic(expected = "unknown row kind")]
        fn broker_sink_rule_rows_unknown_kind_panics() {
            let _ = table_rows("bogus | Ok | - | - | - | O:BAD:P | x\n", "sink");
        }

        /// Plan 126.1-59: the broker's alias map equals the CLI's, read from
        /// the CLI source (`alias_to_sid`'s arms, each constant resolved to
        /// its value), so WD, AU, IU and CO map like the CLI's.
        #[test]
        fn broker_alias_map_complete() {
            let cli = include_str!("../../nono-cli/src/receipt_sink.rs");
            let body = &cli[cli.find("\npub(crate) fn alias_to_sid(").unwrap()..];
            let body = &body[..body.find("\n\x7d\n").unwrap()];
            let resolve = |name: &str| -> String {
                if name == "OWNER_RIGHTS_SID" {
                    // The CLI imports this one from the core library.
                    return nono::OWNER_RIGHTS_SID.to_string();
                }
                let key = format!("\nconst {name}: &str =");
                let at = cli
                    .find(&key)
                    .unwrap_or_else(|| panic!("CLI constant {name} is missing"));
                let rest = &cli[at + key.len()..];
                let value = &rest[..rest.find(';').unwrap()];
                value.trim().trim_matches('"').to_string()
            };
            let mut arms = Vec::new();
            for line in body.lines() {
                let line = line.trim();
                let Some(alias) = line.strip_prefix('"') else {
                    continue;
                };
                let (alias, rest) = alias.split_once('"').unwrap();
                let name = rest
                    .trim()
                    .strip_prefix("=>")
                    .unwrap()
                    .trim()
                    .trim_end_matches(',');
                arms.push((alias.to_string(), resolve(name)));
            }
            assert_eq!(arms.len(), 8, "the CLI maps 8 aliases: {arms:?}");
            for (alias, sid) in &arms {
                assert!(sid.starts_with("S-1-"), "{alias} -> {sid}");
                assert_eq!(mirror_alias_to_sid(alias), sid, "{alias}");
            }
            for (alias, sid) in [
                ("WD", "S-1-1-0"),
                ("AU", "S-1-5-11"),
                ("IU", "S-1-5-4"),
                ("CO", "S-1-3-0"),
            ] {
                assert_eq!(mirror_alias_to_sid(alias), sid, "{alias}");
                // The alias and the full-SID form of one ACE get the same verdict.
                let base = "(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;;0x1200af;;;BU)";
                let user = "S-1-5-21-1-2-3-1001";
                let a = broker_classify_sink_sddl(
                    &format!("O:BAD:P{base}(A;;FR;;;{alias})"),
                    &[],
                    user,
                );
                let s =
                    broker_classify_sink_sddl(&format!("O:BAD:P{base}(A;;FR;;;{sid})"), &[], user);
                assert_eq!(a, s, "{alias} vs {sid}");
                assert_eq!(a, broker_legacy(BrokerLegacyReason::Descriptor), "{alias}");
            }
            // An unknown alias passes through unchanged and matches nothing.
            assert_eq!(mirror_alias_to_sid("AC"), "AC");
        }

        /// The reason texts equal the CLI's `LegacyReason` Display texts, read
        /// from the CLI source.
        #[test]
        fn broker_reason_texts_match_cli() {
            let cli: String = include_str!("../../nono-cli/src/receipt_sink.rs")
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                // The CLI writes the long texts across `\`-continued lines;
                // with whitespace collapsed a continuation reads ` \ `.
                .replace(" \\ ", " ");
            for reason in [
                BrokerLegacyReason::None,
                BrokerLegacyReason::Descriptor,
                BrokerLegacyReason::ForeignOwner,
                BrokerLegacyReason::Label,
            ] {
                let text = reason.to_string();
                let found = cli.contains(&format!("\"{text}\""));
                assert!(found, "{reason:?}: {text:?} is not a CLI LegacyReason text");
            }
            let ancestor =
                BrokerLegacyReason::UntrustedAncestor(PathBuf::from(r"C:\ProgramData\nono"))
                    .to_string();
            assert_eq!(
                ancestor,
                "its ancestor C:\\ProgramData\\nono is not owned by SYSTEM, Administrators or \
                 TrustedInstaller, or lets another principal re-ACL, re-own, rename or delete it"
            );
        }
    }

    /// Phase 31 Plan 31-02 Task 2 — Nyquist gap-fill: pin the broker
    /// command-line builder's quoting behavior. The Win32 CommandLine grammar
    /// is fragile; quoting bugs here would silently mis-tokenize the spawned
    /// shell's argv on the other side of `CreateProcessAsUserW`.
    #[cfg(test)]
    #[allow(clippy::unwrap_used)]
    mod build_command_line_tests {
        use super::*;
        use std::path::PathBuf;

        fn args(shell_path: &str, shell_args: Vec<String>) -> BrokerArgs {
            BrokerArgs {
                shell_path: PathBuf::from(shell_path),
                shell_args,
                inherit_handles: vec![],
                cwd: PathBuf::from(r"C:\"),
                no_pty: false,
                app_container_name: None,
                receipt_sink_base: None,
            }
        }

        /// Decode the trailing-null UTF-16 buffer back to a `String` for
        /// human-readable assertions. Drops the trailing 0 terminator.
        fn decode(wide: &[u16]) -> String {
            assert!(
                !wide.is_empty(),
                "command line must have at least the null terminator"
            );
            String::from_utf16_lossy(&wide[..wide.len() - 1])
        }

        /// D-08 contract: shell_path is ALWAYS quoted, even if it contains no
        /// whitespace, so the path-with-spaces case (e.g. `C:\Program Files\...`)
        /// can never be silently mis-tokenized.
        #[test]
        fn build_command_line_quotes_shell_path() {
            let a = args(r"C:\Windows\System32\powershell.exe", vec![]);
            let wide = build_command_line(&a);
            let s = decode(&wide);
            assert_eq!(
                s, "\"C:\\Windows\\System32\\powershell.exe\"",
                "shell_path must always be enclosed in literal double-quotes"
            );
        }

        /// Simple args (no whitespace, no quotes) round-trip without quoting.
        /// Order matches argv order.
        #[test]
        fn build_command_line_appends_simple_args() {
            let a = args(
                r"C:\foo.exe",
                vec!["-NoLogo".to_string(), "-NoProfile".to_string()],
            );
            let wide = build_command_line(&a);
            let s = decode(&wide);
            assert_eq!(
                s, "\"C:\\foo.exe\" -NoLogo -NoProfile",
                "simple args must be appended unquoted in argv order"
            );
        }

        /// Args containing whitespace MUST be enclosed in double-quotes so the
        /// child's CRT command-line parser tokenizes them as a single argv
        /// entry. Without this, "hello world" would arrive as two separate args.
        #[test]
        fn build_command_line_quotes_args_with_whitespace() {
            let a = args(r"C:\foo.exe", vec!["hello world".to_string()]);
            let wide = build_command_line(&a);
            let s = decode(&wide);
            assert!(
                s.contains("\"hello world\""),
                "whitespace-bearing args must be quoted; got: {s}"
            );
        }

        /// Embedded literal quotes in args must be doubled (PowerShell
        /// convention). Failure here would either truncate the arg at the
        /// embedded quote or leave the command line unbalanced.
        #[test]
        fn build_command_line_doubles_embedded_quotes() {
            let a = args(r"C:\foo.exe", vec!["a\"b".to_string()]);
            let wide = build_command_line(&a);
            let s = decode(&wide);
            assert!(
                s.contains("\"a\"\"b\""),
                "embedded quotes must be doubled (PowerShell convention); got: {s}"
            );
        }

        /// Win32 CommandLine MUST be null-terminated UTF-16. Without the
        /// trailing null, `CreateProcessAsUserW` reads past the buffer end.
        #[test]
        fn build_command_line_terminates_with_null() {
            let a = args(r"C:\foo.exe", vec!["a".to_string()]);
            let wide = build_command_line(&a);
            assert_eq!(
                wide.last(),
                Some(&0),
                "command line buffer must be null-terminated UTF-16"
            );
        }
    }

    /// CINT-03 forced-unavailable regression (Phase 117-07). Only compiled
    /// with `--features layer-fault-injection`; a default build contains
    /// neither `force_app_container_unavailable` nor this test.
    #[cfg(feature = "layer-fault-injection")]
    #[cfg(test)]
    #[allow(clippy::unwrap_used)]
    mod app_container_force_unavailable_tests {
        use super::*;
        use nono::NonoError;

        /// With the broker's AppContainer force-unavailable seam armed,
        /// `run()` refuses to construct `SECURITY_CAPABILITIES` and returns
        /// `NonoError::LayerAttestationFailed` before ever calling
        /// `CreateProcessW` with `PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES`.
        /// RESEARCH finding 2: this is the ONLY place the real AppContainer
        /// construction can be exercised — the actual lowbox child is
        /// spawned inside the broker's own process, never visible to a hook
        /// on nono-cli's side alone.
        ///
        /// `create_app_container_profile`/`derive_app_container_sid` run for
        /// real before our check (matching the plan's exact insertion point,
        /// mirroring `nono::sandbox::windows::create_app_container_profile_round_trips`'s
        /// environment-sensitivity discipline): if THIS specific environment
        /// rejects AppContainer profile registration, that is reported loudly
        /// (D-31) rather than silently skipped, and is distinguishable from an
        /// actual seam failure by error variant.
        #[test]
        fn run_fails_when_app_container_forced_unavailable() {
            let name = format!("nono.test.117-07.{}", std::process::id());
            let args = BrokerArgs {
                shell_path: PathBuf::from(r"C:\Windows\System32\cmd.exe"),
                shell_args: vec![],
                // Fake-but-nonzero/non-MAX handle values: UpdateProcThreadAttribute
                // does not dereference or validate handles when building the
                // attribute list (only CreateProcess does), and our
                // force-unavailable check fires before CreateProcessW is ever
                // reached.
                inherit_handles: vec![0x100 as HANDLE, 0x200 as HANDLE, 0x300 as HANDLE],
                cwd: PathBuf::from(r"C:\"),
                no_pty: true,
                app_container_name: Some(name),
                receipt_sink_base: None,
            };

            force_app_container_unavailable(true);
            let result = run(args);
            // Always reset the flag, even on assertion failure, so this test
            // cannot leak state into other tests in the same binary.
            force_app_container_unavailable(false);

            match result {
                Err(NonoError::LayerAttestationFailed { layer, reason }) => {
                    assert_eq!(layer, "AppContainerProfile");
                    assert!(
                        reason.contains("forced unavailable"),
                        "reason must explain the forced-unavailable seam: {reason}"
                    );
                }
                Err(NonoError::SandboxInit(msg)) => {
                    eprintln!(
                        "skipping strict assertion for run_fails_when_app_container_forced_unavailable: \
                         this environment rejected AppContainer profile registration/derivation \
                         BEFORE the force-unavailable check could fire: {msg} \
                         (D-31: reported, not silently skipped; the live UAT run is the proof)"
                    );
                }
                Err(other) => panic!(
                    "expected NonoError::LayerAttestationFailed (or environment-limited \
                     SandboxInit before the seam) while forced unavailable, got Err({other})"
                ),
                Ok(_) => panic!(
                    "expected an Err while the AppContainer force-unavailable seam is armed, got Ok"
                ),
            }
        }
    }
}

#[cfg(windows)]
fn main() {
    // Tracing → broker's stderr; nono.exe's WindowsSupervisorRuntime captures
    // broker stderr per existing log routing (Claude's Discretion: stderr-only,
    // no separate file).
    //
    // EnvFilter resolution: explicit `match` (not `unwrap_or_else`) — CLAUDE.md
    // § Unwrap Policy. RUST_LOG override → use it; otherwise default to "info".
    let env_filter = match tracing_subscriber::EnvFilter::try_from_default_env() {
        Ok(filter) => filter,
        Err(_) => tracing_subscriber::EnvFilter::new("info"),
    };
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(env_filter)
        .init();

    let raw: Vec<std::ffi::OsString> = std::env::args_os().collect();
    match broker::parse_args(&raw).and_then(broker::run) {
        Ok(code) => std::process::exit(code),
        Err(e) => {
            tracing::error!(error = %e, "broker: fatal error");
            eprintln!("nono-shell-broker: {e}");
            std::process::exit(2);
        }
    }
}
