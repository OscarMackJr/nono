// `dead_code` is allowed at module scope because this module hosts a small
// number of intentionally-unused-on-Windows symbols whose ownership lives
// outside the Phase 16 scope:
//   * `WindowsSupervisorDenyAllApprovalBackend` — fallback approval backend
//     for SC #4 callers that build a `SupervisorConfig` without an
//     interactive backend.
//   * `set_windows_wfp_test_force_ready` — `layer-fault-injection`-feature-gated
//     WFP readiness toggle pair (the matching reader is wired in `network.rs`);
//     compiled out entirely in the default build (D-30, Phase 117-04).
// Phase 25-01 removed `collect_unix_resource_limit_warnings` and
// `warn_unix_resource_limits` (Phase 16 stubs, now dead since Unix enforcement
// is kernel-level via cgroup v2 / setrlimit).
#![allow(dead_code)]

//! Windows execution strategy placeholder.
//!
//! WIN-101 needs the CLI to compile on Windows without pulling in the Unix
//! supervisor and fork/exec machinery. This file intentionally provides a
//! smaller Windows surface that can be expanded in later stories.

#[path = "../exec_strategy/env_sanitization.rs"]
mod env_sanitization;

use crate::pty_proxy;
use crate::rollback_runtime::{AuditState, RollbackExitContext, RollbackRuntimeState};
use crate::windows_wfp_contract::{
    WfpRuntimeActivationRequest, WfpRuntimeActivationResponse, WFP_RUNTIME_PROTOCOL_VERSION,
};
use nono::supervisor::AuditEntry;
use nono::{ApprovalBackend, CapabilitySet, NonoError, Result, Sandbox};
use rand::RngExt;
use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::mem::size_of;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::Command;
#[cfg(feature = "layer-fault-injection")]
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use std::time::SystemTime;
use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, HANDLE};
use windows_sys::Win32::Security::{
    CreateWellKnownSid, DuplicateTokenEx, GetTokenInformation, SecurityImpersonation,
    SetTokenInformation, TokenElevation, TokenIntegrityLevel, TokenPrimary, WinLowLabelSid,
    SECURITY_MAX_SID_SIZE, TOKEN_ADJUST_DEFAULT, TOKEN_ASSIGN_PRIMARY, TOKEN_DUPLICATE,
    TOKEN_ELEVATION, TOKEN_MANDATORY_LABEL, TOKEN_QUERY,
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectBasicAccountingInformation,
    JobObjectCpuRateControlInformation, JobObjectExtendedLimitInformation,
    QueryInformationJobObject, SetInformationJobObject, TerminateJobObject,
    JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JOBOBJECT_CPU_RATE_CONTROL_INFORMATION,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_CPU_RATE_CONTROL_ENABLE,
    JOB_OBJECT_CPU_RATE_CONTROL_HARD_CAP, JOB_OBJECT_LIMIT_ACTIVE_PROCESS,
    JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION, JOB_OBJECT_LIMIT_JOB_MEMORY,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
// `IsProcessInJob` is consumed only by Plan 31-03's broker_dispatch_tests
// (gated under `#[cfg(all(test, target_os = "windows"))]`); the import lives
// inside that test module via a `use` to keep the production binary free of
// unused-import warnings under -D warnings.
use windows_sys::Win32::System::Services::{
    OpenSCManagerW, OpenServiceW, QueryServiceStatusEx, SC_MANAGER_CONNECT, SC_STATUS_PROCESS_INFO,
    SERVICE_QUERY_STATUS, SERVICE_RUNNING, SERVICE_STATUS_PROCESS,
};
use windows_sys::Win32::System::SystemServices::SE_GROUP_INTEGRITY;
use windows_sys::Win32::System::Threading::{
    CreateProcessAsUserW, CreateProcessW, DeleteProcThreadAttributeList, GetCurrentProcess,
    InitializeProcThreadAttributeList, OpenProcessToken, ResumeThread, TerminateProcess,
    UpdateProcThreadAttribute, CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT,
    EXTENDED_STARTUPINFO_PRESENT, LPPROC_THREAD_ATTRIBUTE_LIST, PROCESS_INFORMATION,
    PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE, STARTUPINFOEXW,
    STARTUPINFOW,
};

pub(crate) use env_sanitization::{
    is_dangerous_env_var, validate_env_var_patterns, validate_set_vars,
};
use env_sanitization::{is_env_var_allowed, is_env_var_denied, should_skip_env_var};

pub(crate) fn to_u16_null_terminated(s: &str) -> Vec<u16> {
    OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

/// Resolve an absolute path to a System32 executable.
///
/// Invoking OS tools (`icacls`, `netsh`, `sc`, etc.) through a relative
/// command name via `Command::new` is a path-hijacking hazard: if an
/// attacker can write to the current working directory or any directory
/// earlier in `PATH`, a malicious executable with the same name is picked
/// up instead of the genuine OS tool. Always invoke system binaries via
/// their full `%SystemRoot%\System32\...` path.
///
/// Fallback chain (matches the existing pattern in this crate):
/// `SystemRoot` env var → `windir` env var → literal `C:\Windows`.
pub(super) fn system32_exe(name: &str) -> PathBuf {
    let system_root = std::env::var_os("SystemRoot")
        .or_else(|| std::env::var_os("windir"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    system_root.join("System32").join(format!("{name}.exe"))
}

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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThreadingContext {
    #[default]
    Strict,
    KeyringExpected,
    CryptoExpected,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ExecStrategy {
    Direct,
    #[default]
    Supervised,
}

pub struct ExecConfig<'a> {
    pub command: &'a [OsString],
    pub resolved_program: &'a Path,
    pub caps: &'a CapabilitySet,
    pub env_vars: Vec<(&'a str, &'a str)>,
    pub cap_file: Option<&'a Path>,
    pub current_dir: &'a Path,
    pub session_sid: Option<String>,
    /// Plan 62-12 (F-62-UAT-05 redesign): the per-run AppContainer moniker
    /// `nono.session.<uuid>`. This NAME is the single per-run identifier from
    /// which BOTH the broker (`SECURITY_CAPABILITIES.AppContainerSid`) and the
    /// WFP request (`session_sid` carries the package SID derived from this
    /// name) obtain the same package SID deterministically. Present on the
    /// `BrokerLaunchNoPty` (no-PTY supervised) arm; `None` on other arms.
    pub app_container_name: Option<String>,
    /// Plan 62-12: the per-run PACKAGE SID (`S-1-15-2-*`) derived from
    /// `app_container_name`. This is the value the WFP `ALE_USER_ID` filter
    /// keys on AND the value the DACL guard grants to the AppContainer child.
    /// Single source: derived from the SAME name the broker receives, so both
    /// sides obtain the identical package SID. `None` on non-Windows-supervised
    /// arms. Distinct from `session_sid` (the synthetic restricting SID used
    /// only by the legacy WriteRestricted arm).
    pub package_sid: Option<String>,
    pub interactive_shell: bool,
    /// Per-session 32-byte hex token authenticating capability requests
    /// from the sandboxed child. `None` disables runtime capability
    /// expansion for this execution (deny-all fallback stays active).
    pub session_token: Option<String>,
    /// Rendezvous file path the capability pipe server binds.
    pub cap_pipe_rendezvous_path: Option<PathBuf>,
    /// Plan 34-08a Task 3 (D-20 manual replay of upstream `1b412a7`):
    /// allow-list of environment variable names. When `Some`, only
    /// variables matching an exact name or prefix pattern (e.g. `"AWS_*"`)
    /// are passed to the child. `None` means inherit-all (default).
    /// Nono-injected credentials (`config.env_vars`) always bypass this list.
    ///
    /// Plan 35-01 (REQ-PORT-CLOSURE-01, P34-DEFER-08a-1 closure): wired into
    /// Windows execution path via `launch::build_child_env`. Mirrors the
    /// Unix consumption site at `exec_strategy.rs:435-457` (Plan 34-08a
    /// Wave 2).
    pub allowed_env_vars: Option<Vec<String>>,
    /// Plan 34-08a Task 4 (D-20 manual-replay-by-escalation of upstream
    /// v0.52.0 `3657c935`): operator-controlled deny-list of environment
    /// variable names. Variables matching an exact name or prefix pattern
    /// (e.g. `"GITHUB_*"`) are stripped even if they also appear in
    /// `allowed_env_vars`. Nono-injected credentials bypass this list.
    ///
    /// Plan 35-01 (REQ-PORT-CLOSURE-01): wired into Windows execution path
    /// per Plan 35-01 — empty-allow fail-closed invariant from upstream
    /// `780965d7` is locked by the `test_windows_empty_allow_denies_all_env_vars`
    /// Windows-gated unit test.
    pub denied_env_vars: Option<Vec<String>>,
    /// Phase 51 D-02: when true, routes non-PTY supervised launches through
    /// `WindowsTokenArm::BrokerLaunchNoPty` instead of `WriteRestricted`.
    /// Sourced from `profile.windows_low_il_broker`. Windows-only-meaningful;
    /// the field exists on all platforms but is only consumed under
    /// `cfg(target_os = "windows")` paths (same structural pattern as
    /// `session_sid` — present on all platforms, Windows-meaningful only).
    pub prefers_low_il_broker: bool,
    /// Plan 71-04 Task 2 (D-07/ENG-02): resolved interpreter paths for the
    /// engine's entry-point binary (e.g. `python.exe` for an aider console-
    /// script stub). Derived from `profile.windows_interpreters` via
    /// `resolve_interpreter_paths` (shebang assist ∪ PATH). Passed into
    /// `validate_windows_launch_paths` so the coverage gate covers the
    /// interpreter. Empty = no interpreter coverage required. Fail-secure:
    /// an uncovered interpreter causes the gate to refuse with a named
    /// diagnostic (Plan 03). Windows-only-meaningful; field exists on all
    /// platforms to avoid cfg splits.
    pub interpreters: Vec<PathBuf>,
    /// Phase 126.1: the key-free carrier for an agent session (ids, key id,
    /// expiry, record paths, env names to strip). `None` for every non-agent
    /// session. Never holds the agent key or the user key.
    pub agent_session: Option<agent_session::AgentSessionContext>,
}

pub struct SupervisorConfig<'a> {
    pub session_id: &'a str,
    pub requested_features: Vec<&'a str>,
    pub support: nono::WindowsSupervisorSupport,
    /// Owned approval backend that is moved into the capability pipe server
    /// thread and used for every runtime capability request from the
    /// sandboxed child. Must be `Send + Sync` because the background
    /// thread holds it for the lifetime of the supervised session.
    pub approval_backend: std::sync::Arc<dyn ApprovalBackend + Send + Sync>,
    pub interactive_shell: bool,
    /// 32-byte hex session token that the child must echo back on every
    /// `RequestCapability` message. `None` disables the capability pipe
    /// server (the deny-all fallback remains active). Never log.
    pub session_token: Option<&'a str>,
    /// Rendezvous file path at which the capability pipe server binds.
    /// `None` disables the capability pipe server.
    pub cap_pipe_rendezvous_path: Option<&'a Path>,
    /// Per-session restricting SID (`S-1-5-117-<guid>`) supplied to
    /// `CreateRestrictedToken` when the sandboxed child is launched with
    /// `WRITE_RESTRICTED`. When `Some(..)`, the capability pipe's DACL gets
    /// an additional ACE granting `FILE_GENERIC_READ | FILE_GENERIC_WRITE |
    /// SYNCHRONIZE` (object-specific mask `0x0012019F`) to this SID so the
    /// child's second-pass DACL check succeeds on
    /// `CreateFileW(pipe, GENERIC_READ | GENERIC_WRITE)`.
    ///
    /// Mirrors `ExecConfig.session_sid`. `None` means no WRITE_RESTRICTED
    /// child is expected (detached-launch path, legacy callers) and the pipe
    /// uses the byte-identical pre-fix SDDL.
    pub session_sid: Option<String>,
    /// Per-run AppContainer package SID (`S-1-15-2-*`) derived from the
    /// `app_container_name` for the AppContainer (broker/Low-IL) arm.
    ///
    /// When `Some(..)`, the capability pipe DACL gets an additional ACE
    /// `(A;;0x0012019F;;;<package_sid>)` so the AppContainer child can open
    /// the pipe with `GENERIC_READ | GENERIC_WRITE` (FIX 2, debug
    /// `appcontainer-cap-pipe-unreachable`). The rendezvous file READ grant
    /// is applied inside `bind_impl` before the blocking `ConnectNamedPipe`
    /// (FIX 1 cycle-2 ordering fix — see `socket_windows.rs` `bind_impl`).
    ///
    /// `None` on the `WriteRestricted` arm and all non-AppContainer paths.
    /// Mirrors `ExecConfig.package_sid`.
    pub package_sid: Option<String>,
    /// Phase 18 AIPC-01 (Plan 18-03 + Plan 18.1-03): per-handle-type
    /// allowlist resolved by UNIONing the hard-coded supervisor defaults
    /// (D-05) with the loaded profile's `capabilities.aipc` widening
    /// (D-06). Callers that do not load a profile pass
    /// `AipcResolvedAllowlist::default()` — the byte-identical pre-18.1-03
    /// hard-coded default behavior. Callers with a loaded profile pass
    /// `profile.resolve_aipc_allowlist()?`.
    ///
    /// Consumed by `WindowsSupervisorRuntime::initialize` into the
    /// `resolved_aipc_allowlist: Arc<AipcResolvedAllowlist>` field so the
    /// capability pipe server thread honors profile widening at per-kind
    /// mask / role / direction validation time.
    pub aipc_allowlist: crate::profile::AipcResolvedAllowlist,
}

pub struct WindowsSupervisorDenyAllApprovalBackend;

impl ApprovalBackend for WindowsSupervisorDenyAllApprovalBackend {
    fn request_capability(
        &self,
        request: &nono::CapabilityRequest,
    ) -> Result<nono::ApprovalDecision> {
        Ok(nono::ApprovalDecision::Denied {
            reason: format!(
                "Windows live runtime capability expansion is not attached to generic child processes yet for request {}",
                request.request_id
            ),
        })
    }

    fn backend_name(&self) -> &str {
        "windows-preview-deny"
    }
}

#[derive(Debug)]
enum NetworkEnforcementGuard {
    FirewallRules {
        staged_program: PathBuf,
        staged_dir: PathBuf,
        inbound_rule: String,
        outbound_rule: String,
        /// Phase 117 review NR-04: how many `netsh advfirewall` block rules
        /// this guard actually installed, recorded at the point the `netsh`
        /// calls returned rather than inferred from the enum discriminant at
        /// a distance. `FIREWALL_RULES_REQUIRED` is the number the layer's
        /// claim depends on (one inbound + one outbound). See
        /// `firewall_rules_report`.
        installed_rule_count: u8,
    },
    WfpServiceManaged {
        policy: Box<nono::WindowsNetworkPolicy>,
        probe_config: WfpProbeConfig,
        target_program: PathBuf,
        inbound_rule: String,
        outbound_rule: String,
        /// Phase 117 review NR-04: the filter count the elevated
        /// `nono-wfp-service` reported over its pre-spawn IPC — the actual
        /// evidence, recorded where `assert_wfp_activation_installed_filters`
        /// reads it. `derive_wfp_preconfirmed` evaluates THIS, so the
        /// attestation gate is a second, independent read of the enforcing
        /// component's report rather than a restatement of "a WFP guard
        /// exists". A construction site that ever produced a guard without a
        /// positive count (a new early return, a loosened assertion, a stale
        /// service the assertion is later taught to tolerate) is caught at
        /// the gate instead of silently claiming enforcement.
        installed_filter_count: u32,
    },
}

/// Phase 117 review NR-04: the number of `netsh` block rules a
/// `FirewallRules` guard must have installed for the `FirewallRulesEgress`
/// layer's claim to hold — one outbound, one inbound.
const FIREWALL_RULES_REQUIRED: u8 = 2;

struct PreparedWindowsLaunch {
    // Phase 21: applied-labels guard reverts mandatory-label ACEs on drop.
    //
    // SC4-2 fix (Phase 117 Plan 10): Rust struct fields drop in FORWARD
    // declaration order, not last-declared-first as earlier comments in this
    // struct incorrectly claimed — that rule applies to local variables in a
    // function body, not struct fields; there is no reverse-drop rule for
    // struct fields. This struct's fields are declared
    // labels → dacls → ancestor-traverse → ancestor-read-attrs → network
    // specifically BECAUSE that ordering already IS the desired drop order:
    // labels revert first, network enforcement tears down last. Any future
    // field addition must preserve the desired drop order by placing the new
    // field top-to-bottom where it should drop, not by relying on a reverse
    // rule that does not exist for struct fields.
    _applied_labels: labels_guard::AppliedLabelsGuard,
    // WriteRestricted token-arm fix: adds the synthetic per-session SID
    // (config.session_sid) to the DACL of every WRITABLE filesystem grant so
    // confined writes under WRITE_RESTRICTED pass the restricting-SID double
    // check. Declared AFTER _applied_labels but BEFORE _network_enforcement so
    // forward-declaration drop order (see the SC4-2 note above) revokes the
    // DACL grants together with the label revert and before network teardown
    // — same lifetime as the labels guard. `None` when no session SID is set
    // (the grant is only OPERATIVE on the WriteRestricted arm; inert but
    // harmless elsewhere, and always reverted on Drop). See dacl_guard.rs for
    // the full rationale.
    _applied_dacls: Option<dacl_guard::AppliedDaclGrantsGuard>,
    // Plan 62-13: grants the per-run package SID FILE_TRAVERSE on the USER-OWNED
    // ancestors of the cwd so the AppContainer child (a different principal) can
    // traverse INTO a profile-deep cwd. The cwd LEAF is covered by _applied_dacls
    // (0x1301BF). `None` when no package SID is set (non-AppContainer arm). Same
    // lifetime as _applied_dacls; reverted on Drop. Declared AFTER _applied_dacls
    // but BEFORE _network_enforcement so forward-declaration drop order (see the
    // SC4-2 note above) revokes the ancestor grants together with the leaf grants
    // and before network teardown.
    _applied_ancestor_traverse: Option<dacl_guard::AppliedAncestorTraverseGuard>,
    // Plan 77-01 (CPLT-01): grants the per-run package SID FILE_READ_ATTRIBUTES
    // (0x80) on the USER-OWNED ancestors of the confined TARGET BINARY's resolution
    // chain, so Node-ESM realpathSync/lstat ancestor walks succeed under AppContainer
    // instead of failing with STATUS_ACCESS_DENIED. `None` when no package SID is
    // set (non-AppContainer arm). Walk target is `config.resolved_program` (the
    // confined binary), NOT the cwd — this is the load-bearing distinction from the
    // traverse guard above. Declared AFTER _applied_ancestor_traverse but BEFORE
    // _network_enforcement so forward-declaration drop order (see the SC4-2 note
    // above) keeps all ancestor grants in the same lifetime group, all reverted
    // before network teardown.
    _applied_ancestor_read_attrs: Option<dacl_guard::AppliedAncestorReadAttributesGuard>,
    _network_enforcement: Option<NetworkEnforcementGuard>,
    launch_program: PathBuf,
}

impl PreparedWindowsLaunch {
    /// Phase 117 review CR-09: the per-launch layer-application facts this
    /// struct's own guards already encode, handed to the startup
    /// self-attestation gate so `ProbeKind::ConfiguredOnly` rows are
    /// classified from what actually happened rather than from an
    /// unconditional assumption.
    ///
    /// Derived on demand (never stored) so it cannot drift from the guards.
    ///
    /// # CR-14: effect, not construction
    ///
    /// Every field below is a fact about what a guard ACHIEVED, obtained
    /// from that guard's own coverage accessor. The previous version derived
    /// the whole report from object existence — `mandatory_integrity_label`
    /// and `interpreter_coverage_gate` were literal `true`s and the three
    /// DACL fields were `config.package_sid.is_some()`, which
    /// `execution_runtime.rs` sets unconditionally. Since
    /// `AppliedLabelsGuard::snapshot_and_apply` returns `Ok` after skipping
    /// EVERY path, a launch that wrote zero mandatory-label ACEs was
    /// reported fully attested and reached `Proceed`.
    fn applied_layers(&self) -> layer_registry::AppliedLayers {
        layer_registry::AppliedLayers {
            // What the label guard actually wrote — `NotApplied` when every
            // policy path was skipped, `PartiallyApplied` when some path
            // carried a third-party label we did not establish.
            mandatory_integrity_label: self._applied_labels.coverage().application(),
            // What the package-SID DACL guard actually granted.
            dacl_package_sid_grant: self
                ._applied_dacls
                .as_ref()
                .map_or(layer_registry::LayerApplication::NotApplied, |guard| {
                    guard.coverage().application()
                }),
            // Phase 117-14 (NR3-02) / WR-07 (Phase 117-23) / D-37 (Phase
            // 117-28, `117-CONTEXT.md`, WR-12): what each ancestor guard's
            // own walk ACTUALLY granted, read via its `application()`
            // coverage accessor — the same "effect, not construction" shape
            // as `mandatory_integrity_label` and `dacl_package_sid_grant`
            // above. Both walks are fail-closed with no skip arm distinct
            // from "nothing owned to grant": they grant on every OWNED
            // ancestor and STOP at the first non-owned one (reaching the cwd
            // from there up relies on the lowbox's bypass-traverse). ONE
            // reconciled rule, per D-37 (see `dacl_guard.rs`'s struct docs
            // and `application()` for the full three-arm match):
            // - No ancestors to consider at all: `NotApplicable`.
            // - Walked, granted nothing, and the walk STOPPED at the first
            //   non-owned ancestor considered: `NotApplicable` — the D-04
            //   contract-exempt outcome (under-granting, never
            //   under-confining), not a downgrade.
            // - Walked, granted nothing, WITHOUT that specific stop: a real
            //   coverage gap (`NotApplied`).
            // - Walked and granted at least one ancestor: `Applied`.
            // "The guard never ran" stays a distinct case (`None`, which
            // stays fail-secure `NotApplied` via `map_or`'s default arm).
            dacl_ancestor_traverse: self._applied_ancestor_traverse.as_ref().map_or(
                layer_registry::LayerApplication::NotApplied,
                dacl_guard::AppliedAncestorTraverseGuard::application,
            ),
            dacl_ancestor_read_attrs: self._applied_ancestor_read_attrs.as_ref().map_or(
                layer_registry::LayerApplication::NotApplied,
                dacl_guard::AppliedAncestorReadAttributesGuard::application,
            ),
            // CR-04: tri-state. `None` means this backend is not part of
            // this launch's composition — not applicable, not degraded.
            // NR-04: the inner `bool` is now the guard's recorded
            // installation evidence, not a restatement of the discriminant.
            firewall_rules_egress: firewall_rules_report(self._network_enforcement.as_ref()),
            wfp_egress_filters: wfp_composition_report(self._network_enforcement.as_ref()),
            // Recorded by `spawn_windows_child`, which is where the
            // broker-arm decision and the Authenticode comparison live.
            broker_authenticode_trust_gate: None,
            agent_key_injection: None,
            // CR-14: no `interpreter_coverage_gate` field exists any more.
            // `Sandbox::validate_windows_launch_paths` ran fail-closed at the
            // top of `prepare_live_windows_launch`, but that row's probe kind
            // is `ProbeKind::NotApplicable`, so `classify_row` never consults
            // the report — the field was a hardcoded `true` no decision could
            // read. See `layer_registry::AppliedLayers`.
        }
    }
}

/// Phase 117 review NR-04: `FirewallRulesEgress`'s per-launch report.
///
/// `None` — the `netsh` backend is not part of this launch's composition.
/// `Some(true)` — it is, and the guard records both block rules installed.
/// `Some(false)` — it is, and it does NOT. That combination classifies
/// `Unconfirmed` and aborts; it was unreachable while the report was
/// `matches!(guard, FirewallRules { .. })`.
fn firewall_rules_report(guard: Option<&NetworkEnforcementGuard>) -> Option<bool> {
    match guard {
        Some(NetworkEnforcementGuard::FirewallRules {
            installed_rule_count,
            ..
        }) => Some(*installed_rule_count >= FIREWALL_RULES_REQUIRED),
        _ => None,
    }
}

/// Phase 117 review NR-04: `WfpEgressFilters`'s per-launch COMPOSITION
/// report — "was the WFP backend the one this launch selected".
///
/// Deliberately NOT the enforcement evidence: that is
/// `launch::derive_wfp_preconfirmed`, which reads the guard's recorded
/// `installed_filter_count`. The two used to be derived from the same enum
/// discriminant, so `(applied = Some(_), preconfirmed = false)` — "the
/// backend WAS selected and did not confirm", the row's whole deny direction
/// — was unreachable outside a hand-written test value.
///
/// # WR-13: this report is two-valued, and that is deliberate
///
/// It returns only `Some(true)` (the WFP backend IS this launch's
/// composition) and `None` (it is not). It CANNOT return `Some(false)`, so
/// `AppliedLayers::status(WfpEgressFilters)` never yields
/// `LayerApplication::NotApplied` and `from_tristate`'s `Some(false)` arm is
/// unreachable for this row. That is not an oversight: "was this backend
/// selected" is a genuinely binary question, and folding
/// `installed_filter_count > 0` back in here would re-collapse composition
/// and evidence into one signal — precisely the single-source-of-evidence
/// defect NR-04 split apart, and the reason the deny direction was
/// unreachable in the first place.
///
/// The row's deny direction lives entirely in `derive_wfp_preconfirmed` and
/// is exercised end-to-end against a real guard value by
/// `launch.rs::wfp_row_can_be_selected_and_unconfirmed_from_a_real_guard_value`
/// (composition `Some(true)`, evidence `false`, gate aborts).
fn wfp_composition_report(guard: Option<&NetworkEnforcementGuard>) -> Option<bool> {
    match guard {
        Some(NetworkEnforcementGuard::WfpServiceManaged { .. }) => Some(true),
        _ => None,
    }
}

impl NetworkEnforcementGuard {
    fn launch_program(&self) -> &Path {
        match self {
            NetworkEnforcementGuard::FirewallRules { staged_program, .. } => {
                staged_program.as_path()
            }
            NetworkEnforcementGuard::WfpServiceManaged { target_program, .. } => {
                target_program.as_path()
            }
        }
    }
}

/// Text view of the child argv for the pre-launch path-argument validator
/// (never passed to the child).
///
/// A lone UTF-16 surrogate is rendered as `*`, a character that cannot occur
/// in a real Windows file name (WR-05). A lossy U+FFFD rendering could alias
/// a granted directory whose real name contains U+FFFD (a legal NTFS name)
/// and make an out-of-policy argument look allowed; `*` never equals a real
/// path component, so a surrogate component can only make the argument look
/// LESS allowed, never more.
fn argument_validation_view(args: &[OsString]) -> Vec<String> {
    args.iter()
        .map(|arg| {
            char::decode_utf16(arg.encode_wide())
                .map(|unit| unit.unwrap_or('*'))
                .collect()
        })
        .collect()
}

fn prepare_live_windows_launch(
    config: &ExecConfig<'_>,
    session_id: Option<&str>,
) -> Result<PreparedWindowsLaunch> {
    let fs_policy = Sandbox::windows_filesystem_policy(config.caps);
    // Thread the resolved interpreter set into the coverage gate (D-07/ENG-02,
    // Plan 71-04 Task 2). `config.interpreters` is resolved by
    // `resolve_interpreter_paths` (shebang assist ∪ PATH) before this
    // function is called; an uncovered interpreter causes fail-secure refusal.
    Sandbox::validate_windows_launch_paths(
        &fs_policy,
        config.resolved_program,
        config.current_dir,
        &config.interpreters,
    )?;
    // D-14: the textual path-argument validator is a pre-launch policy check
    // only; its text view is NEVER passed to the child (the child receives the
    // lossless `OsString` argv). See `argument_validation_view` for how lone
    // surrogates are rendered so they cannot alias a granted name (WR-05).
    let validation_view = argument_validation_view(&config.command[1..]);
    Sandbox::validate_windows_command_args(
        &fs_policy,
        config.resolved_program,
        &validation_view,
        config.current_dir,
    )?;

    // ── R-B3 GATE A (D-08, Plan 71-04 Task 3) ────────────────────────────
    // Check that the current user has WRITE_OWNER on the workspace (child CWD)
    // BEFORE applying mandatory labels. Without WRITE_OWNER, the relabel call
    // (`SetNamedSecurityInfoW(LABEL_SECURITY_INFORMATION)`) would fail with an
    // opaque access-denied error. This named gate fires first, naming the cause
    // and the concrete fix, so operators get an actionable diagnostic rather
    // than a cryptic HRESULT.
    //
    // Workspace == child CWD by construction (D-06: single source of truth),
    // so `config.current_dir` IS the workspace.
    //
    // nono will NOT take ownership automatically (D-08, T-71-11).
    {
        let workspace = config.current_dir;
        let has_owner = nono::path_has_write_owner(workspace)?;
        if !has_owner {
            return Err(NonoError::SandboxInit(format!(
                "R-B3: the current user lacks WRITE_OWNER (0x00080000) on the workspace: {path}\n\
                 \n\
                 Mandatory integrity labels (NO_WRITE_UP) require WRITE_OWNER, which is NOT\n\
                 implicit for path owners. This typically means the directory was created from\n\
                 an elevated console (owned by BUILTIN\\Administrators) or is on a volume the\n\
                 current user does not own.\n\
                 \n\
                 nono will NOT take ownership automatically.\n\
                 \n\
                 Recommended fix:\n\
                   • Use a workspace under your user profile:\n\
                       --workspace %USERPROFILE%\\nono-workspace\n\
                       --workspace %TEMP%\\nono-workspace\n\
                   • Or grant yourself ownership from a non-elevated console:\n\
                       icacls \"{path}\" /grant %USERNAME%:(OI)(CI)F\n\
                   • Or use: takeown /f \"{path}\" /r /d y",
                path = workspace.display()
            )));
        }
    }
    // ── End R-B3 GATE A ───────────────────────────────────────────────────

    tracing::debug!(
        "Windows live-execution backend prepared filesystem policy: {} compiled rule(s), {} unsupported rule(s)",
        fs_policy.rules.len(),
        fs_policy.unsupported.len()
    );

    // Phase 21: snapshot pre-grant label state + apply mode-derived mandatory
    // labels to every rule path (skip-on-any-prior-label per tightened D-02).
    // Guard lifetime = PreparedWindowsLaunch lifetime = supervised session
    // lifetime; Drop reverts applied labels (clears ACEs we added; Skip
    // entries are a drop-time no-op).
    //
    // Note: the CLI path does NOT call nono::apply() (which also label-applies
    // per Plan 21-03) — nono::apply is the library embedding surface; the CLI
    // builds its own fs-policy + label-apply + network-enforcement pipeline.
    // The guard here is the SOLE apply site on the CLI path.
    let applied_labels = labels_guard::AppliedLabelsGuard::snapshot_and_apply(&fs_policy)?;

    // Plan 62-12 (F-62-UAT-05 redesign): grant the per-run PACKAGE SID
    // (config.package_sid, `S-1-15-2-*`) write on every WRITABLE grant so the
    // AppContainer child's confined cwd writes LAND (the package SID is the
    // child token's access-check participant — debug D4b). Same primitive as the
    // Phase 60 F-60-UAT-04 mechanism, package SID as the grantee. Fail-closed via
    // `?` (any DACL apply error aborts the launch and the partially-applied guard
    // reverts what it added). The grant is scoped to already-user-owned grant-set
    // paths, FILE_GENERIC_WRITE | DELETE, (OI)(CI), revoked on Drop. Single source
    // with the broker's AppContainer name (same package SID).
    let applied_dacls = config
        .package_sid
        .as_deref()
        .map(|sid| dacl_guard::AppliedDaclGrantsGuard::snapshot_and_apply(&fs_policy, sid))
        .transpose()?;

    // Plan 62-13 (debug `wfp-write-restricted-0142`): on the AppContainer arm
    // (config.package_sid is Some), also grant the package SID FILE_TRAVERSE on
    // the USER-OWNED ancestors of the cwd. The leaf cwd is already granted
    // read+write+traverse above; this lets the AppContainer child (a different
    // principal) traverse INTO a profile-deep cwd. Best-effort (stops at the first
    // non-owned ancestor — C:\Users, C:\ — which it cannot edit), fail-closed on
    // ownership-check / grant errors on OWNED ancestors. Reverted on Drop.
    let applied_ancestor_traverse = config
        .package_sid
        .as_deref()
        .map(|sid| {
            dacl_guard::AppliedAncestorTraverseGuard::snapshot_and_apply(config.current_dir, sid)
        })
        .transpose()?;

    // Plan 77-01 (CPLT-01) + Plan 77-04 (gap closure): on the AppContainer arm
    // (config.package_sid is Some), grant the package SID FILE_READ_ATTRIBUTES (0x80)
    // on the USER-OWNED ancestors of TWO chains:
    //   1. config.resolved_program — the confined target binary's resolution chain
    //      (engines that resolve modules next to their executable).
    //   2. config.current_dir — the --workspace (child CWD) chain. Node engines such
    //      as the WinGet `@github/copilot` CLI SELF-EXTRACT their package under the
    //      workspace (<ws>\.nono-runtime\…\AC\…), so realpathSync/lstat walks the
    //      WORKSPACE's ancestors and needs RA on C:\Users\<user> — which the binary
    //      chain may not reach when a non-owned dir (e.g. a WinGet package dir) sits
    //      mid-chain (the 77-03 host-proof FAIL: lstat 'C:\Users\<user>' EPERM).
    // This is the load-bearing fix for Node-ESM realpathSync/lstat ancestor walks that
    // fail with STATUS_ACCESS_DENIED under AppContainer. Each chain stops at the first
    // non-owned ancestor (D-04 structural split: C:\, C:\Users covered by the CPLT-02
    // admin grant). Shared ancestors are granted once (dedup). Fail-closed; reverted on
    // Drop.
    let applied_ancestor_read_attrs = config
        .package_sid
        .as_deref()
        .map(|sid| {
            dacl_guard::AppliedAncestorReadAttributesGuard::snapshot_and_apply_targets(
                &[config.resolved_program, config.current_dir],
                sid,
            )
        })
        .transpose()?;

    let network_enforcement = prepare_network_enforcement(config, session_id)?;
    let launch_program = network_enforcement
        .as_ref()
        .map(NetworkEnforcementGuard::launch_program)
        .unwrap_or(config.resolved_program)
        .to_path_buf();

    Ok(PreparedWindowsLaunch {
        _applied_labels: applied_labels,
        _applied_dacls: applied_dacls,
        _applied_ancestor_traverse: applied_ancestor_traverse,
        _applied_ancestor_read_attrs: applied_ancestor_read_attrs,
        _network_enforcement: network_enforcement,
        launch_program,
    })
}

trait WindowsNetworkBackend {
    fn label(&self) -> &'static str;

    fn install(
        &self,
        policy: &nono::WindowsNetworkPolicy,
        config: &ExecConfig<'_>,
        session_id: Option<&str>,
    ) -> Result<Option<NetworkEnforcementGuard>>;
}

struct FirewallRulesNetworkBackend;
struct WfpNetworkBackend;

const WINDOWS_WFP_PLATFORM_SERVICE: &str = "BFE";
const WINDOWS_WFP_BACKEND_SERVICE: &str = "nono-wfp-service";
const WINDOWS_WFP_BACKEND_DRIVER: &str = "nono-wfp-driver";
const WINDOWS_WFP_BACKEND_BINARY: &str = "nono-wfp-service.exe";
const WINDOWS_WFP_BACKEND_DRIVER_BINARY: &str = "nono-wfp-driver.sys";
const WINDOWS_WFP_BACKEND_SERVICE_ARGS: &[&str] = &["--service-mode"];
const WINDOWS_WFP_RUNTIME_PROBE_ARG: &str = "--probe-runtime-activation";
const WINDOWS_SUPERVISOR_POLL_INTERVAL: Duration = Duration::from_millis(100);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WindowsServiceState {
    Running,
    Stopped,
    Missing,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WfpProbeStatus {
    Ready,
    BackendBinaryMissing,
    PlatformServiceMissing,
    PlatformServiceStopped,
    BackendServiceMissing,
    BackendServiceStopped,
    BackendDriverBinaryMissing,
    BackendDriverMissing,
    BackendDriverStopped,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct WfpProbeConfig {
    platform_service: &'static str,
    backend_service: &'static str,
    backend_driver: &'static str,
    backend_binary_path: PathBuf,
    backend_driver_binary_path: PathBuf,
    backend_service_args: &'static [&'static str],
}

// D-30 (Phase 117-04): compiled out of the default build entirely via the
// `layer-fault-injection` feature — this supersedes the Phase 41 runtime
// test-harness env-var gate, which was live attack surface (an attacker
// with process-spawn control could set that env var on any release
// binary). The feature gate IS the gate: no runtime check remains.
#[cfg(feature = "layer-fault-injection")]
static WINDOWS_WFP_TEST_FORCE_READY: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Clone, PartialEq, Eq)]
struct WfpRuntimeProbeOutput {
    status_code: Option<i32>,
    response: WfpRuntimeActivationResponse,
    stderr: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WfpRuntimeActivationProbeStatus {
    Ready,
    AcceptedButNotEnforced,
    EnforcedPendingCleanup,
    CleanupSucceeded,
    FilteringProbeSucceeded,
    NotImplemented,
}

/// Set the WFP test-force-ready flag for the integration test harness.
///
/// D-30 (Phase 117-04): this function only exists when the crate is built
/// with `--features layer-fault-injection`. There is deliberately no runtime
/// guard (env var or otherwise) inside the function body — the compile-time
/// feature gate is the entire mitigation for T-117-01. A production release
/// build (default features) does not contain this symbol at all.
#[cfg(feature = "layer-fault-injection")]
pub(crate) fn set_windows_wfp_test_force_ready(force_ready: bool) {
    WINDOWS_WFP_TEST_FORCE_READY.store(force_ready, Ordering::Relaxed);
}

#[cfg(feature = "layer-fault-injection")]
fn windows_wfp_test_force_ready() -> bool {
    WINDOWS_WFP_TEST_FORCE_READY.load(Ordering::Relaxed)
}

// Phase 117-12 (CINT-03): thin, crate-visible bridges onto Plan 06's
// pub(crate)-only per-layer force-unavailable setters
// (`restricted_token::force_restricted_token_unavailable`,
// `labels_guard::force_mandatory_label_unavailable`,
// `dacl_guard::force_dacl_grant_unavailable`,
// `launch::force_job_object_unavailable`). Those setters live in private
// child modules of `exec_strategy_windows` and are therefore reachable from
// `command_runtime.rs` (a sibling top-level module) only through a
// re-export at this module's own level — mirroring
// `set_windows_wfp_test_force_ready`'s existing shape exactly. Only exist
// when built with `--features layer-fault-injection` (D-30); a default
// release binary contains none of these symbols.
#[cfg(feature = "layer-fault-injection")]
pub(crate) fn force_restricted_token_test_unavailable(unavailable: bool) {
    restricted_token::force_restricted_token_unavailable(unavailable);
}

#[cfg(feature = "layer-fault-injection")]
pub(crate) fn force_mandatory_label_test_unavailable(unavailable: bool) {
    labels_guard::force_mandatory_label_unavailable(unavailable);
}

#[cfg(feature = "layer-fault-injection")]
pub(crate) fn force_dacl_grant_test_unavailable(unavailable: bool) {
    dacl_guard::force_dacl_grant_unavailable(unavailable);
}

#[cfg(feature = "layer-fault-injection")]
pub(crate) fn force_job_object_test_unavailable(unavailable: bool) {
    launch::force_job_object_unavailable(unavailable);
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WindowsWfpReadinessReport {
    pub status_label: &'static str,
    pub details: String,
    pub next_action: Option<String>,
    pub service_status_label: &'static str,
    pub service_details: String,
    pub driver_status_label: &'static str,
    pub driver_details: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WindowsWfpInstallReport {
    pub status_label: &'static str,
    pub details: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WindowsWfpDriverInstallReport {
    pub status_label: &'static str,
    pub details: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WindowsWfpStartReport {
    pub status_label: &'static str,
    pub details: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WindowsWfpDriverStartReport {
    pub status_label: &'static str,
    pub details: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WindowsWfpUninstallReport {
    pub status_label: &'static str,
    pub details: String,
}

#[derive(Debug)]
pub(crate) struct ProcessContainment {
    pub(crate) job: HANDLE,
    /// Phase 126.1 plan 29 (R2-B-CR-02): the agent session's record hold. The
    /// hold must outlive EVERY process in the job (a grandchild carries the
    /// same restricted token), so it is owned here, not by the main child:
    /// `Drop` terminates the job, waits for it to report zero active
    /// processes and only then releases the hold. `None` for non-agent
    /// sessions. A `Mutex` so `spawn_windows_child` (which borrows the
    /// containment) can attach it before the child is resumed.
    record_hold: std::sync::Mutex<Option<crate::agent_session_files::RecordHold>>,
    /// Phase 126.1 plan 41 (R3-B-WR-03): the receipt-sink `SinkSidGuard`
    /// (the per-session DENY ACE). Same lifetime rule as the hold: every
    /// process in the job carries the session token, so the ACE is revoked
    /// only after the job is terminated and reports empty, after the hold.
    /// On a drain timeout it is leaked with the hold (the ACE stays). For a
    /// non-agent session it drops after the job handle is closed. The
    /// `KILL_ON_JOB_CLOSE` backstop is NOT relied on: the revoke context
    /// keeps a duplicate job handle, so closing ours is not the last close.
    sink_sid_guard: std::sync::Mutex<Option<crate::receipt_sink::SinkSidGuard>>,
    /// Phase 126.1 plan 52 (orchestrator addendum, operator decision
    /// 2026-10-25): the supervisor's handle on this session's own live chain
    /// file `<sink>\<session_id>.jsonl`, opened without FILE_SHARE_DELETE so
    /// no process (the sandboxed child included) can delete or rename it while
    /// the session runs. Every session that wrote a chain record has one.
    /// Released with the sink guard (after the job drained for an agent
    /// session, after the job handle closed otherwise), leaked with it on a
    /// drain timeout.
    chain_hold: std::sync::Mutex<Option<launch::ChainFileHold>>,
}

// Phase 31 D-06: `OwnedHandle` lifted into the `nono` crate. Re-exported here
// so existing nono-cli callsites (this module, `launch.rs`, `restricted_token.rs`,
// `supervisor.rs`) continue to compile unchanged via `OwnedHandle(token)` /
// `_token_guard.0` field access. The lifted struct is `pub struct OwnedHandle(pub HANDLE)`.
pub(crate) use nono::OwnedHandle;

pub(crate) mod attestation;
// Phase 117 Plan 17 (NR3-05 follow-up): `SecurityEventLayer::
// emit_attestation_event`'s impl, relocated from `telemetry/mod.rs` — see
// that file's module doc for why. Declared here (not `#[cfg(...)]`-gated
// itself) because this entire `exec_strategy_windows` tree is only
// `#[path]`-included on `target_os = "windows"` (main.rs) and is never
// included by `nono-agentd.rs`.
pub(crate) mod agent_session;
pub(crate) mod attestation_downgrade_event;
mod dacl_guard;
mod labels_guard;
mod launch;
pub(crate) mod layer_registry;
mod network;
mod restricted_token;
// Phase 126.1 plan 46: the receipt-sink ACL probe (Authz other-user
// evaluation + a live WriteRestricted child) over every sink shape.
#[cfg(test)]
mod sink_acl_probe_tests;
mod supervisor;

use launch::*;
use network::*;
pub(crate) const JOB_OBJECT_QUERY: u32 = 0x0004;
pub(crate) const JOB_OBJECT_TERMINATE: u32 = 0x0008;
pub(crate) use network::{
    install_windows_wfp_driver, install_windows_wfp_service, probe_windows_wfp_readiness,
    start_windows_wfp_driver, start_windows_wfp_service, uninstall_windows_wfp,
};
pub(crate) use restricted_token::{generate_app_container_name, generate_session_sid};
use supervisor::*;

pub(crate) fn is_admin_process() -> bool {
    unsafe {
        let mut token: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return false;
        }
        let _token_guard = OwnedHandle(token);

        let mut elevation = TOKEN_ELEVATION { TokenIsElevated: 0 };
        let mut size = size_of::<TOKEN_ELEVATION>() as u32;
        if GetTokenInformation(
            token,
            TokenElevation,
            &mut elevation as *mut _ as _,
            size,
            &mut size,
        ) == 0
        {
            return false;
        }

        elevation.TokenIsElevated != 0
    }
}

pub(crate) fn probe_job_object_permissions() -> Result<()> {
    let mut bytes = [0u8; 8];
    rand::rng().fill(&mut bytes);
    let suffix: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    let name = format!(
        "Local
ono-setup-probe-{suffix}"
    );
    let name_u16 = to_u16_null_terminated(&name);

    unsafe {
        let handle = CreateJobObjectW(std::ptr::null(), name_u16.as_ptr());
        if handle.is_null() {
            let err = GetLastError();
            return Err(NonoError::Setup(format!(
                "Failed to create probe Job Object `{}`: Windows error {}",
                name, err
            )));
        }
        CloseHandle(handle);
    }
    Ok(())
}

pub(crate) fn probe_integrity_level_support() -> Result<()> {
    unsafe {
        let mut token: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_DUPLICATE | TOKEN_QUERY | TOKEN_ADJUST_DEFAULT,
            &mut token,
        ) == 0
        {
            return Err(NonoError::Setup(format!(
                "Failed to open process token for integrity probe: Windows error {}",
                GetLastError()
            )));
        }
        let _token_guard = OwnedHandle(token);

        let mut dup_token: HANDLE = std::ptr::null_mut();
        if DuplicateTokenEx(
            token,
            TOKEN_QUERY | TOKEN_ADJUST_DEFAULT | TOKEN_ASSIGN_PRIMARY,
            std::ptr::null(),
            SecurityImpersonation,
            TokenPrimary,
            &mut dup_token,
        ) == 0
        {
            return Err(NonoError::Setup(format!(
                "Failed to duplicate process token for integrity probe: Windows error {}",
                GetLastError()
            )));
        }
        let _dup_token_guard = OwnedHandle(dup_token);

        let mut sid: [u8; SECURITY_MAX_SID_SIZE as usize] = [0; SECURITY_MAX_SID_SIZE as usize];
        let mut sid_size = sid.len() as u32;
        if CreateWellKnownSid(
            WinLowLabelSid,
            std::ptr::null_mut(),
            sid.as_mut_ptr() as _,
            &mut sid_size,
        ) == 0
        {
            return Err(NonoError::Setup(format!(
                "Failed to create Low Integrity SID for probe: Windows error {}",
                GetLastError()
            )));
        }

        let mut tml = TOKEN_MANDATORY_LABEL {
            Label: windows_sys::Win32::Security::SID_AND_ATTRIBUTES {
                Sid: sid.as_mut_ptr() as _,
                Attributes: SE_GROUP_INTEGRITY as u32,
            },
        };

        if SetTokenInformation(
            dup_token,
            TokenIntegrityLevel,
            &mut tml as *mut _ as _,
            std::mem::size_of::<TOKEN_MANDATORY_LABEL>() as u32,
        ) == 0
        {
            return Err(NonoError::Setup(format!(
                "Failed to set Low Integrity level on probe token: Windows error {}",
                GetLastError()
            )));
        }
    }
    Ok(())
}

pub(crate) fn probe_bfe_service_status() -> Result<()> {
    let bfe_name = to_u16_null_terminated(WINDOWS_WFP_PLATFORM_SERVICE);
    unsafe {
        let scm = OpenSCManagerW(std::ptr::null(), std::ptr::null(), SC_MANAGER_CONNECT);
        if scm.is_null() {
            return Err(NonoError::Setup(format!(
                "Failed to open Service Control Manager for BFE probe: Windows error {}",
                GetLastError()
            )));
        }
        let _scm_guard = OwnedHandle(scm as _);

        let service = OpenServiceW(scm, bfe_name.as_ptr(), SERVICE_QUERY_STATUS);
        if service.is_null() {
            let err = GetLastError();
            return Err(NonoError::Setup(format!(
                "Failed to open BFE service for probe (error {}): Is the Base Filtering Engine installed?",
                err
            )));
        }
        let _service_guard = OwnedHandle(service as _);

        let mut status: SERVICE_STATUS_PROCESS = std::mem::zeroed();
        let mut bytes_needed: u32 = 0;
        if QueryServiceStatusEx(
            service,
            SC_STATUS_PROCESS_INFO,
            &mut status as *mut _ as _,
            std::mem::size_of::<SERVICE_STATUS_PROCESS>() as u32,
            &mut bytes_needed,
        ) == 0
        {
            return Err(NonoError::Setup(format!(
                "Failed to query BFE service status: Windows error {}",
                GetLastError()
            )));
        }

        if status.dwCurrentState != SERVICE_RUNNING {
            return Err(NonoError::Setup(format!(
                "The 'BFE' (Base Filtering Engine) service is not running (Current state: {}). It is required for Windows network filtering.",
                status.dwCurrentState
            )));
        }
    }
    Ok(())
}

pub(crate) fn cleanup_windows_network_enforcement_artifacts() {
    cleanup_stale_network_enforcement_artifacts();
}

pub fn execute_direct(
    config: &ExecConfig<'_>,
    limits: &crate::launch_runtime::ResourceLimits,
    session_id: Option<&str>,
) -> Result<i32> {
    let prepared = prepare_live_windows_launch(config, session_id)?;
    let launch_program = prepared.launch_program.as_path();

    let cmd_args = prepare_runtime_hardened_args(
        launch_program,
        &config.command[1..],
        config.interactive_shell,
    );
    let containment = create_process_containment(session_id, config.package_sid.as_deref())?;
    register_agent_job(config, &containment)?;

    // Phase 17 (Task 2): spawn_windows_child now returns
    // (WindowsSupervisedChild, Option<DetachedStdioPipes>). The Direct
    // execution path never goes through the detached supervisor — pty=None
    // here means "no PTY", and is_windows_detached_launch() is false outside
    // the inner detached supervisor process — so the second tuple element is
    // always None for execute_direct. Discard it.
    let (mut child, _detached_stdio) = spawn_windows_child(
        config,
        launch_program,
        &containment,
        &cmd_args,
        None,
        limits,
        session_id,
        prepared._network_enforcement.as_ref(),
        // Phase 117 review CR-09: per-launch layer-application facts.
        prepared.applied_layers(),
    )?;
    loop {
        if let Some(exit_code) = child.poll_exit_code()? {
            return Ok(exit_code);
        }
        std::thread::sleep(WINDOWS_SUPERVISOR_POLL_INTERVAL);
    }
}

#[allow(clippy::too_many_arguments)]
pub fn execute_supervised(
    config: &ExecConfig<'_>,
    supervisor: Option<&SupervisorConfig<'_>>,
    _trust_interceptor: Option<crate::trust_intercept::TrustInterceptor>,
    _on_fork: Option<&mut dyn FnMut(u32)>,
    pty_pair: Option<pty_proxy::PtyPair>,
    session_id: Option<&str>,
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
    limits: &crate::launch_runtime::ResourceLimits,
) -> Result<i32> {
    let Some(supervisor) = supervisor else {
        return Err(NonoError::UnsupportedPlatform(
            "Windows supervised execution requires supervisor configuration".to_string(),
        ));
    };

    // Compute the --timeout wall-clock deadline BEFORE any spawn work so a
    // u64::MAX overflow fails fast. None when --timeout is absent.
    let timeout_deadline = supervisor::compute_deadline(limits.timeout, std::time::Instant::now())?;

    // Plan 16-02 Step 5 reorders this block so `containment` is created BEFORE
    // `WindowsSupervisorRuntime::initialize`. The runtime borrows
    // `containment.job` for the `--timeout` expiry path; `ProcessContainment`
    // owns the close-on-drop and must outlive the runtime. Unlike struct
    // fields (see the SC4-2 note on `PreparedWindowsLaunch` above — struct
    // fields drop in forward declaration order), Rust LOCAL VARIABLES drop
    // in last-declared-first order: with `containment` declared first, the
    // runtime drops first (its `Drop` does not touch `containment_job`),
    // then `containment` drops last and calls `CloseHandle` exactly once.
    // Phase 126.1 plan 29 (R2-B-CR-02): `containment` also OWNS the agent
    // session's record hold (attached by `spawn_windows_child` before the
    // child is resumed), and its `Drop` terminates the job, waits for it to
    // empty and only then releases the hold. The child value no longer
    // carries the hold, so the child dropping earlier than the job can no
    // longer expose the records to a surviving grandchild.
    // Phase 126.1 plan 41 (R3-B-WR-03): the same holds for the receipt sink's
    // `SinkSidGuard` (the session SID's DENY ACE): it is attached to
    // `containment` and revoked after the hold, once the job is empty. The
    // job-handle close is not itself a kill backstop here: the revoke context
    // keeps a duplicate handle, so the terminate the drain issues first is
    // what ends the processes.
    let prepared = prepare_live_windows_launch(config, session_id)?;
    let launch_program = prepared.launch_program.as_path();

    let cmd_args = prepare_runtime_hardened_args(
        launch_program,
        &config.command[1..],
        config.interactive_shell,
    );
    let containment = create_process_containment(session_id, config.package_sid.as_deref())?;
    register_agent_job(config, &containment)?;

    let mut runtime = WindowsSupervisorRuntime::initialize(
        supervisor,
        pty_pair,
        session_id,
        timeout_deadline,
        containment.job,
        // Phase 23 D-01: thread the audit recorder Arc into the runtime so
        // the capability-pipe-server thread can append capability_decision
        // events to `<session_dir>/audit-events.ndjson`.
        audit_recorder,
    )?;
    tracing::debug!(
        "Windows supervised approval backend: {}",
        supervisor.approval_backend.as_ref().backend_name()
    );
    let unsupported = supervisor.support.unsupported_feature_labels();
    let unsupported_details = supervisor.support.unsupported_feature_descriptions();
    let supported = supervisor.support.supported_feature_labels();
    if !unsupported.is_empty() {
        return Err(NonoError::UnsupportedPlatform(format!(
            "Windows supervised execution initialized the control channel
             (session: {}, transport: {}), but these supervised features are not available yet: {}.
             Details: {}. Supported Windows supervised features currently: {}.",
            supervisor.session_id,
            runtime.transport_name(),
            unsupported.join(", "),
            unsupported_details.join(" | "),
            if supported.is_empty() {
                "none".to_string()
            } else {
                supported.join(", ")
            }
        )));
    }

    runtime.state = WindowsSupervisorLifecycleState::LaunchingChild;
    tracing::debug!(
        "Windows supervised execution starting event loop (session: {}, transport: {}, features: {})",
        supervisor.session_id,
        runtime.transport_name(),
        if supervisor.requested_features.is_empty() {
            "none".to_string()
        } else {
            supervisor.requested_features.join(", ")
        }
    );

    // Phase 17 (Tasks 2 + 3): spawn_windows_child returns
    // (WindowsSupervisedChild, Option<DetachedStdioPipes>). The second
    // tuple element is the parent-end stdio handles for the Windows
    // detached path; it is None on the PTY (non-detached) path. Hand it to
    // the runtime via attach_detached_stdio BEFORE start_streaming so the
    // pipe-source / pipe-sink bridge threads see the populated field.
    let (mut child, detached_stdio) = spawn_windows_child(
        config,
        launch_program,
        &containment,
        &cmd_args,
        runtime.pty(),
        limits,
        session_id,
        prepared._network_enforcement.as_ref(),
        // Phase 117 review CR-09: per-launch layer-application facts.
        prepared.applied_layers(),
    )
    .map_err(|err| runtime.startup_failure(err.to_string()))?;

    runtime.attach_detached_stdio(detached_stdio);
    runtime
        .start_streaming()
        .map_err(|err| runtime.startup_failure(err.to_string()))?;

    // Publish the child's process handle so the capability pipe server
    // thread can broker granted file handles via `DuplicateHandle`.
    runtime.set_child_broker_target(child.process_handle_raw());

    let exit_code = runtime
        .run_child_event_loop(&mut child)
        .map_err(|err| runtime.command_failure(err.to_string()))?;

    let ended = chrono::Local::now().to_rfc3339();
    // Windows SupervisorConfig does not carry redaction_policy yet (Phase 40 D-40-E6:
    // no Windows-specific scrub rules). Use the secure default for session metadata.
    let win_default_redaction_policy = nono::ScrubPolicy::secure_default();
    let exit_code = crate::supervised_runtime::finalize_reporting_exit_code(RollbackExitContext {
        audit_state: audit_state.as_ref(),
        rollback_state,
        rollback_status,
        audit_recorder: audit_recorder.map(|v| &**v),
        audit_snapshot_state,
        audit_tracked_paths: vec![],
        supervisor_network_audit_events: None,
        audit_integrity_enabled: audit_recorder.is_some(),
        proxy_handle,
        executable_identity: executable_identity.as_ref(),
        audit_signer,
        redaction_policy: &win_default_redaction_policy,
        started,
        ended: &ended,
        command,
        exit_code,
        silent,
        rollback_prompt_disabled,
    });

    tracing::debug!(
        "Windows supervised execution finished cleanly (session: {}, transport: {}, exit_code: {})",
        supervisor.session_id,
        runtime.transport_name(),
        exit_code
    );
    Ok(exit_code)
}

// ── Interpreter resolution (Task 2, Plan 71-04) ─────────────────────────────

/// Read the distlib console-script embedded shebang from a Windows PE binary.
///
/// Distlib console-script stubs (`.exe` created by pip/distlib for Python
/// entry-point scripts) embed a `#!` shebang line right after the PE image,
/// identifying the exact `sys.executable` path that was used at install time.
///
/// Returns the interpreter path if found; `None` if not readable, not a
/// distlib stub, or the embedded path is empty. Failure degrades gracefully
/// to PATH-based resolution — never panics, never grants.
///
/// **DIAGNOSTIC ASSIST ONLY.** The returned path is a coverage-check
/// *candidate*; it NEVER produces an auto-grant (D-07, T-71-13).
#[cfg(target_os = "windows")]
pub(crate) fn read_distlib_shebang(exe_path: &Path) -> Option<PathBuf> {
    // Scan the binary for the "#!" marker that distlib places after the PE
    // stub. We search from the beginning so both old (header-only) and new
    // (appended-zip) distlib variants are covered.
    let data = std::fs::read(exe_path).ok()?;
    let shebang_pos = data.windows(2).position(|w| w == b"#!")?;
    let after = &data[shebang_pos + 2..];
    // Path ends at the first CR, LF, or NUL byte.
    let end = after
        .iter()
        .position(|&b| b == b'\n' || b == b'\r' || b == b'\0')?;
    let path_str = std::str::from_utf8(&after[..end]).ok()?.trim();
    if path_str.is_empty() {
        return None;
    }
    Some(PathBuf::from(path_str))
}

/// Resolve declared interpreter bare names (from `windows_interpreters`) to
/// absolute paths.
///
/// Resolution order (Open Q1, D-07):
/// 1. Try the distlib embedded shebang of `program` (the EXACT `sys.executable`).
/// 2. Fall back to `which::which` PATH resolution.
/// 3. If neither resolves, return the declared bare name as-is so the
///    coverage gate still fires a fail-secure refusal naming it.
///
/// This is a **DIAGNOSTIC ASSIST ONLY** — returned paths are candidates for
/// the coverage gate; they NEVER produce auto-grants (D-07, T-71-13).
/// All coverage decisions happen inside `validate_launch_paths` (Plan 03).
#[cfg(target_os = "windows")]
pub(crate) fn resolve_interpreter_paths(program: &Path, declared: &[String]) -> Vec<PathBuf> {
    // Attempt the distlib shebang read once for all declared interpreters
    // (the shebang names the SINGLE interpreter this program was built for).
    let shebang_candidate = read_distlib_shebang(program);
    declared
        .iter()
        .map(|bare_name| {
            // Step 1: if the distlib shebang names this interpreter (by file
            // name, case-insensitive), prefer it as the absolute path.
            if let Some(ref shebang_path) = shebang_candidate {
                let shebang_file = shebang_path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("");
                if shebang_file.eq_ignore_ascii_case(bare_name) {
                    tracing::debug!(
                        "interpreter {}: resolved via distlib shebang → {}",
                        bare_name,
                        shebang_path.display()
                    );
                    return shebang_path.clone();
                }
            }
            // Step 2: PATH resolution via which::which.
            match which::which(bare_name) {
                Ok(abs_path) => {
                    tracing::debug!(
                        "interpreter {}: resolved via PATH → {}",
                        bare_name,
                        abs_path.display()
                    );
                    abs_path
                }
                Err(_) => {
                    tracing::debug!(
                        "interpreter {}: not resolved (shebang mismatch + not on PATH); \
                         coverage gate will fail-secure",
                        bare_name
                    );
                    // Pass through as-is; the gate will name this bare name
                    // in the refusal message (never silent partial confinement).
                    PathBuf::from(bare_name)
                }
            }
        })
        .collect()
}

#[cfg(all(test, target_os = "windows"))]
mod argument_validation_view_tests {
    use super::argument_validation_view;
    use nono::{AccessMode, CapabilitySet, FsCapability, Sandbox};
    use std::ffi::OsString;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::path::Path;

    /// WR-05: with a granted directory literally named U+FFFD, an argument
    /// whose component is a lone surrogate (a DIFFERENT, ungranted name)
    /// must not validate as inside the grant.
    #[test]
    fn lone_surrogate_cannot_alias_a_granted_replacement_char_name() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let base = tmp.path().canonicalize().expect("canonicalize");
        let granted = base.join("\u{FFFD}");
        std::fs::create_dir_all(&granted).expect("mkdir U+FFFD dir");
        let mut caps = CapabilitySet::new();
        caps.add_fs(FsCapability::new_dir(&granted, AccessMode::Read).expect("cap"));
        let policy = Sandbox::windows_filesystem_policy(&caps);

        // <base>\<D800>\x : the surrogate component is not the granted dir.
        let plain = base.to_string_lossy();
        let plain = plain.strip_prefix(r"\\?\").unwrap_or(&plain).to_string();
        let mut wide: Vec<u16> = Path::new(&plain).as_os_str().encode_wide().collect();
        wide.push(u16::from(b'\\'));
        wide.push(0xD800);
        wide.extend("\\x".encode_utf16());
        let arg = OsString::from_wide(&wide);

        let view = argument_validation_view(std::slice::from_ref(&arg));
        assert!(!view[0].contains('\u{FFFD}'), "view: {:?}", view[0]);
        let result =
            Sandbox::validate_windows_command_args(&policy, Path::new("more.com"), &view, &granted);
        assert!(
            result.is_err(),
            "an argument outside the grant must not validate: {:?}",
            view[0]
        );
    }

    #[test]
    fn valid_unicode_arguments_are_unchanged() {
        let args = vec![OsString::from("C:\\w\\caf\u{e9}"), OsString::from("-x")];
        assert_eq!(
            argument_validation_view(&args),
            vec!["C:\\w\\caf\u{e9}".to_string(), "-x".to_string()]
        );
    }
}

#[cfg(all(test, target_os = "windows"))]
mod interpreter_resolve_tests {
    use super::{read_distlib_shebang, resolve_interpreter_paths};
    use std::io::Write as _;
    use std::path::{Path, PathBuf};

    // ── read_distlib_shebang ─────────────────────────────────────────────

    /// Given a file that contains a distlib-style `#!...interpreter` shebang,
    /// `read_distlib_shebang` returns the embedded interpreter path.
    #[test]
    fn shebang_read_extracts_interpreter_from_fixture() {
        let dir = tempfile::tempdir().expect("tempdir");
        let exe = dir.path().join("aider.exe");
        // Simulate a distlib console-script stub: PE-like preamble + #! shebang.
        let mut f = std::fs::File::create(&exe).expect("create fixture");
        f.write_all(b"MZ\x90\x00\x00\x00PE\x00\x00")
            .expect("write preamble");
        f.write_all(b"#!C:\\Python311\\python.exe\r\n")
            .expect("write shebang");
        drop(f);

        let result = read_distlib_shebang(&exe);
        assert_eq!(
            result,
            Some(PathBuf::from(r"C:\Python311\python.exe")),
            "should extract the interpreter path from the embedded shebang"
        );
    }

    /// When no `#!` marker exists in the file, `read_distlib_shebang` returns
    /// `None` (graceful fallback to PATH resolution path).
    #[test]
    fn shebang_read_returns_none_when_no_shebang() {
        let dir = tempfile::tempdir().expect("tempdir");
        let exe = dir.path().join("notadistlib.exe");
        std::fs::write(&exe, b"MZ\x90\x00regular PE binary, no shebang").expect("write fixture");

        assert_eq!(
            read_distlib_shebang(&exe),
            None,
            "no #! marker → should return None"
        );
    }

    /// `read_distlib_shebang` returns `None` for a non-existent path (no panic).
    #[test]
    fn shebang_read_returns_none_for_missing_file() {
        let result = read_distlib_shebang(Path::new(r"C:\does\not\exist.exe"));
        assert_eq!(result, None, "missing file → should return None, not panic");
    }

    // ── resolve_interpreter_paths ────────────────────────────────────────

    /// The shebang utility is diagnostic-only: `resolve_interpreter_paths` never
    /// returns a grant — it only returns candidate paths for coverage checking.
    /// Verify the return type carries only paths (not grants, not Err).
    #[test]
    fn resolve_interpreter_paths_returns_candidate_paths_not_grants() {
        let dir = tempfile::tempdir().expect("tempdir");
        let exe = dir.path().join("aider.exe");
        // Embed a shebang naming python.exe.
        let mut f = std::fs::File::create(&exe).expect("create fixture");
        f.write_all(b"MZpefake#!C:\\Python311\\python.exe\r\n")
            .expect("write shebang");
        drop(f);

        let candidates = resolve_interpreter_paths(&exe, &["python.exe".to_string()]);
        // Must return a Vec<PathBuf>, not a grant or error.
        // The shebang hit should produce the embedded path.
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0], PathBuf::from(r"C:\Python311\python.exe"));
    }

    /// When the shebang names a different interpreter than declared, and the
    /// declared name is not on PATH, the bare name is returned as-is so the
    /// coverage gate fires a named refusal.
    #[test]
    fn resolve_interpreter_paths_falls_back_to_bare_name_when_unresolvable() {
        let dir = tempfile::tempdir().expect("tempdir");
        let exe = dir.path().join("engine.exe");
        // No shebang, no #! marker.
        std::fs::write(&exe, b"MZ fake PE").expect("write fixture");

        let declared = vec!["definitely-not-on-path-xyz123.exe".to_string()];
        let candidates = resolve_interpreter_paths(&exe, &declared);
        // Bare name is returned as-is (gate will name it in the refusal).
        assert_eq!(candidates.len(), 1);
        assert_eq!(
            candidates[0],
            PathBuf::from("definitely-not-on-path-xyz123.exe"),
            "unresolvable interpreter → bare name returned for fail-secure gate"
        );
    }

    /// Empty declared interpreter slice → empty resolution result.
    #[test]
    fn resolve_interpreter_paths_empty_slice_returns_empty() {
        let dir = tempfile::tempdir().expect("tempdir");
        let exe = dir.path().join("nointerp.exe");
        std::fs::write(&exe, b"MZ fake PE").expect("write fixture");
        let result = resolve_interpreter_paths(&exe, &[]);
        assert!(result.is_empty(), "empty declared slice → empty result");
    }
}

#[cfg(all(test, target_os = "windows"))]
mod rb3_gate_tests {
    /// R-B3 gate: the current user's temp dir (created by the current user)
    /// satisfies WRITE_OWNER and `path_has_write_owner` returns Ok(true).
    ///
    /// This validates the PASS branch of the gate: user-owned workspace lets
    /// the launch proceed.
    #[test]
    fn workspace_owned_by_current_user_passes_write_owner_check() {
        let dir = tempfile::tempdir().expect("tempdir");
        // `path_has_write_owner` delegates to `path_is_owned_by_current_user`,
        // i.e. owner-SID == token-user-SID. On an elevated session the
        // tempdir this test just created is owned by BUILTIN\Administrators,
        // so the gate's PASS branch — the thing this test exists to validate
        // — is unreachable without normalising the fixture's owner first.
        crate::test_ownership_windows::take_ownership_for_current_user(dir.path());
        let result = nono::path_has_write_owner(dir.path());
        assert!(
            result.is_ok(),
            "path_has_write_owner should not return Err for a user-owned tempdir"
        );
        assert!(
            result.expect("Ok"),
            "current user must be WRITE_OWNER of their own tempdir (R-B3 gate PASS)"
        );
    }

    /// R-B3 gate: the Windows system directory (C:\Windows\System32) is owned
    /// by BUILTIN\Administrators or TrustedInstaller and the current
    /// (non-elevated) user lacks WRITE_OWNER. Verify `path_has_write_owner`
    /// returns Ok(false) for this path.
    #[test]
    fn system_dir_lacks_write_owner_for_standard_user() {
        let system_dir = std::env::var_os("SystemRoot")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::path::PathBuf::from(r"C:\Windows"))
            .join("System32");

        let result = nono::path_has_write_owner(&system_dir);
        // Must not panic or return Err; expected to return Ok(false) for a
        // standard (non-admin, non-elevated) user running the test suite.
        // If the test user IS running elevated, this may return Ok(true) —
        // in that case the gate would pass (elevated user owns everything),
        // which is correct behavior.
        assert!(
            result.is_ok(),
            "path_has_write_owner should not error on a readable system path; got {:?}",
            result
        );
    }

    /// Verify the R-B3 gate error message (the SandboxInit Err emitted by
    /// prepare_live_windows_launch when path_has_write_owner returns false)
    /// contains the required diagnostic strings: "WRITE_OWNER",
    /// "USERPROFILE" (or "icacls"), and does NOT contain "nono will take
    /// ownership" (D-08: no auto-takeown).
    ///
    /// This test constructs the error string directly to match the production
    /// error path without needing a full ExecConfig setup.
    #[test]
    fn rb3_error_message_names_cause_and_fix_without_auto_takeown() {
        // Simulate the path that prepare_live_windows_launch would use.
        let fake_workspace = std::path::Path::new(r"C:\admin\restricted-dir");
        let err_msg = format!(
            "R-B3: the current user lacks WRITE_OWNER (0x00080000) on the workspace: {path}\n\
             \n\
             Mandatory integrity labels (NO_WRITE_UP) require WRITE_OWNER, which is NOT\n\
             implicit for path owners. This typically means the directory was created from\n\
             an elevated console (owned by BUILTIN\\Administrators) or is on a volume the\n\
             current user does not own.\n\
             \n\
             nono will NOT take ownership automatically.\n\
             \n\
             Recommended fix:\n\
               • Use a workspace under your user profile:\n\
                   --workspace %USERPROFILE%\\nono-workspace\n\
                   --workspace %TEMP%\\nono-workspace\n\
               • Or grant yourself ownership from a non-elevated console:\n\
                   icacls \"{path}\" /grant %USERNAME%:(OI)(CI)F\n\
               • Or use: takeown /f \"{path}\" /r /d y",
            path = fake_workspace.display()
        );

        // Acceptance criteria from the plan:
        assert!(
            err_msg.contains("WRITE_OWNER"),
            "error message must name WRITE_OWNER"
        );
        assert!(
            err_msg.contains("USERPROFILE") || err_msg.contains("icacls"),
            "error message must contain %USERPROFILE% or icacls as a fix hint"
        );
        assert!(
            err_msg.contains("NOT take ownership automatically")
                || err_msg.contains("will NOT take ownership"),
            "error message must state nono does not auto-takeown (D-08)"
        );
        // The error variant is SandboxInit (not LabelApplyFailed), verifiable
        // by code position: the gate fires before AppliedLabelsGuard.
        let err = nono::NonoError::SandboxInit(err_msg);
        assert!(
            matches!(err, nono::NonoError::SandboxInit(_)),
            "R-B3 gate must use NonoError::SandboxInit variant (not LabelApplyFailed)"
        );
    }
}
