//! Windows sandbox implementation.
//!
//! Provides directory read / read-write capability grants, blocked network mode,
//! and port-level WFP filtering (connect, bind, and localhost ports) for the
//! Windows backend. Supervisor activation is handled by `nono-wfp-service` via
//! named-pipe IPC; this module exposes the policy-compilation and support-info
//! surface consumed by the facade in `sandbox/mod.rs`.

use crate::capability::CapabilitySet;
use crate::error::{NonoError, Result};
use crate::sandbox::{
    PreviewRuntimeStatus, SupportInfo, SupportStatus, WindowsFilesystemPolicy,
    WindowsFilesystemRule, WindowsNetworkBackendKind, WindowsNetworkLaunchSupport,
    WindowsNetworkPolicy, WindowsNetworkPolicyMode, WindowsPreviewContext,
    WindowsPreviewEntryPoint, WindowsSupervisorContext, WindowsSupervisorFeatureKind,
    WindowsSupervisorSupport,
};
use std::mem::size_of;
use std::os::windows::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};
use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, LocalFree, HANDLE};
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, GetNamedSecurityInfoW,
    SetNamedSecurityInfoW, SDDL_REVISION_1, SE_FILE_OBJECT,
};
use windows_sys::Win32::Security::{
    CreateWellKnownSid, DuplicateTokenEx, GetAce, GetSecurityDescriptorSacl, GetSidSubAuthority,
    GetSidSubAuthorityCount, SecurityAnonymous, SetTokenInformation, TokenIntegrityLevel,
    TokenPrimary, WinLowLabelSid, ACE_HEADER, ACL, INHERIT_ONLY_ACE, LABEL_SECURITY_INFORMATION,
    PSECURITY_DESCRIPTOR, SECURITY_IMPERSONATION_LEVEL, SECURITY_MAX_SID_SIZE,
    SYSTEM_MANDATORY_LABEL_ACE, TOKEN_ADJUST_DEFAULT, TOKEN_ASSIGN_PRIMARY, TOKEN_DUPLICATE,
    TOKEN_MANDATORY_LABEL, TOKEN_QUERY,
};
use windows_sys::Win32::System::SystemServices::{
    SECURITY_MANDATORY_LOW_RID, SE_GROUP_INTEGRITY, SYSTEM_MANDATORY_LABEL_ACE_TYPE,
    SYSTEM_MANDATORY_LABEL_NO_EXECUTE_UP, SYSTEM_MANDATORY_LABEL_NO_READ_UP,
    SYSTEM_MANDATORY_LABEL_NO_WRITE_UP,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

const WINDOWS_PREVIEW_SUPPORTED: bool = true;
const WINDOWS_SUPPORTED_DETAILS: &str =
    "Windows sandbox enforcement supports directory and single-file grants in read, \
     write, and read-write modes (enforced via per-path mandatory integrity labels), \
     blocked network mode, port-level network filtering (connect, bind, and localhost ports), \
     and default signal/process/ipc modes. Runtime capability expansion \
     and platform-specific rules are not in the supported subset. \
     `nono shell` is supported on Windows 10 build 17763+ via ConPTY \
     (CreatePseudoConsole); the supervisor stays alive as Job Object owner. \
     `nono wrap` is also supported.";

pub fn apply(caps: &CapabilitySet) -> Result<()> {
    // 1. Filesystem shape validation
    let fs_policy = compile_filesystem_policy(caps);
    if !fs_policy.unsupported.is_empty() {
        return Err(NonoError::UnsupportedPlatform(format!(
            "Windows sandbox does not support: {}",
            fs_policy.unsupported_messages().join(", ")
        )));
    }

    // 1b. Phase 21: apply a SYSTEM_MANDATORY_LABEL_ACE (Low IL RID + mode-derived
    // mask) to each compiled filesystem rule. Fail-closed (I-01) — any label
    // application error aborts `apply()` with `NonoError::LabelApplyFailed`
    // carrying the exact path + Win32 HRESULT + actionable hint. Never silently
    // degrades to a broader grant.
    //
    // Order: apply labels BEFORE the network/signal/ipc checks so a later
    // validation failure (e.g., WFP service absent) does not leave behind
    // partially-labeled files. CAVEAT: if the labels-applied loop returns Err
    // partway through, the files already labeled in this invocation are NOT
    // reverted here — revert-on-error is handled by the RAII guard in
    // `exec_strategy_windows/` (Plan 21-04). This library-level `apply()` is
    // the bare primitive, intentionally stateless; the CLI always wraps the
    // call site in a guard.
    for rule in &fs_policy.rules {
        let mask = label_mask_for_access_mode(rule.access);
        try_set_mandatory_label(&rule.path, mask)?;
    }

    // 2. Network shape validation
    let net_policy = compile_network_policy(caps);
    if !net_policy.unsupported.is_empty() {
        return Err(NonoError::UnsupportedPlatform(format!(
            "Windows sandbox does not support: {}",
            net_policy.unsupported_messages().join(", ")
        )));
    }

    // 3. Remaining field validation against defaults
    if caps.signal_mode() != crate::SignalMode::Isolated {
        return Err(NonoError::UnsupportedPlatform(
            "Windows sandbox does not support non-default signal mode".to_string(),
        ));
    }
    if caps.process_info_mode() != crate::ProcessInfoMode::Isolated {
        return Err(NonoError::UnsupportedPlatform(
            "Windows sandbox does not support non-default process info mode".to_string(),
        ));
    }
    if caps.ipc_mode() != crate::IpcMode::SharedMemoryOnly {
        return Err(NonoError::UnsupportedPlatform(
            "Windows sandbox does not support non-default IPC mode".to_string(),
        ));
    }
    if caps.extensions_enabled() {
        return Err(NonoError::UnsupportedPlatform(
            "Windows sandbox does not support runtime capability expansion".to_string(),
        ));
    }
    if !caps.platform_rules().is_empty() {
        return Err(NonoError::UnsupportedPlatform(
            "Windows sandbox does not support platform-specific rules (Seatbelt-only feature)"
                .to_string(),
        ));
    }

    // seatbelt_debug_deny is macOS-only and has no enforcement claim on Windows;
    // silently accepting it is correct (no overclaim).

    // 4. Validated — CLI layer can proceed with enforcement
    Ok(())
}

#[must_use]
pub fn is_supported() -> bool {
    WINDOWS_PREVIEW_SUPPORTED
}

#[must_use]
pub fn support_info() -> SupportInfo {
    SupportInfo {
        is_supported: WINDOWS_PREVIEW_SUPPORTED,
        status: SupportStatus::Supported,
        platform: "windows",
        details: WINDOWS_SUPPORTED_DETAILS.to_string(),
    }
}

#[must_use]
pub fn preview_runtime_status(
    caps: &CapabilitySet,
    execution_dir: &Path,
    _context: WindowsPreviewContext,
) -> PreviewRuntimeStatus {
    let mut reasons = Vec::new();

    let execution_dir = execution_dir
        .canonicalize()
        .unwrap_or_else(|_| execution_dir.to_path_buf());
    let execution_dir = normalize_windows_path(&execution_dir);

    let fs_policy = compile_filesystem_policy(caps);
    let has_user_intent_fs = fs_policy
        .rules
        .iter()
        .any(|rule| rule.source.is_user_intent())
        || !fs_policy.unsupported.is_empty();

    for label in fs_policy.unsupported_reason_labels() {
        reasons.push(label);
    }

    if has_user_intent_fs
        && fs_policy.has_user_intent_directory_rules()
        && !fs_policy.covers_execution_dir(&execution_dir)
    {
        reasons.push("execution directory outside supported allowlist");
    }
    let network_policy = compile_network_policy(caps);
    if matches!(
        network_policy.mode,
        WindowsNetworkPolicyMode::ProxyOnly { .. }
    ) {
        reasons.push("proxy network restrictions");
    }
    for label in network_policy.unsupported_reason_labels() {
        reasons.push(label);
    }

    if caps.extensions_enabled() {
        reasons.push("runtime capability expansion");
    }

    if !caps.platform_rules().is_empty() {
        reasons.push("platform-specific sandbox rules");
    }

    if caps.signal_mode() != crate::SignalMode::Isolated
        || caps.process_info_mode() != crate::ProcessInfoMode::Isolated
        || caps.ipc_mode() != crate::IpcMode::SharedMemoryOnly
    {
        reasons.push("explicit process or IPC restrictions");
    }

    reasons.sort_unstable();
    reasons.dedup();

    if reasons.is_empty() {
        PreviewRuntimeStatus::AdvisoryOnly
    } else {
        PreviewRuntimeStatus::RequiresEnforcement { reasons }
    }
}

/// Returns Ok if the current Windows build is >= 17763 (ConPTY minimum).
/// Returns Err with a clear message if the build is older.
///
/// Uses `RtlGetVersion` (ntdll) which bypasses the application-compatibility
/// shim that `GetVersionExW` applies on Windows 10+.
fn check_conpty_minimum_build() -> Result<()> {
    use windows_sys::Wdk::System::SystemServices::RtlGetVersion;
    use windows_sys::Win32::System::SystemInformation::OSVERSIONINFOW;

    let mut info: OSVERSIONINFOW = unsafe {
        // SAFETY: OSVERSIONINFOW is a plain C struct; zero-init is the
        // required baseline before calling RtlGetVersion.
        std::mem::zeroed()
    };
    info.dwOSVersionInfoSize = std::mem::size_of::<OSVERSIONINFOW>() as u32;

    let status = unsafe {
        // SAFETY: `info` is a valid, initialized OSVERSIONINFOW with the
        // size field set.
        RtlGetVersion(&mut info)
    };

    if status != 0 {
        return Err(crate::error::NonoError::UnsupportedPlatform(format!(
            "Could not determine Windows build number (RtlGetVersion returned 0x{:X}). \
             `nono shell` requires Windows 10 build 17763 or later.",
            status
        )));
    }

    const CONPTY_MINIMUM_BUILD: u32 = 17763;
    if info.dwBuildNumber < CONPTY_MINIMUM_BUILD {
        return Err(crate::error::NonoError::UnsupportedPlatform(format!(
            "Windows build {} is too old for `nono shell`. \
             ConPTY (CreatePseudoConsole) requires build {} (Windows 10 October 2018 Update) or later. \
             There is no non-PTY fallback - upgrade Windows to use `nono shell`.",
            info.dwBuildNumber, CONPTY_MINIMUM_BUILD
        )));
    }

    Ok(())
}

pub fn validate_preview_entry_point(
    entry_point: WindowsPreviewEntryPoint,
    caps: &CapabilitySet,
    execution_dir: &Path,
    context: WindowsPreviewContext,
) -> Result<()> {
    match entry_point {
        WindowsPreviewEntryPoint::RunDirect => {
            if let PreviewRuntimeStatus::RequiresEnforcement { reasons } =
                preview_runtime_status(caps, execution_dir, context)
            {
                return Err(NonoError::UnsupportedPlatform(format!(
                    "Windows cannot enforce the requested sandbox controls for this live run ({}). \
Use `nono run --dry-run ...` to validate policy, or rerun without those controls. \
This is an explicit Windows product-surface limitation, not a silent fallback.",
                    reasons.join(", ")
                )));
            }
            Ok(())
        }
        WindowsPreviewEntryPoint::Shell => {
            check_conpty_minimum_build()?;

            if let PreviewRuntimeStatus::RequiresEnforcement { reasons } =
                preview_runtime_status(caps, execution_dir, context)
            {
                return Err(NonoError::UnsupportedPlatform(format!(
                    "Windows cannot enforce the requested sandbox controls for this nono shell run ({}). \
Use `nono shell --dry-run ...` to validate policy, or rerun without those controls.",
                    reasons.join(", ")
                )));
            }
            Ok(())
        }
        WindowsPreviewEntryPoint::Wrap => {
            if let PreviewRuntimeStatus::RequiresEnforcement { reasons } =
                preview_runtime_status(caps, execution_dir, context)
            {
                return Err(NonoError::UnsupportedPlatform(format!(
                    "Windows cannot enforce the requested sandbox controls for this nono wrap run ({}). \
Use `nono wrap --dry-run ...` to validate policy, or rerun without those controls. \
This is an explicit Windows product-surface limitation, not a silent fallback.",
                    reasons.join(", ")
                )));
            }
            Ok(())
        }
    }
}

#[must_use]
pub fn classify_supervisor_support(context: WindowsSupervisorContext) -> WindowsSupervisorSupport {
    let mut supported = Vec::new();
    let mut unsupported = Vec::new();

    if context.rollback_snapshots {
        supported.push(WindowsSupervisorFeatureKind::RollbackSnapshots);
    }
    if context.proxy_filtering {
        unsupported.push(WindowsSupervisorFeatureKind::ProxyFiltering);
    }
    if context.runtime_capability_expansion {
        unsupported.push(WindowsSupervisorFeatureKind::RuntimeCapabilityExpansion);
    }
    if context.runtime_trust_interception {
        unsupported.push(WindowsSupervisorFeatureKind::RuntimeTrustInterception);
    }

    supported.sort_unstable();
    supported.dedup();
    unsupported.sort_unstable();
    unsupported.dedup();

    WindowsSupervisorSupport {
        supported,
        unsupported,
    }
}

#[must_use]
pub fn compile_network_policy(caps: &CapabilitySet) -> WindowsNetworkPolicy {
    let mode = match caps.network_mode() {
        crate::NetworkMode::AllowAll => WindowsNetworkPolicyMode::AllowAll,
        crate::NetworkMode::Blocked => WindowsNetworkPolicyMode::Blocked,
        crate::NetworkMode::ProxyOnly { port, bind_ports } => WindowsNetworkPolicyMode::ProxyOnly {
            port: *port,
            bind_ports: bind_ports.clone(),
        },
    };

    let unsupported = Vec::new();
    let mut tcp_connect_ports = caps.tcp_connect_ports().to_vec();
    tcp_connect_ports.sort_unstable();
    tcp_connect_ports.dedup();
    let mut tcp_bind_ports = caps.tcp_bind_ports().to_vec();
    tcp_bind_ports.sort_unstable();
    tcp_bind_ports.dedup();
    let mut localhost_ports = caps.localhost_ports().to_vec();
    localhost_ports.sort_unstable();
    localhost_ports.dedup();
    // Ranges need interval merging, not duplicate removal — do NOT reuse the
    // plain sort_unstable()/dedup() pattern above for this field.
    let localhost_port_ranges = crate::capability::merge_port_ranges(caps.localhost_port_ranges());
    let requires_backend = !matches!(mode, WindowsNetworkPolicyMode::AllowAll)
        || !tcp_connect_ports.is_empty()
        || !tcp_bind_ports.is_empty()
        || !localhost_ports.is_empty()
        || !localhost_port_ranges.is_empty();
    let preferred_backend = if requires_backend {
        WindowsNetworkBackendKind::Wfp
    } else {
        WindowsNetworkBackendKind::None
    };
    let active_backend = preferred_backend;

    WindowsNetworkPolicy {
        mode,
        tcp_connect_ports,
        tcp_bind_ports,
        localhost_ports,
        localhost_port_ranges,
        unsupported,
        preferred_backend,
        active_backend,
    }
}

#[must_use]
pub fn network_launch_support(
    policy: &WindowsNetworkPolicy,
    resolved_program: &Path,
) -> WindowsNetworkLaunchSupport {
    let _ = (policy, resolved_program);
    WindowsNetworkLaunchSupport::Supported
}

fn normalize_windows_path(path: &Path) -> PathBuf {
    let raw = path.as_os_str().to_string_lossy();

    if let Some(stripped) = raw.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{stripped}"));
    }
    if let Some(stripped) = raw.strip_prefix(r"\\?\") {
        return PathBuf::from(stripped);
    }

    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => normalized.push(prefix.as_os_str()),
            Component::RootDir => normalized.push(std::path::MAIN_SEPARATOR.to_string()),
            Component::CurDir => {}
            Component::ParentDir => normalized.push(".."),
            Component::Normal(part) => normalized.push(part),
        }
    }
    normalized
}

/// Least-privilege fix hint for an executable or interpreter that the policy
/// does not cover. Coverage checks `Read` only, so the hint is a read grant,
/// never a read-write `--allow`; and it always names the exact file. The
/// library is policy-free, so it cannot tell a home, AppData or drive-root
/// parent from a project directory, and therefore never widens to the parent.
fn launch_coverage_hint(path: &Path) -> String {
    format!("--read-file {}", path.display())
}

pub(crate) fn windows_paths_equal_case_insensitive(left: &Path, right: &Path) -> bool {
    crate::path::paths_eq(left, right)
}

pub(crate) fn windows_paths_start_with_case_insensitive(path: &Path, prefix: &Path) -> bool {
    crate::path::paths_start_with(path, prefix)
}

fn low_integrity_runtime_prefixes() -> Vec<PathBuf> {
    let mut prefixes = Vec::new();
    let Some(local_appdata) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) else {
        return prefixes;
    };

    prefixes.push(normalize_windows_path(
        &local_appdata.join("Temp").join("Low"),
    ));

    if let Some(appdata_root) = local_appdata.parent() {
        prefixes.push(normalize_windows_path(&appdata_root.join("LocalLow")));
    }

    prefixes.sort();
    prefixes.dedup();
    prefixes
}

struct OwnedSecurityDescriptor(PSECURITY_DESCRIPTOR);

impl Drop for OwnedSecurityDescriptor {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                // SAFETY: The security descriptor was allocated by
                // GetNamedSecurityInfoW and must be released with LocalFree.
                let _ = LocalFree(self.0 as _);
            }
        }
    }
}

/// RAII wrapper around a Win32 `HANDLE` — closes via `CloseHandle` on Drop
/// exactly once.
///
/// Used by [`create_low_integrity_primary_token`] (Phase 31 D-06 lift) and any
/// downstream consumer that needs token handle ownership without manually
/// auditing every error path. The wrapper is `pub` so `nono-shell-broker`
/// (Phase 31 D-05) and `nono-cli` consume the same type.
///
/// Null handles are skipped on Drop (idiomatic Win32: zero handle = no-op).
#[derive(Debug)]
pub struct OwnedHandle(pub HANDLE);

impl OwnedHandle {
    /// Returns the raw `HANDLE` for FFI use without transferring ownership.
    #[must_use]
    pub fn raw(&self) -> HANDLE {
        self.0
    }
}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                // SAFETY: This handle is owned by the wrapper and is closed
                // exactly once on drop; null was checked above.
                let _ = CloseHandle(self.0);
            }
        }
    }
}

/// Construct a Low Mandatory Integrity Level primary token by duplicating the
/// current process's token and lowering its integrity level via
/// `SetTokenInformation(TokenIntegrityLevel, ..)`.
///
/// Used by `nono-shell-broker.exe` (Phase 31 D-05) to lower its own duplicate
/// token to Low IL before passing it to `CreateProcessAsUserW` for the
/// sandboxed shell child. Also reachable from `nono-cli`'s legacy Direct
/// path (structurally unreachable today; see Phase 31 D-15).
///
/// Library boundary preserved: function is parameterless and policy-free.
///
/// Mechanism MUST stay byte-equivalent to the validated PoC at
/// `.planning/quick/260508-m99-broker-process-poc-minimal-rust-binary-t/poc-broker/src/main.rs:36-103`
/// and to the pre-lift source at
/// `crates/nono-cli/src/exec_strategy_windows/launch.rs:1075-1167` (D-06:
/// single source of truth).
///
/// # Errors
///
/// Returns [`NonoError::SandboxInit`] with a Windows `GetLastError` code if any
/// of `OpenProcessToken`, `DuplicateTokenEx`, `CreateWellKnownSid`, or
/// `SetTokenInformation` fail.
#[must_use = "the returned OwnedHandle owns a Win32 HANDLE and must be retained until CreateProcess[AsUser]W has consumed it"]
pub fn create_low_integrity_primary_token() -> Result<OwnedHandle> {
    let mut current_token: HANDLE = std::ptr::null_mut();
    let opened = unsafe {
        // SAFETY: We pass a valid mutable out-pointer and request access on the
        // current process token only.
        OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_DUPLICATE | TOKEN_QUERY | TOKEN_ASSIGN_PRIMARY | TOKEN_ADJUST_DEFAULT,
            &mut current_token,
        )
    };
    if opened == 0 {
        return Err(NonoError::SandboxInit(format!(
            "Failed to open Windows process token for low-integrity launch (GetLastError={})",
            unsafe { GetLastError() }
        )));
    }
    let current_token = OwnedHandle(current_token);

    let mut primary_token: HANDLE = std::ptr::null_mut();
    let duplicated = unsafe {
        // SAFETY: We duplicate the current process token into a primary token
        // for child process creation.
        DuplicateTokenEx(
            current_token.raw(),
            TOKEN_ASSIGN_PRIMARY | TOKEN_DUPLICATE | TOKEN_QUERY | TOKEN_ADJUST_DEFAULT,
            std::ptr::null(),
            // Per Win32 docs (DuplicateTokenEx remarks): ImpersonationLevel is
            // ignored when TokenType is TokenPrimary. SecurityAnonymous (0) is the
            // idiomatic choice — empirically equivalent here, and the conventional
            // marker for "primary token, not for impersonation use" (CR-01 hygiene).
            SecurityAnonymous as SECURITY_IMPERSONATION_LEVEL,
            TokenPrimary,
            &mut primary_token,
        )
    };
    if duplicated == 0 {
        return Err(NonoError::SandboxInit(format!(
            "Failed to duplicate Windows process token for low-integrity launch (GetLastError={})",
            unsafe { GetLastError() }
        )));
    }
    let primary_token = OwnedHandle(primary_token);

    apply_low_il_label(&primary_token)?;

    Ok(primary_token)
}

/// Applies a Low-Integrity mandatory-label (`WinLowLabelSid`, `SE_GROUP_INTEGRITY`)
/// to an already-primary token via `SetTokenInformation(TokenIntegrityLevel)`.
///
/// This is the SHARED label step factored out of `create_low_integrity_primary_token`
/// so that `apply_low_il_label_to_token` (used to label the AppContainer child
/// post-spawn, Plan 62-12) can reuse the identical label path. Both call sites
/// apply this last, making the Low-IL label byte-equivalent across paths.
///
/// # Errors
///
/// Returns [`NonoError::SandboxInit`] with a Windows `GetLastError` code if
/// `CreateWellKnownSid` or `SetTokenInformation` fail.
fn apply_low_il_label(token: &OwnedHandle) -> Result<()> {
    let mut sid_buffer = [0u8; SECURITY_MAX_SID_SIZE as usize];
    let mut sid_size = sid_buffer.len() as u32;
    let created = unsafe {
        // SAFETY: The destination buffer is valid and sized per
        // SECURITY_MAX_SID_SIZE for a well-known SID.
        CreateWellKnownSid(
            WinLowLabelSid,
            std::ptr::null_mut(),
            sid_buffer.as_mut_ptr() as *mut _,
            &mut sid_size,
        )
    };
    if created == 0 {
        return Err(NonoError::SandboxInit(format!(
            "Failed to create Windows low-integrity SID (GetLastError={})",
            unsafe { GetLastError() }
        )));
    }

    let label_size = size_of::<TOKEN_MANDATORY_LABEL>() + sid_size as usize;
    let mut label_buffer = vec![0u8; label_size];
    let label_ptr = label_buffer.as_mut_ptr() as *mut TOKEN_MANDATORY_LABEL;
    let sid_ptr = unsafe {
        // SAFETY: `label_buffer` is sized to hold a TOKEN_MANDATORY_LABEL prefix
        // plus the SID bytes; the offset stays inside the allocation.
        label_buffer
            .as_mut_ptr()
            .add(size_of::<TOKEN_MANDATORY_LABEL>()) as *mut _
    };
    unsafe {
        // SAFETY: `sid_ptr` lives inside `label_buffer`, sized to fit
        // `sid_size` bytes from `sid_buffer`. `label_ptr` aliases the same
        // buffer with the documented Win32 layout.
        std::ptr::copy_nonoverlapping(sid_buffer.as_ptr(), sid_ptr as *mut u8, sid_size as usize);
        (*label_ptr).Label.Sid = sid_ptr;
        (*label_ptr).Label.Attributes = SE_GROUP_INTEGRITY as u32;
    }
    let adjusted = unsafe {
        // SAFETY: `token` is a valid primary token handle; `label_ptr`
        // points to a fully populated TOKEN_MANDATORY_LABEL structure of
        // `label_size` bytes inside `label_buffer`.
        SetTokenInformation(
            token.raw(),
            TokenIntegrityLevel,
            label_ptr as *mut _,
            label_size as u32,
        )
    };
    if adjusted == 0 {
        return Err(NonoError::SandboxInit(format!(
            "Failed to lower Windows child token integrity level (GetLastError={})",
            unsafe { GetLastError() }
        )));
    }
    Ok(())
}

/// Applies the Low-IL mandatory label (`WinLowLabelSid`, `NO_WRITE_UP`) to a
/// child process's primary token referenced by `token` (a raw `HANDLE` opened
/// with at least `TOKEN_ADJUST_DEFAULT | TOKEN_QUERY`).
///
/// # Plan 62-12 (debug `wfp-write-restricted-0142` D1 step 3 / D5 #4)
///
/// The AppContainer (lowbox) spawn produces a child whose token already enjoys
/// AppContainer write-up isolation, but we set Low explicitly for parity with
/// the documented Low-IL model and defence-in-depth. The broker calls this on
/// the SUSPENDED child's primary token (opened via `OpenProcessToken`) before
/// resuming the main thread, so the label is in place before any user code runs.
///
/// # Safety contract
///
/// `token` MUST be a valid, open primary-token handle for the lifetime of the
/// call. The function does not take ownership of the handle (the caller closes
/// it). FAIL-CLOSED: any failure returns [`NonoError::SandboxInit`].
///
/// # Errors
///
/// Returns [`NonoError::SandboxInit`] if `CreateWellKnownSid` or
/// `SetTokenInformation` fail.
pub fn apply_low_il_label_to_token(token: HANDLE) -> Result<()> {
    // Reuse the shared label step. `apply_low_il_label` borrows an `OwnedHandle`
    // but only calls `.raw()`; we must NOT let it close the borrowed handle on
    // drop, so wrap-borrow via a non-owning shim. Construct an OwnedHandle, call
    // through, then forget it so its Drop does not CloseHandle the caller's handle.
    let borrowed = OwnedHandle(token);
    let result = apply_low_il_label(&borrowed);
    std::mem::forget(borrowed);
    result
}

/// RAII wrapper around a package `PSID` allocated by
/// [`DeriveAppContainerSidFromAppContainerName`], released via `FreeSid`.
///
/// NOTE: this is a DIFFERENT allocator/free pair from [`OwnedSid`] (which wraps
/// `ConvertStringSidToSidW` allocations freed via `LocalFree`).
/// `DeriveAppContainerSidFromAppContainerName` documents `FreeSid` as the
/// matching release call, so this type MUST NOT use `LocalFree`.
pub struct OwnedAppContainerSid(windows_sys::Win32::Security::PSID);

impl OwnedAppContainerSid {
    /// Borrow the raw package `PSID`. The pointer is valid only while `self`
    /// is alive; callers MUST keep the `OwnedAppContainerSid` in scope for the
    /// duration of any FFI call that consumes the SID (e.g. building a
    /// `SECURITY_CAPABILITIES`).
    #[must_use]
    pub fn as_psid(&self) -> windows_sys::Win32::Security::PSID {
        self.0
    }
}

impl Drop for OwnedAppContainerSid {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                // SAFETY: the SID was allocated by
                // DeriveAppContainerSidFromAppContainerName and `FreeSid` is the
                // documented matching release call. Freed exactly once on drop;
                // null was checked above.
                let _ = windows_sys::Win32::Security::FreeSid(self.0);
            }
        }
    }
}

/// Derives the per-run AppContainer (package) SID from an AppContainer moniker
/// such as `nono.session.<uuid>` via
/// [`DeriveAppContainerSidFromAppContainerName`].
///
/// # Plan 62-12 (F-62-UAT-05 redesign — debug `wfp-write-restricted-0142` D1/D2)
///
/// The derivation is a pure, deterministic function of the name (no profile
/// registration, no elevation): the same name always yields the same
/// `S-1-15-2-*` package SID. This is the load-bearing property of the
/// single-source invariant — the broker (which builds the lowbox token's
/// `SECURITY_CAPABILITIES`) and the WFP request (which scopes the
/// `ALE_USER_ID` filter) both call this with the SAME name and obtain the SAME
/// SID without marshaling SID bytes across the argv boundary.
///
/// The returned [`OwnedAppContainerSid`] frees the SID via `FreeSid` on Drop.
///
/// # FAIL-CLOSED CONTRACT
///
/// A non-`S_OK` HRESULT or a null out-pointer returns [`NonoError::SandboxInit`].
/// The caller (broker token build / WFP request) MUST propagate the error and
/// MUST NOT fall back to a non-AppContainer token or an unscoped filter.
///
/// # Errors
///
/// Returns [`NonoError::SandboxInit`] if `DeriveAppContainerSidFromAppContainerName`
/// fails (non-zero HRESULT) or yields a null SID.
#[must_use = "the returned OwnedAppContainerSid frees the package SID on drop and must outlive any FFI use of the SID"]
pub fn derive_app_container_sid(name: &str) -> Result<OwnedAppContainerSid> {
    use windows_sys::Win32::Security::Isolation::DeriveAppContainerSidFromAppContainerName;

    if name.is_empty() {
        return Err(NonoError::SandboxInit(
            "AppContainer name must not be empty".into(),
        ));
    }
    let wide_name: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    let mut psid: windows_sys::Win32::Security::PSID = std::ptr::null_mut();
    let hr = unsafe {
        // SAFETY: `wide_name` is a valid nul-terminated UTF-16 buffer that lives
        // for the duration of the call; `psid` is a valid out-pointer. On
        // success the callee allocates a package SID that MUST be freed with
        // `FreeSid` (handled by OwnedAppContainerSid's Drop).
        DeriveAppContainerSidFromAppContainerName(wide_name.as_ptr(), &mut psid)
    };
    if hr != 0 || psid.is_null() {
        return Err(NonoError::SandboxInit(format!(
            "DeriveAppContainerSidFromAppContainerName({name:?}) failed (HRESULT=0x{hr:08X})"
        )));
    }
    Ok(OwnedAppContainerSid(psid))
}

/// Converts a package `PSID` to its SDDL string form (`S-1-15-2-*`) via
/// `ConvertSidToStringSidW`.
///
/// Used on the WFP-request side to feed the existing `ALE_USER_ID` security
/// descriptor path the package SID string (the value that previously carried
/// the synthetic `S-1-5-117-*` session SID). The returned `String` is owned by
/// Rust; the intermediate Win32 allocation is freed before return.
///
/// # FAIL-CLOSED CONTRACT
///
/// A `ConvertSidToStringSidW` failure returns [`NonoError::SandboxInit`]; no
/// partial/empty string is ever returned.
///
/// # Errors
///
/// Returns [`NonoError::SandboxInit`] if `ConvertSidToStringSidW` fails or
/// yields a null pointer.
pub fn package_sid_to_string(sid: &OwnedAppContainerSid) -> Result<String> {
    use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;

    let mut str_ptr: windows_sys::core::PWSTR = std::ptr::null_mut();
    let ok = unsafe {
        // SAFETY: `sid.as_psid()` is a valid package SID owned by `sid` (kept
        // alive across this call); `str_ptr` is a valid out-pointer. On success
        // the callee allocates a UTF-16 string that MUST be freed with
        // `LocalFree` (done below before return).
        ConvertSidToStringSidW(sid.as_psid(), &mut str_ptr)
    };
    if ok == 0 || str_ptr.is_null() {
        let gle = unsafe { GetLastError() };
        return Err(NonoError::SandboxInit(format!(
            "ConvertSidToStringSidW failed for package SID (GetLastError={gle})"
        )));
    }
    // Compute the wide-string length, copy into a Rust String, then free.
    let s = unsafe {
        // SAFETY: `str_ptr` points to a nul-terminated UTF-16 string allocated
        // by ConvertSidToStringSidW; we read up to the first nul to size it.
        let mut len = 0usize;
        while *str_ptr.add(len) != 0 {
            len += 1;
        }
        let slice = std::slice::from_raw_parts(str_ptr, len);
        String::from_utf16_lossy(slice)
    };
    unsafe {
        // SAFETY: `str_ptr` was allocated by ConvertSidToStringSidW; LocalFree
        // is the documented release call. Freed exactly once.
        let _ = LocalFree(str_ptr as _);
    }
    Ok(s)
}

/// `CreateAppContainerProfile` returns one of these "already registered"
/// HRESULTs when the named profile exists (e.g. a prior crashed run left it).
/// The package SID is deterministic from the name, so an already-registered
/// profile is REUSED, not an error.
///
/// Two distinct codes are tolerated because the API has been observed to return
/// EITHER, depending on Windows build:
/// - `HRESULT_FROM_WIN32(ERROR_ALREADY_EXISTS)` = 0x800700B7 (the live Win11
///   build-26200 return, confirmed by this plan's host test).
/// - `HRESULT_FROM_WIN32(ERROR_FILE_EXISTS)` = 0x80070050 (the value the
///   reference spike `spike_wfp_appcontainer.rs` tolerated).
///
/// Tolerating both is strictly fail-SAFE: an already-registered profile with a
/// deterministic SID is exactly the reuse case, never a security-relevant
/// failure. Any OTHER HRESULT still propagates (fail-closed).
const HR_PROFILE_ALREADY_EXISTS: i32 = 0x8007_00B7u32 as i32;
/// Alternate "already exists" HRESULT (`ERROR_FILE_EXISTS`); see
/// [`HR_PROFILE_ALREADY_EXISTS`].
const HR_PROFILE_FILE_EXISTS: i32 = 0x8007_0050u32 as i32;

/// RAII guard for a per-run AppContainer PROFILE registered via
/// [`create_app_container_profile`].
///
/// # Plan 62-13 (the AppContainer SPAWN fix — debug `wfp-write-restricted-0142`)
///
/// A *derived-only* package SID (from `DeriveAppContainerSidFromAppContainerName`)
/// is NOT sufficient to spawn an AppContainer child: `CreateProcessW` with
/// `SECURITY_CAPABILITIES` fails `ERROR_FILE_NOT_FOUND` unless the AppContainer
/// PROFILE has been REGISTERED first. Registration (via
/// `CreateAppContainerProfile`) creates the registry entry and the
/// `\Sessions\<n>\AppContainerNamedObjects\<pkgSid>` private named-object
/// namespace the lowbox launches into. The decisive elevated spike
/// (`crates/nono-cli/examples/spike_wfp_appcontainer.rs`) proved that with the
/// profile registered the AppContainer child STARTS and WFP kernel-blocks its
/// outbound connection via the existing `ALE_USER_ID(packageSid)` filter.
///
/// The guard holds the registered profile NAME and, on Drop, deletes the profile
/// (best-effort) via `DeleteAppContainerProfile`. The holder MUST keep the guard
/// in scope until AFTER the child it spawned has exited (the broker waits on the
/// child, then drops the guard), so the profile/namespace outlives every child
/// that depends on it.
///
/// # FAIL-CLOSED CONTRACT
///
/// [`create_app_container_profile`] propagates any `CreateAppContainerProfile`
/// failure OTHER than `ERROR_ALREADY_EXISTS` as [`NonoError::SandboxInit`]. The
/// caller (broker) MUST `?`-propagate and NEVER spawn an unregistered child —
/// an unregistered/unmatched lowbox = silent non-enforcement. Profile DELETE on
/// Drop is best-effort: a cleanup failure is LOGGED, never propagated, never
/// panics (a delete failure must not fail the run).
#[must_use = "the returned AppContainerProfile deletes the profile on drop; keep it in scope until the AppContainer child exits"]
pub struct AppContainerProfile {
    /// Nul-terminated UTF-16 AppContainer moniker, retained so Drop can call
    /// `DeleteAppContainerProfile` with the SAME name that was registered.
    name_wide: Vec<u16>,
    /// The original moniker (for diagnostics on Drop).
    name: String,
}

/// Registers the per-run AppContainer profile `name` (e.g. `nono.session.<uuid>`)
/// via `CreateAppContainerProfile`, returning an [`AppContainerProfile`] RAII
/// guard whose Drop deletes the profile.
///
/// Tolerates `HRESULT_FROM_WIN32(ERROR_ALREADY_EXISTS)` (0x80070050) — a crashed
/// prior run may have left the profile registered; the SID is deterministic from
/// the name, so the existing profile is REUSED. The package SID returned by the
/// API on the fresh-create path is freed immediately (via `FreeSid`); the
/// registration (not the SID) is what this function provides — callers derive the
/// SID separately via [`derive_app_container_sid`] to preserve the single-source
/// invariant.
///
/// Ported from the proven sequence in
/// `crates/nono-cli/examples/spike_wfp_appcontainer.rs`.
///
/// # FAIL-CLOSED CONTRACT
///
/// Any `CreateAppContainerProfile` HRESULT other than `S_OK` or
/// `ERROR_ALREADY_EXISTS` returns [`NonoError::SandboxInit`]. The caller MUST
/// propagate and MUST NOT spawn the AppContainer child without a registered
/// profile.
///
/// # Errors
///
/// Returns [`NonoError::SandboxInit`] if `name` is empty or
/// `CreateAppContainerProfile` fails with an HRESULT other than
/// `ERROR_ALREADY_EXISTS`.
#[must_use = "the returned AppContainerProfile deletes the profile on drop; keep it in scope until the AppContainer child exits"]
pub fn create_app_container_profile(name: &str) -> Result<AppContainerProfile> {
    use windows_sys::Win32::Security::Isolation::CreateAppContainerProfile;

    if name.is_empty() {
        return Err(NonoError::SandboxInit(
            "AppContainer profile name must not be empty".into(),
        ));
    }

    let name_wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    let display: Vec<u16> = "nono confined session"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let desc: Vec<u16> = "nono per-run AppContainer (WFP network confinement)"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();

    let mut psid: windows_sys::Win32::Security::PSID = std::ptr::null_mut();
    let hr = unsafe {
        // SAFETY: `name_wide`/`display`/`desc` are valid nul-terminated UTF-16
        // buffers that live for the duration of the call; no capabilities are
        // requested (null pointer, count 0); `psid` is a valid out-pointer. On
        // the fresh-create path the callee allocates a package SID that MUST be
        // freed with `FreeSid` (done below); on ALREADY_EXISTS no SID is written.
        CreateAppContainerProfile(
            name_wide.as_ptr(),
            display.as_ptr(),
            desc.as_ptr(),
            std::ptr::null(),
            0,
            &mut psid,
        )
    };

    if hr == 0 {
        if !psid.is_null() {
            unsafe {
                // SAFETY: `psid` was allocated by CreateAppContainerProfile; the
                // documented matching release call is `FreeSid` (NOT LocalFree).
                // We do not retain the SID — the registration is what matters;
                // the broker/WFP derive the SID from the name (single source).
                let _ = windows_sys::Win32::Security::FreeSid(psid);
            }
        }
        Ok(AppContainerProfile {
            name_wide,
            name: name.to_string(),
        })
    } else if hr == HR_PROFILE_ALREADY_EXISTS || hr == HR_PROFILE_FILE_EXISTS {
        // A prior (possibly crashed) run left the profile registered. The SID is
        // deterministic from the name, so reuse the existing registration. No SID
        // is allocated on this path.
        Ok(AppContainerProfile {
            name_wide,
            name: name.to_string(),
        })
    } else {
        Err(NonoError::SandboxInit(format!(
            "CreateAppContainerProfile({name:?}) failed (HRESULT=0x{:08X})",
            hr as u32
        )))
    }
}

impl Drop for AppContainerProfile {
    fn drop(&mut self) {
        use windows_sys::Win32::Security::Isolation::DeleteAppContainerProfile;

        let hr = unsafe {
            // SAFETY: `self.name_wide` is the same valid nul-terminated UTF-16
            // moniker used to register the profile. Best-effort cleanup; the
            // result is inspected only to LOG (never propagated, never panics).
            DeleteAppContainerProfile(self.name_wide.as_ptr())
        };
        if hr != 0 {
            tracing::warn!(
                profile = %self.name,
                hresult = format!("0x{:08X}", hr as u32),
                "AppContainer profile cleanup: DeleteAppContainerProfile failed (best-effort; \
                 the per-run profile may persist until the next reuse/cleanup)"
            );
        }
    }
}

/// Maps an `AccessMode` to the `SYSTEM_MANDATORY_LABEL_ACE.Mask` bits per
/// CONTEXT.md D-01 mask-encoding table.
///
/// - `Read` → `NO_WRITE_UP | NO_EXECUTE_UP` (Low IL subject can read, not write/execute-up)
/// - `Write` → `NO_READ_UP | NO_EXECUTE_UP` (Low IL subject can write, not read/execute-up)
/// - `ReadWrite` → `NO_EXECUTE_UP` only (Low IL subject can read + write, not execute-up)
///
/// Execute is never granted through a filesystem capability in the nono model —
/// executability is controlled by the profile's command allowlist and the Low
/// IL restricted token's execute rights. Always set `NO_EXECUTE_UP`.
#[must_use]
pub fn label_mask_for_access_mode(mode: crate::AccessMode) -> u32 {
    match mode {
        crate::AccessMode::Read => {
            SYSTEM_MANDATORY_LABEL_NO_WRITE_UP | SYSTEM_MANDATORY_LABEL_NO_EXECUTE_UP
        }
        crate::AccessMode::Write => {
            SYSTEM_MANDATORY_LABEL_NO_READ_UP | SYSTEM_MANDATORY_LABEL_NO_EXECUTE_UP
        }
        crate::AccessMode::ReadWrite => SYSTEM_MANDATORY_LABEL_NO_EXECUTE_UP,
    }
}

/// The integrity level a mandatory label is set at by
/// [`try_set_mandatory_label_at`].
///
/// An explicit enum (never free-form SDDL), so a caller cannot smuggle any
/// other ACE into the SACL it writes. The core attaches no meaning to either
/// level; which object gets which label is the caller's policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MandatoryLevel {
    /// `SECURITY_MANDATORY_LOW_RID` (0x1000), SDDL alias `LW`.
    Low,
    /// `SECURITY_MANDATORY_MEDIUM_RID` (0x2000), SDDL alias `ME`.
    Medium,
}

/// The SDDL integrity-level alias of `level`. The only place a
/// [`MandatoryLevel`] becomes SDDL text.
fn mandatory_level_sddl_alias(level: MandatoryLevel) -> &'static str {
    match level {
        MandatoryLevel::Low => "LW",
        MandatoryLevel::Medium => "ME",
    }
}

/// Applies (or replaces) a `SYSTEM_MANDATORY_LABEL_ACE` at
/// `SECURITY_MANDATORY_LOW_RID` on `path`, with the ACE `Mask` field set to
/// `mask` (typically the return value of `label_mask_for_access_mode`).
///
/// This is [`try_set_mandatory_label_at`] with [`MandatoryLevel::Low`]; its
/// behaviour is unchanged for every existing caller.
///
/// # Errors
///
/// Returns `NonoError::LabelApplyFailed` if the SDDL cannot be parsed, the
/// SACL cannot be extracted, or `SetNamedSecurityInfoW` returns non-zero.
pub fn try_set_mandatory_label(path: &Path, mask: u32) -> Result<()> {
    try_set_mandatory_label_at(path, MandatoryLevel::Low, mask)
}

/// Applies (or replaces) a `SYSTEM_MANDATORY_LABEL_ACE` at the integrity
/// `level` on `path`, with the ACE `Mask` field set to `mask`.
///
/// Setting a label REPLACES the object's existing label ACE:
/// `LABEL_SECURITY_INFORMATION` writes the whole label part of the SACL, so a
/// Low label already present is gone afterwards, not kept beside the new one.
/// A label at [`MandatoryLevel::Medium`] with
/// `SYSTEM_MANDATORY_LABEL_NO_WRITE_UP` is the explicit form of the implicit
/// label every unlabelled object has; writing it removes any lower label.
///
/// The caller needs `WRITE_OWNER` on `path` (not implicit for an owner) and
/// an integrity level at or above `level`: the kernel refuses to set a label
/// above the caller's own integrity level.
///
/// Uses `SetNamedSecurityInfoW(SE_FILE_OBJECT, LABEL_SECURITY_INFORMATION, ..)`.
/// Fail-closed: any non-zero return from the FFI surfaces as
/// `NonoError::LabelApplyFailed`, whose hint names the level and the mask.
///
/// The SACL passed to `SetNamedSecurityInfoW` is constructed in-process via
/// `ConvertStringSecurityDescriptorToSecurityDescriptorW` using an SDDL string
/// of the form `"S:(ML;;{mask_hex};;;{alias})"`, where the alias comes from
/// `level` (`LW` or `ME`). This avoids hand-rolling a
/// `SYSTEM_MANDATORY_LABEL_ACE` byte layout.
///
/// # Errors
///
/// Returns `NonoError::LabelApplyFailed` if the SDDL cannot be parsed, the
/// SACL cannot be extracted, or `SetNamedSecurityInfoW` returns non-zero.
pub fn try_set_mandatory_label_at(path: &Path, level: MandatoryLevel, mask: u32) -> Result<()> {
    use windows_sys::Win32::Foundation::{
        ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_INVALID_FUNCTION, ERROR_NOT_SUPPORTED,
    };

    let wide_path: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    // Build SDDL: "S:(ML;;<mask-in-hex>;;;<alias>)" — mandatory-label ACE at
    // `level`. SDDL is ASCII-only, so encode_utf16 produces the correct wide
    // form.
    let alias = mandatory_level_sddl_alias(level);
    let sddl = format!("S:(ML;;0x{mask:X};;;{alias})");
    let wide_sddl: Vec<u16> = sddl.encode_utf16().chain(std::iter::once(0)).collect();

    let mut security_descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
    let ok = unsafe {
        // SAFETY: `wide_sddl` is a valid nul-terminated UTF-16 buffer; the
        // output pointer is a valid mutable out-pointer for the duration of
        // the call. On success, the returned SD must be freed with LocalFree
        // (handled by the OwnedSecurityDescriptor guard below).
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            wide_sddl.as_ptr(),
            SDDL_REVISION_1,
            &mut security_descriptor,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        let hresult = unsafe {
            // SAFETY: GetLastError has no preconditions.
            windows_sys::Win32::Foundation::GetLastError()
        };
        return Err(NonoError::LabelApplyFailed {
            path: path.to_path_buf(),
            hresult,
            hint: format!(
                "Failed to construct mandatory-label SDDL (level={level:?}, mask=0x{mask:X})"
            ),
        });
    }
    let _sd_guard = OwnedSecurityDescriptor(security_descriptor);

    // Extract the SACL from the security descriptor.
    let mut sacl: *mut ACL = std::ptr::null_mut();
    let mut sacl_present: i32 = 0;
    let mut sacl_defaulted: i32 = 0;
    let ok = unsafe {
        // SAFETY: `security_descriptor` is a valid SD returned by the
        // conversion above; the output pointers are valid out-pointers.
        GetSecurityDescriptorSacl(
            security_descriptor,
            &mut sacl_present,
            &mut sacl,
            &mut sacl_defaulted,
        )
    };
    if ok == 0 || sacl_present == 0 || sacl.is_null() {
        let hresult = unsafe {
            // SAFETY: GetLastError has no preconditions.
            windows_sys::Win32::Foundation::GetLastError()
        };
        return Err(NonoError::LabelApplyFailed {
            path: path.to_path_buf(),
            hresult,
            hint: format!(
                "Failed to extract SACL from constructed mandatory-label SD (level={level:?}, mask=0x{mask:X})"
            ),
        });
    }

    let status = unsafe {
        // SAFETY: `wide_path` is a valid nul-terminated UTF-16 buffer; `sacl`
        // points into `security_descriptor` which lives as long as `_sd_guard`.
        // SetNamedSecurityInfoW in windows-sys 0.59 signature:
        //   fn SetNamedSecurityInfoW(
        //     pobjectname: PCWSTR, objecttype: SE_OBJECT_TYPE,
        //     securityinfo: OBJECT_SECURITY_INFORMATION,
        //     psidowner: PSID, psidgroup: PSID,
        //     pdacl: *const ACL, psacl: *const ACL
        //   ) -> WIN32_ERROR
        SetNamedSecurityInfoW(
            wide_path.as_ptr(),
            SE_FILE_OBJECT,
            LABEL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null(),
            sacl,
        )
    };

    if status == 0 {
        return Ok(());
    }

    // Fail-closed: map common Win32 error codes to actionable hints.
    let hint = match status {
        x if x == ERROR_ACCESS_DENIED
            || x == ERROR_INVALID_FUNCTION
            || x == ERROR_NOT_SUPPORTED =>
        {
            // v2 ownership-conditional dispatch (260522-wn0):
            // SetNamedSecurityInfoW(LABEL_*) ran under the UAC-filtered token
            // and the kernel rejected it. When the path is user-owned, the
            // dominant cause is missing WRITE_OWNER on the inherited DACL
            // (e.g. default `C:\` ACL grants `Authenticated Users: Modify`
            // = mask 0x1301BF — WRITE_OWNER bit 0x00080000 absent). Emit a
            // directive hint pointing the user at `%USERPROFILE%\nono-poc`
            // / `%TEMP%\nono-poc`. When the path is NOT user-owned (system
            // path, or genuinely unowned), keep the catch-all hint — those
            // failures have different root causes (EDR, ReFS, network shares).
            // If the ownership query itself fails, fall through to the
            // catch-all: propagating the ownership-query error here would
            // mask the actual apply-failure status code.
            // Delegates to path_has_write_owner (the single source of truth
            // for the WRITE_OWNER predicate — Plan 71-03 Task 2).
            match path_has_write_owner(path) {
                Ok(true) => format!(
                    "The current user lacks WRITE_OWNER (0x00080000) on this path. \
                     Mandatory integrity labels require WRITE_OWNER, which is NOT implicit for path owners. \
                     User-created subdirectories of a drive root (e.g. C:\\poc\\) inherit the default C:\\ ACL, \
                     which grants only `Authenticated Users: Modify` — WRITE_OWNER is missing. \
                     Recommended: run nono from a working directory under your user profile \
                     (e.g. %USERPROFILE%\\nono-poc or %TEMP%\\nono-poc). \
                     Local override: grant FullControl on the current path via \
                     `icacls {} /grant <user>:(OI)(CI)F` (this widens the DACL beyond \
                     default inheritance — explicit user choice, not a default).",
                    path.display(),
                ),
                Ok(false) | Err(_) => {
                    "Ensure the target file is writable by the current user and is on NTFS (not ReFS or a network share).".to_string()
                }
            }
        }
        x if x == ERROR_FILE_NOT_FOUND => {
            "Target path does not exist. Single-file Write / ReadWrite grants must name an existing file; use a directory-scope grant for file creation.".to_string()
        }
        other => {
            format!("Unexpected Win32 error while applying mandatory label (raw=0x{other:08X}); see support triage docs.")
        }
    };
    Err(NonoError::LabelApplyFailed {
        path: path.to_path_buf(),
        hresult: status,
        hint: format!("{hint} (level={level:?}, mask=0x{mask:X})"),
    })
}

/// Returns `Ok(true)` if the current process user can successfully relabel
/// `path` with a mandatory integrity label — i.e., the user holds `WRITE_OWNER`
/// (0x00080000) on the path. Returns `Ok(false)` if the user lacks this right.
/// Propagates any security-descriptor query error as `Err` (fail-closed).
///
/// # Purpose
///
/// This is the R-B3 pre-launch predicate: the CLI's pre-launch gate uses this
/// to refuse a non-relabelable workspace **before** spawn, emitting a named
/// diagnostic instead of letting `SetNamedSecurityInfoW(LABEL_*)` fail
/// opaquely inside the launch sequence (D-08). A returned `Ok(false)` means
/// the mandatory-label relabel will fail with `ERROR_ACCESS_DENIED`.
///
/// `WRITE_OWNER` is NOT implicitly granted to the path's NTFS owner — it must
/// appear as an explicit or inherited ACE in the DACL. User-profile-subtree
/// paths (`%USERPROFILE%\*`, `%TEMP%\*`) carry it; drive-root user directories
/// (e.g. `C:\poc\*`) often do not (they inherit only
/// `Authenticated Users: Modify` = mask 0x1301BF, missing 0x00080000).
///
/// # Implementation note
///
/// The effective-rights approach (`GetEffectiveRightsFromAclW`) was explicitly
/// dropped (debug session 260522-wn0) because it walks the **full** (unfiltered)
/// token's group memberships, yielding false positives for local admins under
/// the UAC-filtered token that `SetNamedSecurityInfoW(LABEL_*)` actually runs
/// under. This helper uses NTFS owner-SID equality (via
/// [`path_is_owned_by_current_user`]) as the proxy for WRITE_OWNER on standard
/// (non-admin) accounts — the same proxy the apply-time error branch already
/// uses. This is the single source of truth that [`try_set_mandatory_label`]
/// now delegates to.
///
/// # Errors
///
/// * [`NonoError::LabelApplyFailed`] if any security-descriptor or token query
///   fails. Never silently returns `Ok(true)` on error (fail-closed).
#[must_use = "the WRITE_OWNER predicate result must be acted upon"]
pub fn path_has_write_owner(path: &Path) -> Result<bool> {
    // Delegate to the established owner-SID-equality proxy. This is the same
    // mechanism the try_set_mandatory_label ERROR_ACCESS_DENIED branch uses
    // (debug 260522-wn0 v2). On standard user accounts, WRITE_OWNER is present
    // iff the user is the NTFS owner. Fail-closed: Err propagates.
    path_is_owned_by_current_user(path)
}

/// Resolve the machine-wide `ProgramData` directory from the OS, **not** from
/// the process environment.
///
/// # Why this exists
///
/// `%PROGRAMDATA%` is an ordinary environment variable: any process can set it
/// to any path before spawning a child, so a value read from the environment is
/// attacker-controlled input, not a fact about the machine.
/// `SHGetKnownFolderPath(FOLDERID_ProgramData)` reads the registry-backed
/// known-folder table instead, which an unprivileged user cannot rewrite. A
/// caller that must be certain it is looking at the real machine-wide root
/// compares its candidate against this value.
///
/// `KF_FLAG_DEFAULT` (0) and a null `htoken` are deliberate: resolve for the
/// current user's context without forcing creation of the folder.
///
/// # Errors
///
/// * [`NonoError::LabelApplyFailed`] if `SHGetKnownFolderPath` fails or returns
///   a null/empty path. Never falls back to an environment value — the whole
///   point is to avoid one (fail-closed).
#[must_use = "the resolved known-folder path must be acted upon"]
pub fn known_folder_program_data() -> Result<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::System::Com::CoTaskMemFree;
    use windows_sys::Win32::UI::Shell::{FOLDERID_ProgramData, SHGetKnownFolderPath};

    let mut raw: windows_sys::core::PWSTR = std::ptr::null_mut();
    let hr = unsafe {
        // SAFETY: `FOLDERID_ProgramData` is a 'static GUID constant; `raw` is a
        // valid out-pointer to live local storage. A null `htoken` means "the
        // current user". The callee allocates with CoTaskMemAlloc and we free
        // with CoTaskMemFree below on every exit path.
        SHGetKnownFolderPath(
            &FOLDERID_ProgramData,
            0, // KF_FLAG_DEFAULT — resolve only, do not create
            std::ptr::null_mut(),
            &mut raw,
        )
    };

    // Free the COM allocation on every path, including the error paths.
    struct OwnedCoTaskMem(windows_sys::core::PWSTR);
    impl Drop for OwnedCoTaskMem {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    // SAFETY: `self.0` was allocated by SHGetKnownFolderPath via
                    // CoTaskMemAlloc and is freed exactly once here.
                    CoTaskMemFree(self.0.cast());
                }
            }
        }
    }
    let guard = OwnedCoTaskMem(raw);

    if hr < 0 || guard.0.is_null() {
        return Err(NonoError::LabelApplyFailed {
            path: PathBuf::new(),
            hresult: hr as u32,
            hint: format!(
                "SHGetKnownFolderPath(FOLDERID_ProgramData) failed with HRESULT 0x{:08X} — \
                 refusing to fall back to the %PROGRAMDATA% environment variable, which is \
                 attacker-controlled",
                hr as u32
            ),
        });
    }

    // SAFETY: `guard.0` is a non-null, nul-terminated UTF-16 string owned by the
    // guard for the duration of this borrow.
    let len = unsafe {
        let mut n = 0usize;
        while *guard.0.add(n) != 0 {
            n += 1;
        }
        n
    };
    // SAFETY: `len` is the exact element count before the nul terminator.
    let wide = unsafe { std::slice::from_raw_parts(guard.0, len) };
    let resolved = PathBuf::from(std::ffi::OsString::from_wide(wide));

    if resolved.as_os_str().is_empty() {
        return Err(NonoError::LabelApplyFailed {
            path: PathBuf::new(),
            hresult: 0,
            hint: "SHGetKnownFolderPath(FOLDERID_ProgramData) returned an empty path".to_string(),
        });
    }
    Ok(resolved)
}

/// Returns `Ok(true)` if `path`'s NTFS owner SID equals the current process
/// user SID; `Ok(false)` otherwise. Returns `Err(NonoError::LabelApplyFailed)`
/// if the owner cannot be read or the current-user token cannot be queried.
///
/// # Scope limit — read this before reusing it
///
/// This answers "does the current token's USER SID equal the owner SID", which
/// is a sound `WRITE_OWNER` proxy **on standard, non-elevated accounts** — its
/// original and intended use. It is NOT a general "did a user create this"
/// test: under elevation the default owner of newly created objects is
/// `BUILTIN\Administrators`, not the user SID, so a directory the operator just
/// created reads as *not* current-user-owned. Callers asking "is this path a
/// user-controlled redirection?" cannot use this alone; see
/// [`known_folder_program_data`].
///
/// # Why
///
/// `SetNamedSecurityInfoW(LABEL_SECURITY_INFORMATION)` requires `WRITE_OWNER`
/// on the target. Unprivileged users do not hold `WRITE_OWNER` on system paths
/// like `C:\Windows`, so attempting to label them fails with
/// `ERROR_ACCESS_DENIED` (HRESULT 0x5). The Low-IL integrity model is
/// subtractive — system paths are Medium-IL by default and are already
/// readable by Low-IL subjects through existing OS ACLs, so labeling them
/// was never necessary. This helper lets the label guard skip paths the
/// current user does not own without suppressing fatal errors from the
/// ownership query itself (fail-closed: `Err` propagates).
///
/// # Errors
///
/// * `NonoError::LabelApplyFailed` if `GetNamedSecurityInfoW`,
///   `OpenProcessToken`, `GetTokenInformation`, or the owner-SID extraction
///   fails.
pub fn path_is_owned_by_current_user(path: &Path) -> Result<bool> {
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, HANDLE};
    use windows_sys::Win32::Security::{
        EqualSid, GetTokenInformation, TokenUser, OWNER_SECURITY_INFORMATION, PSID, TOKEN_QUERY,
        TOKEN_USER,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    let wide_path: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    // 1. Read the NTFS owner SID for the path.
    let mut owner_sid: PSID = std::ptr::null_mut();
    let mut security_descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
    let status = unsafe {
        // SAFETY: `wide_path` is a valid nul-terminated UTF-16 buffer; the
        // two out-pointers refer to live local storage for the duration of
        // the call. On success the SD is heap-allocated by the kernel and
        // must be freed with LocalFree (handled by `_sd_guard` below).
        GetNamedSecurityInfoW(
            wide_path.as_ptr(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION,
            &mut owner_sid,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut security_descriptor,
        )
    };
    if status != 0 {
        return Err(NonoError::LabelApplyFailed {
            path: path.to_path_buf(),
            hresult: status,
            hint: format!(
                "GetNamedSecurityInfoW(OWNER_SECURITY_INFORMATION) returned 0x{status:08X} while \
                 reading owner SID for {}",
                path.display()
            ),
        });
    }
    let _sd_guard = OwnedSecurityDescriptor(security_descriptor);
    if owner_sid.is_null() {
        return Err(NonoError::LabelApplyFailed {
            path: path.to_path_buf(),
            hresult: 0,
            hint: format!(
                "GetNamedSecurityInfoW returned a null owner SID for {}",
                path.display()
            ),
        });
    }

    // 2. Open the current process token (read-only) to query TokenUser.
    let mut token: HANDLE = std::ptr::null_mut();
    let ok = unsafe {
        // SAFETY: `GetCurrentProcess()` returns a pseudo-handle valid for
        // the lifetime of this process; `&mut token` is a valid out-pointer.
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)
    };
    if ok == 0 {
        let hresult = unsafe {
            // SAFETY: GetLastError has no preconditions.
            GetLastError()
        };
        return Err(NonoError::LabelApplyFailed {
            path: path.to_path_buf(),
            hresult,
            hint: format!(
                "OpenProcessToken(TOKEN_QUERY) failed (GetLastError=0x{hresult:08X}) while \
                 resolving current-user SID for ownership check on {}",
                path.display()
            ),
        });
    }
    // SAFETY guard: close the token handle on every exit path.
    struct OwnedTokenHandle(HANDLE);
    impl Drop for OwnedTokenHandle {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    // SAFETY: `self.0` was returned by `OpenProcessToken`
                    // above and has not been closed yet.
                    let _ = CloseHandle(self.0);
                }
            }
        }
    }
    let _token_guard = OwnedTokenHandle(token);

    // 3. Probe TokenUser buffer size (first call returns
    //    ERROR_INSUFFICIENT_BUFFER and fills `required`).
    let mut required: u32 = 0;
    let _ = unsafe {
        // SAFETY: `token` is a valid token handle; passing null + 0 is the
        // documented pattern to ask Windows for the required buffer size.
        GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut required)
    };
    if required == 0 {
        let hresult = unsafe {
            // SAFETY: GetLastError has no preconditions.
            GetLastError()
        };
        return Err(NonoError::LabelApplyFailed {
            path: path.to_path_buf(),
            hresult,
            hint: format!(
                "GetTokenInformation(TokenUser) size probe returned 0 \
                 (GetLastError=0x{hresult:08X}) for ownership check on {}",
                path.display()
            ),
        });
    }

    // 4. Allocate buffer and fetch TOKEN_USER.
    let mut buffer: Vec<u8> = vec![0u8; required as usize];
    let mut actual: u32 = required;
    let ok = unsafe {
        // SAFETY: `token` is a valid token handle; `buffer` has `required`
        // bytes of live storage; `&mut actual` is a valid out-pointer.
        GetTokenInformation(
            token,
            TokenUser,
            buffer.as_mut_ptr().cast(),
            required,
            &mut actual,
        )
    };
    if ok == 0 {
        let hresult = unsafe {
            // SAFETY: GetLastError has no preconditions.
            GetLastError()
        };
        return Err(NonoError::LabelApplyFailed {
            path: path.to_path_buf(),
            hresult,
            hint: format!(
                "GetTokenInformation(TokenUser) failed (GetLastError=0x{hresult:08X}) while \
                 resolving current-user SID for ownership check on {}",
                path.display()
            ),
        });
    }

    // 5. Extract the current-user SID from the filled TOKEN_USER and compare
    //    it to the path's owner SID via EqualSid.
    //
    // Buffer layout: TOKEN_USER { User: SID_AND_ATTRIBUTES { Sid: PSID, .. }, .. }.
    // The PSID points INTO the same buffer allocation (it is not a separate
    // heap allocation), so the comparison is safe as long as `buffer` outlives
    // the EqualSid call — which it does (it lives to end of function).
    let token_user = unsafe {
        // SAFETY: GetTokenInformation succeeded above, so the first
        // `required` bytes of `buffer` hold a valid TOKEN_USER.
        &*(buffer.as_ptr() as *const TOKEN_USER)
    };
    let user_sid: PSID = token_user.User.Sid;
    if user_sid.is_null() {
        return Err(NonoError::LabelApplyFailed {
            path: path.to_path_buf(),
            hresult: 0,
            hint: format!(
                "GetTokenInformation(TokenUser) returned a null Sid pointer for ownership check \
                 on {}",
                path.display()
            ),
        });
    }

    let equal = unsafe {
        // SAFETY: both `user_sid` (into `buffer`) and `owner_sid` (into the
        // security descriptor owned by `_sd_guard`) are valid for the
        // duration of this call. EqualSid is a leaf-safe Win32 call that
        // does not retain the pointers.
        EqualSid(user_sid, owner_sid)
    };
    Ok(equal != 0)
}

/// Access-rights mask granted to the per-session SID by
/// [`grant_sid_write_on_path`] on a *writable* grant path. `FILE_GENERIC_WRITE`
/// (create/append/write/write-attrs) plus `DELETE` (rename/replace), plus
/// `FILE_GENERIC_READ | FILE_EXECUTE` so the SID can also READ and, for
/// directories, TRAVERSE (`FILE_EXECUTE` == `FILE_TRAVERSE`) the path.
/// Deliberately NOT `FILE_ALL_ACCESS`/FullControl (no `WRITE_DAC`/`WRITE_OWNER`).
///
/// # Why read + traverse, not write-only
///
/// On the `WriteRestricted` arm the child runs as the USER's token, which
/// already holds read+traverse on these user-owned paths, so the synthetic
/// restricting SID only needed WRITE (the restricting second-check gates
/// WRITE-class access only; the extra read/execute ACEs are inert there).
///
/// On the Phase-62 AppContainer arm the child runs as a DIFFERENT principal
/// (the per-run package SID), which has NO inherent access to user-profile
/// dirs. A process cannot even set a current directory it cannot TRAVERSE, so
/// an AppContainer child spawned with cwd inside a granted writable dir failed
/// `CreateProcessW` with `ERROR_FILE_NOT_FOUND` until the package SID was also
/// granted `FILE_EXECUTE`/`FILE_TRAVERSE` (+ read). See debug
/// `wfp-write-restricted-0142` (UAT follow-up). Read-only grant paths the child
/// must read are a separate, larger concern (the AppContainer read-grant model)
/// tracked for follow-up; this mask only covers the already-writable paths.
///
/// `FILE_GENERIC_READ` = 0x00120089, `FILE_GENERIC_WRITE` = 0x00120116,
/// `FILE_EXECUTE` = 0x001200A0, `DELETE` = 0x00010000 → 0x001301BF.
const SESSION_SID_WRITE_MASK: u32 = {
    use windows_sys::Win32::Storage::FileSystem::{
        DELETE, FILE_EXECUTE, FILE_GENERIC_READ, FILE_GENERIC_WRITE,
    };
    FILE_GENERIC_READ | FILE_GENERIC_WRITE | FILE_EXECUTE | DELETE
};

/// Read-only access-rights mask granted to the per-run package SID by
/// [`grant_sid_read_on_path`] on a specific single file (e.g. the supervisor
/// capability-pipe rendezvous JSON).
///
/// `FILE_GENERIC_READ` = 0x00120089 (`STANDARD_RIGHTS_READ` | `FILE_READ_DATA` |
/// `FILE_READ_ATTRIBUTES` | `FILE_READ_EA` | `SYNCHRONIZE`).
///
/// Deliberately narrow: NO write bits (`FILE_GENERIC_WRITE`), NO execute bits
/// (`FILE_EXECUTE`), NO delete bits (`DELETE`), NO full-control bits
/// (`WRITE_DAC`, `WRITE_OWNER`). The package SID needs ONLY to read the
/// rendezvous file content — granting anything beyond read would widen the
/// trust boundary unnecessarily.
///
/// This constant is intentionally a `const` (not a lazy cell) computed from
/// the `windows_sys` literal so the compiler can constant-fold it.
///
/// `FILE_GENERIC_READ` = 0x00120089.
const PACKAGE_SID_READ_MASK: u32 = {
    use windows_sys::Win32::Storage::FileSystem::FILE_GENERIC_READ;
    FILE_GENERIC_READ
};

/// Read-attributes-only access-rights mask granted to the per-run package SID
/// by [`grant_sid_read_attributes_on_path`] on each ancestor directory of the
/// confined target's resolution chain.
///
/// `FILE_READ_ATTRIBUTES` (0x80) is the MINIMAL grant for Node-ESM
/// `realpathSync`/`lstat` ancestor walks under AppContainer (CPLT-01): it
/// allows reading metadata (name, size, timestamps) on a directory object
/// WITHOUT granting read-data (`FILE_READ_DATA` = 0x01), extended-attributes
/// (`FILE_READ_EA` = 0x08), or any synchronization or control rights.
///
/// The mask is deliberately NARROWER than [`PACKAGE_SID_READ_MASK`]
/// (`FILE_GENERIC_READ` = 0x00120089) and [`PACKAGE_SID_TRAVERSE_MASK`]
/// (0x21). The Node-ESM `lstat` call requires only `FILE_READ_ATTRIBUTES` on
/// each path-chain ancestor — not the ability to read or list directory
/// contents. Per D-09 of Phase 77, the admin grant on system ancestors (`C:\`,
/// `C:\Users`) uses the well-known `ALL APPLICATION PACKAGES` SID
/// (`S-1-15-2-1`), while the runtime grant on user-owned ancestors uses the
/// per-run package SID.
///
/// `FILE_READ_ATTRIBUTES` = 0x00000080.
const PACKAGE_SID_READ_ATTRS_MASK: u32 = {
    use windows_sys::Win32::Storage::FileSystem::FILE_READ_ATTRIBUTES;
    FILE_READ_ATTRIBUTES
};

/// Traverse-only access-rights mask granted to the per-run package SID by
/// [`grant_sid_traverse_on_path`] on a cwd ANCESTOR directory.
///
/// `FILE_TRAVERSE` (== `FILE_EXECUTE` for directories, 0x20) is the pass-through
/// right that lets a principal step THROUGH a directory to reach a descendant —
/// WITHOUT being able to read or enumerate the directory's contents.
/// `FILE_LIST_DIRECTORY` (== `FILE_READ_DATA`, 0x1) is paired so the kernel can
/// also `stat` the directory entry while resolving the cwd path (some path-
/// resolution code paths request read-attributes on each component). This is
/// deliberately NARROW: it is NOT `FILE_GENERIC_READ` (no `FILE_READ_EA`, no
/// `READ_CONTROL` beyond what is needed) and NOT any write-class right — an
/// ancestor grant must never let the confined child write into, or enumerate,
/// the user's profile-chain directories.
///
/// # Why a separate, narrower mask than [`SESSION_SID_WRITE_MASK`]
///
/// The cwd LEAF itself is already granted read+write+traverse by the writable-
/// grant path ([`SESSION_SID_WRITE_MASK`], 0x1301BF). The cwd ANCESTORS
/// (e.g. `C:\Users\<user>`) are NOT grant-set paths — the AppContainer child
/// (a different principal than the user) merely needs to TRAVERSE them to set
/// its current directory deep inside the profile. Granting them only traverse
/// (no read/list/write) keeps the ancestor exposure minimal (threat T-62-33,
/// accept-minimal).
///
/// `FILE_TRAVERSE` = 0x00000020, `FILE_LIST_DIRECTORY` = 0x00000001 → 0x21.
const PACKAGE_SID_TRAVERSE_MASK: u32 = {
    use windows_sys::Win32::Storage::FileSystem::{FILE_LIST_DIRECTORY, FILE_TRAVERSE};
    FILE_TRAVERSE | FILE_LIST_DIRECTORY
};

/// RAII wrapper around an ACL allocated by `SetEntriesInAclW`. The new ACL is
/// heap-allocated by the OS and must be released with `LocalFree`.
struct OwnedAcl(*mut ACL);

impl Drop for OwnedAcl {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                // SAFETY: The ACL was allocated by SetEntriesInAclW and must be
                // released with LocalFree per the Win32 contract.
                let _ = LocalFree(self.0 as _);
            }
        }
    }
}

/// RAII wrapper around a `PSID` allocated by `ConvertStringSidToSidW`, freed via
/// `LocalFree`.
struct OwnedSid(windows_sys::Win32::Security::PSID);

impl Drop for OwnedSid {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                // SAFETY: The SID was allocated by ConvertStringSidToSidW and
                // must be released with LocalFree per the Win32 contract.
                let _ = LocalFree(self.0 as _);
            }
        }
    }
}

/// Parses an SDDL SID string (e.g. `"S-1-5-117-..."`) into an owned `PSID`.
///
/// Fail-closed: returns `NonoError::DaclApplyFailed` if `ConvertStringSidToSidW`
/// rejects the string. The returned `OwnedSid` frees the allocation on Drop.
#[cfg(target_os = "windows")]
fn parse_sid(path: &Path, sid: &str) -> Result<OwnedSid> {
    use windows_sys::Win32::Security::Authorization::ConvertStringSidToSidW;
    use windows_sys::Win32::Security::PSID;

    let wide_sid: Vec<u16> = sid.encode_utf16().chain(std::iter::once(0)).collect();
    let mut psid: PSID = std::ptr::null_mut();
    let ok = unsafe {
        // SAFETY: `wide_sid` is a valid nul-terminated UTF-16 buffer; `psid`
        // is a valid out-pointer. On success the callee allocates a SID that
        // must be freed with LocalFree (handled by OwnedSid's Drop).
        ConvertStringSidToSidW(wide_sid.as_ptr(), &mut psid)
    };
    if ok == 0 || psid.is_null() {
        let hresult = unsafe {
            // SAFETY: GetLastError has no preconditions.
            GetLastError()
        };
        return Err(NonoError::DaclApplyFailed {
            path: path.to_path_buf(),
            hresult,
            hint: format!(
                "ConvertStringSidToSidW could not parse session SID string {sid:?} \
                 (GetLastError=0x{hresult:08X})"
            ),
        });
    }
    Ok(OwnedSid(psid))
}

/// Builds a single `EXPLICIT_ACCESS_W` entry targeting `psid` for the given
/// access mask, access mode + inheritance.
///
/// The returned struct borrows `psid` (TrusteeForm = `TRUSTEE_IS_SID` stores the
/// SID pointer in `ptstrName`); callers MUST keep the backing `OwnedSid` alive
/// for the duration of any `SetEntriesInAclW` call that consumes this entry.
///
/// `access_mask` is the rights set granted/revoked: [`SESSION_SID_WRITE_MASK`]
/// for writable grants, [`PACKAGE_SID_TRAVERSE_MASK`] for ancestor-traverse
/// grants. For `REVOKE_ACCESS` the mask is ignored (the trustee match drives
/// removal of ALL the SID's ACEs).
#[cfg(target_os = "windows")]
fn build_explicit_access(
    psid: windows_sys::Win32::Security::PSID,
    access_mask: u32,
    access_mode: windows_sys::Win32::Security::Authorization::ACCESS_MODE,
    inheritance: u32,
) -> windows_sys::Win32::Security::Authorization::EXPLICIT_ACCESS_W {
    use windows_sys::Win32::Security::Authorization::{
        EXPLICIT_ACCESS_W, NO_MULTIPLE_TRUSTEE, TRUSTEE_IS_SID, TRUSTEE_IS_UNKNOWN, TRUSTEE_W,
    };

    EXPLICIT_ACCESS_W {
        grfAccessPermissions: access_mask,
        grfAccessMode: access_mode,
        grfInheritance: inheritance,
        Trustee: TRUSTEE_W {
            pMultipleTrustee: std::ptr::null_mut(),
            MultipleTrusteeOperation: NO_MULTIPLE_TRUSTEE,
            TrusteeForm: TRUSTEE_IS_SID,
            TrusteeType: TRUSTEE_IS_UNKNOWN,
            // For TRUSTEE_IS_SID, ptstrName holds the PSID cast to PWSTR.
            ptstrName: psid as *mut u16,
        },
    }
}

/// Reads the current DACL on `path`, merges `entry` onto it via
/// `SetEntriesInAclW`, and writes the result back with
/// `SetNamedSecurityInfoW(DACL_SECURITY_INFORMATION, ..)` WITHOUT the
/// `PROTECTED_DACL_SECURITY_INFORMATION` flag (so inherited ACEs are preserved).
///
/// Shared core for [`grant_sid_write_on_path`] (SET_ACCESS) and
/// [`revoke_sid_on_path`] (REVOKE_ACCESS). Fail-closed at every step.
#[cfg(target_os = "windows")]
fn edit_dacl_for_sid(
    path: &Path,
    sid: &str,
    access_mask: u32,
    access_mode: windows_sys::Win32::Security::Authorization::ACCESS_MODE,
    inheritance: u32,
) -> Result<()> {
    use windows_sys::Win32::Security::{ACL, DACL_SECURITY_INFORMATION};

    let owned_sid = parse_sid(path, sid)?;

    let wide_path: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    // 1. Read the current DACL (preserve it — we MERGE onto it, never replace).
    let mut old_dacl: *mut ACL = std::ptr::null_mut();
    let mut security_descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
    let status = unsafe {
        // SAFETY: `wide_path` is a valid nul-terminated UTF-16 buffer; the two
        // out-pointers refer to live local storage. On success the SD is
        // heap-allocated and freed via OwnedSecurityDescriptor's Drop. `old_dacl`
        // points INTO that SD, so it stays valid until `_sd_guard` drops.
        GetNamedSecurityInfoW(
            wide_path.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut old_dacl,
            std::ptr::null_mut(),
            &mut security_descriptor,
        )
    };
    if status != 0 {
        return Err(NonoError::DaclApplyFailed {
            path: path.to_path_buf(),
            hresult: status,
            hint: format!(
                "GetNamedSecurityInfoW(DACL_SECURITY_INFORMATION) returned 0x{status:08X} while \
                 reading the current DACL for {}",
                path.display()
            ),
        });
    }
    let _sd_guard = OwnedSecurityDescriptor(security_descriptor);

    // 2. Merge one explicit-access entry onto the existing DACL.
    let entry = build_explicit_access(owned_sid.0, access_mask, access_mode, inheritance);
    let mut new_dacl: *mut ACL = std::ptr::null_mut();
    let status = unsafe {
        // SAFETY: `&entry` is a valid single-element EXPLICIT_ACCESS_W array;
        // `owned_sid` (referenced by `entry.Trustee.ptstrName`) is alive for the
        // duration of this call. `old_dacl` is the SD-owned existing DACL (may be
        // null for a path with no DACL — SetEntriesInAclW accepts null). On
        // success `new_dacl` is heap-allocated and freed via OwnedAcl's Drop.
        windows_sys::Win32::Security::Authorization::SetEntriesInAclW(
            1,
            &entry,
            old_dacl,
            &mut new_dacl,
        )
    };
    if status != 0 {
        return Err(NonoError::DaclApplyFailed {
            path: path.to_path_buf(),
            hresult: status,
            hint: format!(
                "SetEntriesInAclW returned 0x{status:08X} while merging the session-SID ACE for {}",
                path.display()
            ),
        });
    }
    let _new_dacl_guard = OwnedAcl(new_dacl);

    // 3. Write the merged DACL back. No PROTECTED flag → inherited ACEs survive.
    let status = unsafe {
        // SAFETY: `wide_path` is a valid nul-terminated UTF-16 buffer; `new_dacl`
        // is the merged DACL owned by `_new_dacl_guard` and lives past this call.
        SetNamedSecurityInfoW(
            wide_path.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            new_dacl,
            std::ptr::null(),
        )
    };
    if status != 0 {
        return Err(NonoError::DaclApplyFailed {
            path: path.to_path_buf(),
            hresult: status,
            hint: format!(
                "SetNamedSecurityInfoW(DACL_SECURITY_INFORMATION) returned 0x{status:08X} while \
                 writing the merged DACL for {} (the current user needs WRITE_DAC, which path \
                 owners hold implicitly)",
                path.display()
            ),
        });
    }
    Ok(())
}

/// Adds an allow-ACE to the DACL of `path` granting the SDDL SID string `sid`
/// read + write + traverse rights ([`SESSION_SID_WRITE_MASK`] —
/// `FILE_GENERIC_READ | FILE_GENERIC_WRITE | FILE_EXECUTE | DELETE` = 0x1301BF,
/// deliberately NOT FullControl), PRESERVING the existing DACL (including
/// inherited ACEs). The read/traverse bits let a Phase-62 AppContainer child
/// (a different principal than the user) traverse and read its granted writable
/// paths — e.g. use a granted dir as its current directory; see
/// [`SESSION_SID_WRITE_MASK`].
///
/// # Why
///
/// On the Windows `WriteRestricted` token arm the Low-IL child token carries a
/// synthetic per-session restricting SID (`S-1-5-117-...` from
/// `generate_session_sid`). Under `WRITE_RESTRICTED`, every WRITE access check
/// runs twice — once against the token's normal SIDs and once against the
/// restricting-SID list — and BOTH must grant. The synthetic SID is on no
/// path's DACL, so the second check denies and all confined writes fail with
/// `Access is denied`. Adding the SID to the DACL of each granted *writable*
/// path closes that gap. Read-only grants need no DACL edit because
/// `WRITE_RESTRICTED` only double-checks WRITE-class access.
///
/// For directory grants pass `inheritable = true` so files the child CREATES
/// inherit the grant ((OI)(CI)). For single-file grants pass `false`.
///
/// This widens nothing in practice: the SID is synthetic and unique to the
/// current nono session, the path is already user-owned and already in the
/// granted capability set, and the ACE is always reverted via
/// [`revoke_sid_on_path`] when the session ends.
///
/// # Errors
///
/// Returns `NonoError::DaclApplyFailed` if the SID string cannot be parsed, the
/// current DACL cannot be read, the ACE cannot be merged, or the merged DACL
/// cannot be written back (fail-closed at every step).
#[cfg(target_os = "windows")]
pub fn grant_sid_write_on_path(path: &Path, sid: &str, inheritable: bool) -> Result<()> {
    use windows_sys::Win32::Security::Authorization::SET_ACCESS;
    use windows_sys::Win32::Security::{CONTAINER_INHERIT_ACE, NO_INHERITANCE, OBJECT_INHERIT_ACE};

    let inheritance = if inheritable {
        OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE
    } else {
        NO_INHERITANCE
    };
    edit_dacl_for_sid(path, sid, SESSION_SID_WRITE_MASK, SET_ACCESS, inheritance)
}

/// Adds an allow-ACE to the DACL of the directory `path` granting the SDDL SID
/// string `sid` TRAVERSE-ONLY rights ([`PACKAGE_SID_TRAVERSE_MASK`] —
/// `FILE_TRAVERSE | FILE_LIST_DIRECTORY` = 0x21), PRESERVING the existing DACL
/// (including inherited ACEs).
///
/// Traverse-only means PASS-THROUGH, NOT read/enumerate: the grantee can step
/// through this directory to reach a descendant (e.g. set a profile-deep current
/// directory) but cannot list its contents or read its files. There is NO write
/// or delete right.
///
/// # Why (Plan 62-13, debug `wfp-write-restricted-0142`)
///
/// On the Phase-62 AppContainer arm the confined child runs as the per-run
/// package SID (`S-1-15-2-*`) — a DIFFERENT principal than the user, with NO
/// inherent access to the user-profile directory chain. To set its current
/// directory to a profile-deep cwd (e.g. `%USERPROFILE%\.claude`) the child's
/// token must be able to TRAVERSE every ANCESTOR (`C:\Users\<user>`, ...). The
/// cwd LEAF is already granted read+write+traverse via [`grant_sid_write_on_path`]
/// (0x1301BF); this grants only the narrow traverse right on the USER-OWNED
/// ancestors. Non-user-owned ancestors (`C:\`, `C:\Users`) cannot be granted
/// (no `WRITE_DAC`) and are SKIPPED by the caller; reaching the cwd through those
/// depends on the lowbox retaining bypass-traverse (`SeChangeNotifyPrivilege`).
///
/// The grant is always reverted via [`revoke_sid_on_path`] when the session ends.
/// Pass `inheritable = false` — an ancestor-traverse grant must NOT propagate the
/// traverse right onto the ancestor's other children (it is scoped to THIS
/// directory object only, just enough to pass through it).
///
/// # Errors
///
/// Returns `NonoError::DaclApplyFailed` if the SID string cannot be parsed, the
/// current DACL cannot be read, the ACE cannot be merged, or the merged DACL
/// cannot be written back (fail-closed at every step).
#[cfg(target_os = "windows")]
pub fn grant_sid_traverse_on_path(path: &Path, sid: &str) -> Result<()> {
    use windows_sys::Win32::Security::Authorization::SET_ACCESS;
    use windows_sys::Win32::Security::NO_INHERITANCE;

    edit_dacl_for_sid(
        path,
        sid,
        PACKAGE_SID_TRAVERSE_MASK,
        SET_ACCESS,
        NO_INHERITANCE,
    )
}

/// Adds an allow-ACE to the DACL of `path` granting the SDDL SID string `sid`
/// READ-ONLY rights ([`PACKAGE_SID_READ_MASK`] — `FILE_GENERIC_READ` =
/// 0x00120089), PRESERVING the existing DACL (including inherited ACEs).
///
/// Use this to grant an AppContainer package SID read access on a specific
/// single file owned by the current user (e.g. the supervisor capability-pipe
/// rendezvous JSON at `%TEMP%\.nono-<nonce>.json`). Always pass
/// `NO_INHERITANCE` — a read-only grant on a single file must NOT propagate
/// to descendants.
///
/// # Why (debug `appcontainer-cap-pipe-unreachable`, FIX 1)
///
/// The AppContainer child runs as the per-run package SID (`S-1-15-2-*`), a
/// principal DISTINCT from the current user. The rendezvous file is created by
/// `write_pipe_rendezvous` with the user's default ACL (no package-SID ACE).
/// The child's `SupervisorSocket::connect` reads this file via
/// `std::fs::read_to_string`, which fails with `ERROR_ACCESS_DENIED` (os
/// error 5) because the package SID has no read right on the user-default ACL.
/// Granting the specific per-run package SID `FILE_GENERIC_READ` on the
/// rendezvous file — and revoking it on drop via [`revoke_sid_on_path`] — is
/// the minimal narrowly-scoped fix.
///
/// # Errors
///
/// Returns `NonoError::DaclApplyFailed` if the SID string cannot be parsed, the
/// current DACL cannot be read, the ACE cannot be merged, or the merged DACL
/// cannot be written back (fail-closed at every step).
#[cfg(target_os = "windows")]
pub fn grant_sid_read_on_path(path: &Path, sid: &str) -> Result<()> {
    use windows_sys::Win32::Security::Authorization::SET_ACCESS;
    use windows_sys::Win32::Security::NO_INHERITANCE;

    // NO_INHERITANCE: a single-file rendezvous read grant must NOT propagate
    // to any children (the file has no children; defensive belt-and-suspenders).
    edit_dacl_for_sid(path, sid, PACKAGE_SID_READ_MASK, SET_ACCESS, NO_INHERITANCE)
}

/// One allow-ACE for [`apply_protected_dacl`].
///
/// Phase 126.1 plan 08 (D-06): the agent-session record files need a DACL that
/// is built from scratch (never merged onto an inherited one) so that no
/// inherited principal can sneak write access in.
#[cfg(target_os = "windows")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProtectedAce {
    /// SDDL SID string (e.g. `"S-1-5-18"`).
    pub sid: String,
    /// Raw access mask (e.g. `FILE_GENERIC_READ`, or `0x1F01FF` for full).
    pub mask: u32,
    /// When true the ACE is container+object inheritable (directories only).
    pub inherit: bool,
}

/// `FILE_ALL_ACCESS` (0x1F01FF) — the full-control mask used for SYSTEM and
/// Administrators ACEs in [`ProtectedAce`] lists.
#[cfg(target_os = "windows")]
pub const PROTECTED_ACE_FULL_CONTROL: u32 = 0x001F_01FF;

/// `FILE_GENERIC_READ` (0x120089) — read-only mask for [`ProtectedAce`].
#[cfg(target_os = "windows")]
pub const PROTECTED_ACE_READ: u32 = PACKAGE_SID_READ_MASK;

/// SDDL SID string of the OWNER RIGHTS well-known SID (`S-1-3-4`, alias `OW`).
///
/// Supplying a [`ProtectedAce`] for it replaces the object owner's implicit
/// `READ_CONTROL | WRITE_DAC` with exactly the ACE's mask (126.1-SPIKE-ACL.md
/// A14: with an `OW` read-only ACE the owner can no longer re-apply the DACL).
/// Callers must therefore make every DACL change they need BEFORE adding it.
#[cfg(target_os = "windows")]
pub const OWNER_RIGHTS_SID: &str = "S-1-3-4";

/// Builds a fresh ACL holding exactly `entries` (allow ACEs). Shared by
/// [`apply_protected_dacl`] and [`create_dir_with_protected_dacl`].
#[cfg(target_os = "windows")]
fn build_protected_acl(path: &Path, entries: &[ProtectedAce], caller: &str) -> Result<OwnedAcl> {
    use windows_sys::Win32::Security::Authorization::{SetEntriesInAclW, SET_ACCESS};
    use windows_sys::Win32::Security::{CONTAINER_INHERIT_ACE, NO_INHERITANCE, OBJECT_INHERIT_ACE};

    if entries.is_empty() {
        return Err(NonoError::DaclApplyFailed {
            path: path.to_path_buf(),
            hresult: 0,
            hint: format!("{caller} refused an empty ACE list"),
        });
    }

    let mut sids = Vec::with_capacity(entries.len());
    for entry in entries {
        sids.push(parse_sid(path, &entry.sid)?);
    }
    let access: Vec<_> = entries
        .iter()
        .zip(sids.iter())
        .map(|(entry, sid)| {
            let inheritance = if entry.inherit {
                CONTAINER_INHERIT_ACE | OBJECT_INHERIT_ACE
            } else {
                NO_INHERITANCE
            };
            build_explicit_access(sid.0, entry.mask, SET_ACCESS, inheritance)
        })
        .collect();

    let count = u32::try_from(access.len()).map_err(|_| NonoError::DaclApplyFailed {
        path: path.to_path_buf(),
        hresult: 0,
        hint: "too many ACEs".to_string(),
    })?;

    let mut new_dacl: *mut ACL = std::ptr::null_mut();
    let status = unsafe {
        // SAFETY: `access` is a valid array of `count` EXPLICIT_ACCESS_W whose
        // trustee SID pointers are backed by `sids`, alive across this call.
        // The old-ACL argument is null so a fresh ACL is built. On success
        // `new_dacl` is OS-allocated and freed by OwnedAcl's Drop; the ACL
        // holds its own copies of the SIDs, so `sids` may be dropped after.
        SetEntriesInAclW(count, access.as_ptr(), std::ptr::null(), &mut new_dacl)
    };
    if status != 0 {
        return Err(NonoError::DaclApplyFailed {
            path: path.to_path_buf(),
            hresult: status,
            hint: format!(
                "SetEntriesInAclW returned 0x{status:08X} building a protected DACL for {}",
                path.display()
            ),
        });
    }
    Ok(OwnedAcl(new_dacl))
}

/// Replaces the DACL on `path` with a freshly built, PROTECTED DACL holding
/// exactly `entries` (allow ACEs). Inherited ACEs are NOT copied and future
/// parent changes do not propagate (`PROTECTED_DACL_SECURITY_INFORMATION`).
///
/// Unlike the merge-style helpers in this module this never reads the existing
/// DACL: the DACL afterwards is exactly the supplied list. The EFFECTIVE
/// rights are not: the object owner keeps its implicit `READ_CONTROL` and
/// `WRITE_DAC` unless the list contains an [`OWNER_RIGHTS_SID`] entry, which
/// replaces them with that entry's mask (spike A14).
///
/// # Errors
///
/// `NonoError::DaclApplyFailed` on an empty entry list (an empty protected
/// DACL would deny everyone and is almost certainly a bug), an unparsable SID,
/// or a Win32 failure. Fail-closed at every step.
#[cfg(target_os = "windows")]
pub fn apply_protected_dacl(path: &Path, entries: &[ProtectedAce]) -> Result<()> {
    use windows_sys::Win32::Security::{
        DACL_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION,
    };

    let new_dacl = build_protected_acl(path, entries, "apply_protected_dacl")?;

    let wide_path: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    let status = unsafe {
        // SAFETY: `wide_path` is a valid nul-terminated UTF-16 buffer and the
        // ACL is owned by `new_dacl` for the duration of the call.
        SetNamedSecurityInfoW(
            wide_path.as_ptr() as *mut u16,
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            new_dacl.0,
            std::ptr::null(),
        )
    };
    if status != 0 {
        return Err(NonoError::DaclApplyFailed {
            path: path.to_path_buf(),
            hresult: status,
            hint: format!(
                "SetNamedSecurityInfoW(DACL|PROTECTED) returned 0x{status:08X} for {}",
                path.display()
            ),
        });
    }
    Ok(())
}

/// Creates the directory `path` with a PROTECTED DACL holding exactly
/// `entries`, atomically: the security descriptor is passed to
/// `CreateDirectoryW`, so no inherited ACE exists at any instant. A path that
/// already exists is refused (never adopted).
///
/// The owner-implicit-rights caveat of [`apply_protected_dacl`] applies here
/// too: supply an [`OWNER_RIGHTS_SID`] entry to strip the owner's implicit
/// `WRITE_DAC`.
///
/// # Errors
///
/// `NonoError::DaclApplyFailed` on an empty entry list, an unparsable SID, an
/// existing path (`ERROR_ALREADY_EXISTS`), or any other Win32 failure.
#[cfg(target_os = "windows")]
pub fn create_dir_with_protected_dacl(path: &Path, entries: &[ProtectedAce]) -> Result<()> {
    use windows_sys::Win32::Foundation::ERROR_ALREADY_EXISTS;
    use windows_sys::Win32::Storage::FileSystem::CreateDirectoryW;

    const CALLER: &str = "create_dir_with_protected_dacl";
    with_protected_security_attributes(path, entries, CALLER, |sa| {
        let wide_path: Vec<u16> = path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let ok = unsafe {
            // SAFETY: `wide_path` is a valid nul-terminated UTF-16 buffer; `sa`,
            // the descriptor it points at and the ACL that descriptor references
            // are all alive for the duration of the call (owned by
            // `with_protected_security_attributes`).
            CreateDirectoryW(wide_path.as_ptr(), sa)
        };
        if ok == 0 {
            // SAFETY: GetLastError has no preconditions.
            let code = unsafe { GetLastError() };
            let what = if code == ERROR_ALREADY_EXISTS {
                "the path already exists (refusing to adopt it)"
            } else {
                "CreateDirectoryW failed"
            };
            return Err(protected_create_error(path, CALLER, code, what));
        }
        Ok(())
    })
}

/// Creates the FILE `path` with a PROTECTED DACL holding exactly `entries`,
/// atomically: the security descriptor is passed to `CreateFileW` with
/// `CREATE_NEW`, so no inherited ACE exists at any instant. A path that
/// already exists is refused (never adopted, never truncated). The returned
/// handle is opened with `access` and `FILE_SHARE_READ`.
///
/// Phase 126.1 plan 45 (R4-B-CR-01): receipt chain files are created through
/// this so no inherited sink ACE can reach a chain record.
///
/// The owner-implicit-rights caveat of [`apply_protected_dacl`] applies here
/// too: supply an [`OWNER_RIGHTS_SID`] entry to strip the owner's implicit
/// `WRITE_DAC`. The creating handle itself is granted `access` regardless of
/// the new DACL; the DACL governs every later open.
///
/// # Errors
///
/// `NonoError::DaclApplyFailed` on an empty entry list, an unparsable SID, an
/// existing path (`ERROR_FILE_EXISTS`, 80), or any other Win32 failure.
#[cfg(target_os = "windows")]
pub fn create_file_with_protected_dacl(
    path: &Path,
    entries: &[ProtectedAce],
    access: u32,
) -> Result<std::fs::File> {
    use std::os::windows::io::FromRawHandle;
    use windows_sys::Win32::Foundation::{
        ERROR_ALREADY_EXISTS, ERROR_FILE_EXISTS, INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ,
    };

    const CALLER: &str = "create_file_with_protected_dacl";
    with_protected_security_attributes(path, entries, CALLER, |sa| {
        let wide_path: Vec<u16> = path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let handle = unsafe {
            // SAFETY: `wide_path` is a valid nul-terminated UTF-16 buffer; `sa`,
            // the descriptor it points at and the ACL that descriptor references
            // are all alive for the duration of the call. The template handle
            // is null, which CREATE_NEW permits.
            CreateFileW(
                wide_path.as_ptr(),
                access,
                FILE_SHARE_READ,
                sa,
                CREATE_NEW,
                FILE_ATTRIBUTE_NORMAL,
                std::ptr::null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE || handle.is_null() {
            // SAFETY: GetLastError has no preconditions.
            let code = unsafe { GetLastError() };
            let what = if code == ERROR_FILE_EXISTS || code == ERROR_ALREADY_EXISTS {
                "the path already exists (refusing to adopt it)"
            } else {
                "CreateFileW failed"
            };
            return Err(protected_create_error(path, CALLER, code, what));
        }
        // SAFETY: `handle` is a valid file handle just returned by CreateFileW
        // and owned by nobody else; ownership moves into the File, which
        // closes it on drop.
        Ok(unsafe { std::fs::File::from_raw_handle(handle as _) })
    })
}

#[cfg(target_os = "windows")]
fn protected_create_error(path: &Path, caller: &str, hresult: u32, what: &str) -> NonoError {
    NonoError::DaclApplyFailed {
        path: path.to_path_buf(),
        hresult,
        hint: format!("{caller}: {what} (0x{hresult:08X}) for {}", path.display()),
    }
}

/// Builds an absolute security descriptor carrying a PROTECTED DACL of exactly
/// `entries` and hands `SECURITY_ATTRIBUTES` pointing at it to `create`. The
/// descriptor and its ACL live on this frame for the whole call and are freed
/// on every path (the ACL by `OwnedAcl`'s Drop).
#[cfg(target_os = "windows")]
fn with_protected_security_attributes<T>(
    path: &Path,
    entries: &[ProtectedAce],
    caller: &str,
    create: impl FnOnce(&windows_sys::Win32::Security::SECURITY_ATTRIBUTES) -> Result<T>,
) -> Result<T> {
    use windows_sys::Win32::Foundation::{FALSE, TRUE};
    use windows_sys::Win32::Security::{
        InitializeSecurityDescriptor, SetSecurityDescriptorControl, SetSecurityDescriptorDacl,
        SECURITY_ATTRIBUTES, SECURITY_DESCRIPTOR, SE_DACL_PROTECTED,
    };
    use windows_sys::Win32::System::SystemServices::SECURITY_DESCRIPTOR_REVISION;

    let acl = build_protected_acl(path, entries, caller)?;

    // SAFETY: SECURITY_DESCRIPTOR is a plain C struct of integers and raw
    // pointers; all-zero is a valid bit pattern, and it is initialized by
    // InitializeSecurityDescriptor before any other use.
    let mut sd: SECURITY_DESCRIPTOR = unsafe { std::mem::zeroed() };
    let psd: PSECURITY_DESCRIPTOR = (&mut sd as *mut SECURITY_DESCRIPTOR).cast();

    let ok = unsafe {
        // SAFETY: `psd` points at a live, writable SECURITY_DESCRIPTOR.
        InitializeSecurityDescriptor(psd, SECURITY_DESCRIPTOR_REVISION)
    };
    if ok == 0 {
        // SAFETY: GetLastError has no preconditions.
        let code = unsafe { GetLastError() };
        return Err(protected_create_error(
            path,
            caller,
            code,
            "InitializeSecurityDescriptor failed",
        ));
    }
    let ok = unsafe {
        // SAFETY: `psd` is initialized; the ACL is owned by `acl`, which
        // outlives every use of the descriptor (the `create` call below). The
        // descriptor stores the pointer, not a copy.
        SetSecurityDescriptorDacl(psd, TRUE, acl.0, FALSE)
    };
    if ok == 0 {
        // SAFETY: GetLastError has no preconditions.
        let code = unsafe { GetLastError() };
        return Err(protected_create_error(
            path,
            caller,
            code,
            "SetSecurityDescriptorDacl failed",
        ));
    }
    let ok = unsafe {
        // SAFETY: `psd` is an initialized absolute security descriptor.
        SetSecurityDescriptorControl(psd, SE_DACL_PROTECTED, SE_DACL_PROTECTED)
    };
    if ok == 0 {
        // SAFETY: GetLastError has no preconditions.
        let code = unsafe { GetLastError() };
        return Err(protected_create_error(
            path,
            caller,
            code,
            "SetSecurityDescriptorControl failed",
        ));
    }

    let sa = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: psd,
        bInheritHandle: FALSE,
    };
    let result = create(&sa);
    // The descriptor references the ACL by pointer: keep it alive until after
    // `create` returns.
    drop(acl);
    result
}

/// Returns the DACL of `path` as an SDDL string (e.g. `D:PAI(A;;FA;;;SY)`),
/// for structural inspection. Read-only.
///
/// # Errors
///
/// `NonoError::DaclApplyFailed` if the DACL cannot be read or converted.
#[cfg(target_os = "windows")]
pub fn dacl_to_sddl(path: &Path) -> Result<String> {
    use windows_sys::Win32::Security::Authorization::ConvertSecurityDescriptorToStringSecurityDescriptorW;
    use windows_sys::Win32::Security::DACL_SECURITY_INFORMATION;

    let wide_path: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut dacl: *mut ACL = std::ptr::null_mut();
    let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
    let status = unsafe {
        // SAFETY: valid nul-terminated path buffer and live out-pointers; the
        // SD is freed by `_sd_guard`.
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
    if status != 0 {
        return Err(NonoError::DaclApplyFailed {
            path: path.to_path_buf(),
            hresult: status,
            hint: format!("GetNamedSecurityInfoW returned 0x{status:08X} reading the DACL"),
        });
    }
    let _sd_guard = OwnedSecurityDescriptor(sd);

    let mut sddl_ptr: *mut u16 = std::ptr::null_mut();
    let ok = unsafe {
        // SAFETY: `sd` is a valid self-relative SD owned by `_sd_guard`;
        // `sddl_ptr` is a valid out-pointer; on success the string is
        // LocalAlloc'd and freed below.
        ConvertSecurityDescriptorToStringSecurityDescriptorW(
            sd,
            SDDL_REVISION_1,
            DACL_SECURITY_INFORMATION,
            &mut sddl_ptr,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 || sddl_ptr.is_null() {
        let gle = unsafe {
            // SAFETY: GetLastError has no preconditions.
            GetLastError()
        };
        return Err(NonoError::DaclApplyFailed {
            path: path.to_path_buf(),
            hresult: gle,
            hint: format!(
                "ConvertSecurityDescriptorToStringSecurityDescriptorW failed (GLE={gle})"
            ),
        });
    }
    let sddl = unsafe {
        // SAFETY: `sddl_ptr` is a nul-terminated UTF-16 string allocated by
        // the call above; we measure to the nul and copy before freeing.
        let mut len = 0usize;
        while *sddl_ptr.add(len) != 0 {
            len += 1;
        }
        let text = String::from_utf16_lossy(std::slice::from_raw_parts(sddl_ptr, len));
        let _ = LocalFree(sddl_ptr as _);
        text
    };
    Ok(sddl)
}

/// Render a self-relative security descriptor's owner and DACL as SDDL.
#[cfg(target_os = "windows")]
fn owner_dacl_sddl_of_sd(sd: PSECURITY_DESCRIPTOR, what: &Path) -> Result<String> {
    use windows_sys::Win32::Security::Authorization::ConvertSecurityDescriptorToStringSecurityDescriptorW;
    use windows_sys::Win32::Security::{DACL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION};

    let mut sddl_ptr: *mut u16 = std::ptr::null_mut();
    let ok = unsafe {
        // SAFETY: `sd` is a valid SD owned by the caller; `sddl_ptr` is a
        // valid out-pointer; on success the string is LocalAlloc'd and freed
        // below.
        ConvertSecurityDescriptorToStringSecurityDescriptorW(
            sd,
            SDDL_REVISION_1,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut sddl_ptr,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 || sddl_ptr.is_null() {
        let gle = unsafe {
            // SAFETY: GetLastError has no preconditions.
            GetLastError()
        };
        return Err(NonoError::DaclApplyFailed {
            path: what.to_path_buf(),
            hresult: gle,
            hint: format!(
                "ConvertSecurityDescriptorToStringSecurityDescriptorW failed (GLE={gle})"
            ),
        });
    }
    let sddl = unsafe {
        // SAFETY: `sddl_ptr` is a nul-terminated UTF-16 string allocated by
        // the call above; we measure to the nul and copy before freeing.
        let mut len = 0usize;
        while *sddl_ptr.add(len) != 0 {
            len += 1;
        }
        let text = String::from_utf16_lossy(std::slice::from_raw_parts(sddl_ptr, len));
        let _ = LocalFree(sddl_ptr as _);
        text
    };
    Ok(sddl)
}

/// Returns the OWNER and DACL of `path` as an SDDL string
/// (`O:BAD:PAI(A;;FA;;;SY)`), for structural trust inspection. Read-only.
///
/// # Errors
///
/// `NonoError::DaclApplyFailed` if the descriptor cannot be read or converted.
#[cfg(target_os = "windows")]
pub fn owner_dacl_sddl(path: &Path) -> Result<String> {
    use windows_sys::Win32::Security::{DACL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION};

    let wide_path: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
    let status = unsafe {
        // SAFETY: valid nul-terminated path buffer and live out-pointers; the
        // SD is freed by `_sd_guard`.
        GetNamedSecurityInfoW(
            wide_path.as_ptr(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut sd,
        )
    };
    if status != 0 {
        return Err(NonoError::DaclApplyFailed {
            path: path.to_path_buf(),
            hresult: status,
            hint: format!("GetNamedSecurityInfoW returned 0x{status:08X} reading owner and DACL"),
        });
    }
    let _sd_guard = OwnedSecurityDescriptor(sd);
    owner_dacl_sddl_of_sd(sd, path)
}

/// Returns the OWNER and DACL of the object behind the open file `file` as an
/// SDDL string, read from the HANDLE (not from a path), so the answer is about
/// the exact object the caller holds open. Read-only.
///
/// # Errors
///
/// `NonoError::DaclApplyFailed` if the descriptor cannot be read or converted.
#[cfg(target_os = "windows")]
pub fn owner_dacl_sddl_of_file(file: &std::fs::File, label: &Path) -> Result<String> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Security::Authorization::GetSecurityInfo;
    use windows_sys::Win32::Security::{DACL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION};

    let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
    let status = unsafe {
        // SAFETY: `file` owns a valid open handle for the duration of the
        // call; out-pointers are live; the SD is freed by `_sd_guard`.
        GetSecurityInfo(
            file.as_raw_handle() as HANDLE,
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut sd,
        )
    };
    if status != 0 {
        return Err(NonoError::DaclApplyFailed {
            path: label.to_path_buf(),
            hresult: status,
            hint: format!("GetSecurityInfo returned 0x{status:08X} reading owner and DACL"),
        });
    }
    let _sd_guard = OwnedSecurityDescriptor(sd);
    owner_dacl_sddl_of_sd(sd, label)
}

/// Builds a `NonoError::Io` for a failed READ: keeps the `io::ErrorKind` of
/// the underlying error and prefixes the message with `reading <what>`, so a
/// read failure is never reported as an apply failure (R5-B-IN-03).
#[cfg(target_os = "windows")]
fn reading_error(what: &str, err: &std::io::Error) -> NonoError {
    NonoError::Io(std::io::Error::new(
        err.kind(),
        format!("reading {what}: {err}"),
    ))
}

/// [`reading_error`] for a Win32 status code (`WIN32_ERROR`).
#[cfg(target_os = "windows")]
fn reading_status_error(what: &str, status: u32) -> NonoError {
    let err = match i32::try_from(status) {
        Ok(code) => std::io::Error::from_raw_os_error(code),
        Err(_) => std::io::Error::other(format!("Win32 status 0x{status:08X}")),
    };
    reading_error(what, &err)
}

/// The one no-follow directory open behind [`open_directory_holding`] and
/// [`open_directory_no_follow_read`].
///
/// `CreateFileW(OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS |
/// FILE_FLAG_OPEN_REPARSE_POINT)`: the LAST path component is opened as
/// itself, never followed. The handle is then checked with
/// `GetFileInformationByHandle`: a reparse point (junction or symbolic link)
/// or a non-directory is refused. Every failure is `NonoError::Io` and keeps
/// the `io::ErrorKind` of the OS error (a missing path is `NotFound`).
#[cfg(target_os = "windows")]
fn open_directory_no_follow(path: &Path, access: u32, share: u32) -> Result<std::fs::File> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle};
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
        FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FLAG_OPEN_REPARSE_POINT, OPEN_EXISTING,
    };

    let what = format!("directory {} (no-follow open)", path.display());
    let wide_path: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let handle = unsafe {
        // SAFETY: `wide_path` is a valid nul-terminated UTF-16 buffer that
        // outlives the call; the security-attributes and template arguments
        // are null, which OPEN_EXISTING permits.
        CreateFileW(
            wide_path.as_ptr(),
            access,
            share,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            std::ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE || handle.is_null() {
        return Err(reading_error(&what, &std::io::Error::last_os_error()));
    }
    // SAFETY: `handle` is a valid handle just returned by CreateFileW and owned
    // by nobody else; ownership moves into the File at once, which closes it
    // on drop (including on every error return below).
    let file = unsafe { std::fs::File::from_raw_handle(handle as _) };

    // SAFETY: BY_HANDLE_FILE_INFORMATION is a plain C struct of integers; the
    // all-zero bit pattern is valid and it is fully written on success.
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    let ok = unsafe {
        // SAFETY: `file` owns a valid open handle for the duration of the
        // call; `info` is a live, writable out-structure.
        GetFileInformationByHandle(file.as_raw_handle() as HANDLE, &mut info)
    };
    if ok == 0 {
        return Err(reading_error(&what, &std::io::Error::last_os_error()));
    }
    if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(NonoError::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!(
                "{} is a reparse point (junction or symbolic link); refusing to follow it",
                path.display()
            ),
        )));
    }
    if info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY == 0 {
        return Err(NonoError::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("{} is not a directory", path.display()),
        )));
    }
    Ok(file)
}

/// Opens the directory `path` WITHOUT following a link at its last component
/// and HOLDS it against rename and delete for as long as the returned handle
/// lives.
///
/// - Access: `FILE_LIST_DIRECTORY | READ_CONTROL | SYNCHRONIZE`.
///   `FILE_LIST_DIRECTORY` is the directory form of `FILE_READ_DATA` (the
///   same bit, `0x1`). It is what makes this a hold: an open with no data
///   access takes no part in share-mode checks (the rule documented on
///   `open_chain_file_hold` in `nono-cli`'s
///   `exec_strategy_windows/launch.rs`), so without it the handle would not
///   restrict anyone.
/// - Share: `FILE_SHARE_READ | FILE_SHARE_WRITE`, and NO `FILE_SHARE_DELETE`,
///   so every open that asks for `DELETE` on this directory (a delete or a
///   rename) fails with a sharing violation while the handle is held.
/// - `READ_CONTROL` lets the caller read the owner, DACL and label BY HANDLE
///   ([`owner_dacl_sddl_of_file`], [`mandatory_label_aces_of_file`]).
///
/// A reparse point (junction or symbolic link) or a non-directory at `path`
/// is refused. Only the last component is opened no-follow; use
/// [`walk_ancestors_no_follow`] for the components above it.
///
/// # Errors
///
/// `NonoError::Io` (with the OS `io::ErrorKind`) when the open fails, the
/// object is a reparse point, or it is not a directory.
#[cfg(target_os = "windows")]
pub fn open_directory_holding(path: &Path) -> Result<std::fs::File> {
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_LIST_DIRECTORY, FILE_SHARE_READ, FILE_SHARE_WRITE, READ_CONTROL, SYNCHRONIZE,
    };
    open_directory_no_follow(
        path,
        FILE_LIST_DIRECTORY | READ_CONTROL | SYNCHRONIZE,
        FILE_SHARE_READ | FILE_SHARE_WRITE,
    )
}

/// Opens the directory `path` WITHOUT following a link at its last component,
/// for reading its attributes and security descriptor only. It never
/// restricts anyone: the access holds no data right (so the handle takes no
/// part in share-mode checks) and the share mode is
/// `FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE`. This is the open
/// the ancestor walk uses, so walking `C:\` or `C:\ProgramData` does not
/// share-lock them for every other writer.
///
/// - Access: `READ_CONTROL | FILE_READ_ATTRIBUTES | SYNCHRONIZE`.
///
/// A reparse point (junction or symbolic link) or a non-directory at `path`
/// is refused.
///
/// # Errors
///
/// `NonoError::Io` (with the OS `io::ErrorKind`) when the open fails, the
/// object is a reparse point, or it is not a directory.
#[cfg(target_os = "windows")]
pub fn open_directory_no_follow_read(path: &Path) -> Result<std::fs::File> {
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, READ_CONTROL,
        SYNCHRONIZE,
    };
    open_directory_no_follow(
        path,
        READ_CONTROL | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
        FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
    )
}

/// Opens the existing REGULAR FILE `path` WITHOUT following a link at its
/// last component, and refuses anything else.
///
/// - Flags: `FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS`,
///   `OPEN_EXISTING` (no create flags). `FILE_FLAG_OPEN_REPARSE_POINT` opens a
///   junction or symbolic link AS ITSELF instead of its target.
///   `FILE_FLAG_BACKUP_SEMANTICS` lets a directory (or a directory junction)
///   be opened at all; std's `OpenOptions` does not set it, and without it
///   such an open fails with `ACCESS_DENIED` (measured, phase 126.1 plan 72)
///   before the attribute check below can classify the object.
/// - Access: `access | FILE_READ_ATTRIBUTES`. The attribute check reads
///   through the handle (`GetFileInformationByHandle`, and
///   `GetFileInformationByHandleEx(FileAttributeTagInfo)` for a reparse
///   point). `FILE_READ_ATTRIBUTES` is the documented right for reading
///   attributes, so it is always added rather than relied on implicitly. (On
///   the measuring host both queries also succeeded through a handle opened
///   with `SYNCHRONIZE` alone; the bit is added so the check does not depend
///   on that.) A protected receipt chain file's DACL grants the writing user
///   `0x0012008D`, which includes it (`0x80`), so an append-only caller still
///   opens its own chain file.
/// - Share: `share_mode`, exactly as given (a caller that holds the file
///   against delete passes no `FILE_SHARE_DELETE`).
///
/// The attributes are read THROUGH THE OPENED HANDLE, never by re-reading the
/// path, so the check is on the very object the caller gets back (no
/// time-of-check/time-of-use window). A reparse point is refused with
/// "`<path>`: is a reparse point (link); refusing to follow it". A directory
/// is refused with the distinct "`<path>`: is a directory, not a regular
/// file".
///
/// A hard link is NOT a reparse point and is not refused here: it is the same
/// file under a second name, and the file's own DACL applies to it unchanged.
///
/// Mechanism only: this knows nothing about what the file is for.
///
/// # Errors
///
/// Every open or attribute-read error passes through unchanged, so a missing
/// path stays `std::io::ErrorKind::NotFound` and callers keep their
/// absent-file branch. A reparse point or a directory is an
/// `std::io::ErrorKind::Other` error with the texts above.
#[cfg(target_os = "windows")]
pub fn open_file_no_follow(
    path: &Path,
    access: u32,
    share_mode: u32,
) -> std::io::Result<std::fs::File> {
    use std::os::windows::fs::{MetadataExt as _, OpenOptionsExt as _};
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
    };

    let file = std::fs::OpenOptions::new()
        .access_mode(access | FILE_READ_ATTRIBUTES)
        .share_mode(share_mode)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)?;
    let attributes = file.metadata()?.file_attributes();
    if attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(std::io::Error::other(format!(
            "{}: is a reparse point (link); refusing to follow it",
            path.display()
        )));
    }
    if attributes & FILE_ATTRIBUTE_DIRECTORY != 0 {
        return Err(std::io::Error::other(format!(
            "{}: is a directory, not a regular file",
            path.display()
        )));
    }
    Ok(file)
}

/// The normalized path the open handle names (`GetFinalPathNameByHandleW`,
/// `FILE_NAME_NORMALIZED | VOLUME_NAME_DOS`). The result usually carries the
/// `\\?\` prefix.
///
/// # Errors
///
/// The OS error when the path cannot be read, or an error when the path kept
/// growing across three reads.
#[cfg(target_os = "windows")]
pub fn final_path_of_handle(file: &std::fs::File) -> std::io::Result<PathBuf> {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        GetFinalPathNameByHandleW, FILE_NAME_NORMALIZED, VOLUME_NAME_DOS,
    };

    let mut buf: Vec<u16> = vec![0; 512];
    for _ in 0..3 {
        let capacity = u32::try_from(buf.len())
            .map_err(|_| std::io::Error::other("final path buffer too large"))?;
        // SAFETY: `file` owns a valid open handle for the duration of the
        // call, and `buf` is a writable buffer of exactly `capacity` u16s.
        let written = unsafe {
            GetFinalPathNameByHandleW(
                file.as_raw_handle(),
                buf.as_mut_ptr(),
                capacity,
                FILE_NAME_NORMALIZED | VOLUME_NAME_DOS,
            )
        };
        if written == 0 {
            return Err(std::io::Error::last_os_error());
        }
        let written = usize::try_from(written)
            .map_err(|_| std::io::Error::other("final path length overflow"))?;
        if written < buf.len() {
            buf.truncate(written);
            return Ok(PathBuf::from(OsString::from_wide(&buf)));
        }
        buf.resize(written, 0);
    }
    Err(std::io::Error::other(
        "final path kept growing while it was read",
    ))
}

/// The long-form spelling of the existing path `path`
/// (`GetLongPathNameW`): every 8.3 short-name component is replaced with its
/// long name.
///
/// This fixes SPELLING only. It does not resolve a junction or a symbolic
/// link (a link component keeps its own name), so it is not a trust
/// decision: a caller that must know which object a path names still opens
/// it no-follow and checks its final path (for example with
/// [`walk_ancestors_no_follow`], which fails closed on an 8.3 component and
/// so needs this long form). A verbatim `\\?\` prefix is kept.
///
/// # Errors
///
/// `NonoError::Io` (with the OS `io::ErrorKind`) when the path does not exist
/// or cannot be read, or when the result kept growing across three reads.
/// Never falls back to the input spelling.
#[cfg(target_os = "windows")]
pub fn long_path_name(path: &Path) -> Result<PathBuf> {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::Storage::FileSystem::GetLongPathNameW;

    let failed = |e: std::io::Error| {
        NonoError::Io(std::io::Error::new(
            e.kind(),
            format!(
                "cannot resolve the long-form spelling of {}: {e}",
                path.display()
            ),
        ))
    };
    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut buf: Vec<u16> = vec![0; 512];
    for _ in 0..3 {
        let capacity = u32::try_from(buf.len())
            .map_err(|_| failed(std::io::Error::other("long path buffer too large")))?;
        // SAFETY: `wide` is a nul-terminated UTF-16 buffer that outlives the
        // call, and `buf` is a writable buffer of exactly `capacity` u16s.
        let written = unsafe { GetLongPathNameW(wide.as_ptr(), buf.as_mut_ptr(), capacity) };
        if written == 0 {
            return Err(failed(std::io::Error::last_os_error()));
        }
        let written = usize::try_from(written)
            .map_err(|_| failed(std::io::Error::other("long path length overflow")))?;
        if written < buf.len() {
            buf.truncate(written);
            return Ok(PathBuf::from(OsString::from_wide(&buf)));
        }
        // `written` is the size needed, including the terminating nul.
        buf.resize(written, 0);
    }
    Err(failed(std::io::Error::other(
        "the long path kept growing while it was read",
    )))
}

/// Strips a Win32 verbatim prefix: `\\?\UNC\server\share` becomes
/// `\\server\share` and `\\?\C:\x` becomes `C:\x`. Any other path is returned
/// unchanged.
#[cfg(target_os = "windows")]
fn strip_verbatim_prefix(path: &Path) -> PathBuf {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;

    let wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    let verbatim: Vec<u16> = r"\\?\".encode_utf16().collect();
    let verbatim_unc: Vec<u16> = r"\\?\UNC\".encode_utf16().collect();
    if wide.starts_with(&verbatim_unc) {
        let mut out: Vec<u16> = r"\\".encode_utf16().collect();
        out.extend_from_slice(&wide[verbatim_unc.len()..]);
        return PathBuf::from(OsString::from_wide(&out));
    }
    if wide.starts_with(&verbatim) {
        return PathBuf::from(OsString::from_wide(&wide[verbatim.len()..]));
    }
    path.to_path_buf()
}

/// Whether `a` and `b` name the same path, by component: the prefix and the
/// root must match exactly (std normalizes the drive letter's case), each
/// `Normal` component is compared ASCII case-insensitively, and the
/// component counts must agree. A verbatim `\\?\` prefix is stripped from
/// both first.
#[cfg(target_os = "windows")]
fn same_path_by_component(a: &Path, b: &Path) -> bool {
    let a = strip_verbatim_prefix(a);
    let b = strip_verbatim_prefix(b);
    let mut left = a.components();
    let mut right = b.components();
    loop {
        match (left.next(), right.next()) {
            (None, None) => return true,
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

/// Opens every ancestor of `path` TOP-DOWN (the volume root first, the parent
/// of `path` last) with [`open_directory_no_follow_read`], and returns each
/// ancestor with its owner + DACL SDDL read BY HANDLE.
///
/// Why top-down and one open per component: `FILE_FLAG_OPEN_REPARSE_POINT`
/// stops only at the LAST component of the path it is given, so a junction
/// at an intermediate component would be followed silently by a path-based
/// read. Opening each component as the last one refuses a junction or
/// symbolic link at ANY component when that component is opened. Each handle
/// is then checked with [`final_path_of_handle`]: the final path must equal
/// the walked path by component (a verbatim prefix stripped, `Normal`
/// components compared ASCII case-insensitively, prefix and root exactly);
/// otherwise the walk fails with "an ancestor resolves elsewhere".
///
/// Callers must pass an ABSOLUTE, LONG-FORM path (a known folder, or a path
/// already in long form): an 8.3 short-name component never equals its final
/// path, so the walk fails closed on it by design. `path` itself is not
/// opened.
///
/// This is a mechanism only: it applies no rule, knows no trusted SID and no
/// sink path. The caller classifies the returned SDDL (the library stays
/// policy-free).
///
/// # Errors
///
/// `NonoError::Io` for a relative path, a failed open (including a reparse
/// point or a non-directory at any ancestor), an unreadable final path, or an
/// ancestor that resolves elsewhere; `NonoError::DaclApplyFailed` when a
/// descriptor cannot be read (from [`owner_dacl_sddl_of_file`]).
#[cfg(target_os = "windows")]
pub fn walk_ancestors_no_follow(path: &Path) -> Result<Vec<(PathBuf, String)>> {
    if !path.is_absolute() {
        return Err(NonoError::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!(
                "walk_ancestors_no_follow needs an absolute path, got {}",
                path.display()
            ),
        )));
    }
    let mut ancestors: Vec<&Path> = path.ancestors().skip(1).collect();
    ancestors.reverse();
    let mut out = Vec::with_capacity(ancestors.len());
    for ancestor in ancestors {
        let handle = open_directory_no_follow_read(ancestor)?;
        let final_path = final_path_of_handle(&handle)
            .map_err(|e| reading_error(&format!("the final path of {}", ancestor.display()), &e))?;
        if !same_path_by_component(&final_path, ancestor) {
            return Err(NonoError::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!(
                    "an ancestor resolves elsewhere: {} opens as {}",
                    ancestor.display(),
                    final_path.display()
                ),
            )));
        }
        let sddl = owner_dacl_sddl_of_file(&handle, ancestor)?;
        out.push((ancestor.to_path_buf(), sddl));
    }
    Ok(out)
}

/// Returns the SDDL SID string of the user in the current process token.
///
/// # Errors
///
/// `NonoError::SandboxInit` if the token cannot be queried.
#[cfg(target_os = "windows")]
pub fn current_user_sid_string() -> Result<String> {
    use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows_sys::Win32::Security::{GetTokenInformation, TokenUser, TOKEN_USER};

    let mut token: HANDLE = std::ptr::null_mut();
    let ok = unsafe {
        // SAFETY: GetCurrentProcess returns a pseudo-handle; `token` is a
        // valid out-pointer.
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)
    };
    if ok == 0 {
        return Err(NonoError::SandboxInit(
            "OpenProcessToken failed while resolving the current user SID".to_string(),
        ));
    }
    struct Closer(HANDLE);
    impl Drop for Closer {
        fn drop(&mut self) {
            // SAFETY: the handle was opened by OpenProcessToken and is closed once.
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
    let _closer = Closer(token);

    let mut needed: u32 = 0;
    // SAFETY: size-probe call with a null buffer; `needed` is a valid out-pointer.
    unsafe {
        GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut needed);
    }
    if needed == 0 {
        return Err(NonoError::SandboxInit(
            "GetTokenInformation(TokenUser) size probe returned 0".to_string(),
        ));
    }
    // u64 backing keeps the buffer 8-byte aligned for TOKEN_USER.
    let words = (needed as usize).div_ceil(8);
    let mut buf: Vec<u64> = vec![0; words];
    let ok = unsafe {
        // SAFETY: `buf` provides at least `needed` writable bytes.
        GetTokenInformation(
            token,
            TokenUser,
            buf.as_mut_ptr() as *mut _,
            needed,
            &mut needed,
        )
    };
    if ok == 0 {
        return Err(NonoError::SandboxInit(
            "GetTokenInformation(TokenUser) failed".to_string(),
        ));
    }
    let user_sid = unsafe {
        // SAFETY: on success the buffer begins with a TOKEN_USER whose SID
        // pointer points inside `buf`, which outlives this use.
        (*(buf.as_ptr() as *const TOKEN_USER)).User.Sid
    };
    let mut str_ptr: *mut u16 = std::ptr::null_mut();
    let ok = unsafe {
        // SAFETY: `user_sid` is a valid SID; `str_ptr` is a valid out-pointer.
        ConvertSidToStringSidW(user_sid, &mut str_ptr)
    };
    if ok == 0 || str_ptr.is_null() {
        return Err(NonoError::SandboxInit(
            "ConvertSidToStringSidW failed for the current user SID".to_string(),
        ));
    }
    let text = unsafe {
        // SAFETY: nul-terminated UTF-16 allocated by the call above; copied
        // before being freed.
        let mut len = 0usize;
        while *str_ptr.add(len) != 0 {
            len += 1;
        }
        let text = String::from_utf16_lossy(std::slice::from_raw_parts(str_ptr, len));
        let _ = LocalFree(str_ptr as _);
        text
    };
    Ok(text)
}

/// Adds an allow-ACE to the DACL of `path` granting the SDDL SID string `sid`
/// `FILE_READ_ATTRIBUTES`-only rights ([`PACKAGE_SID_READ_ATTRS_MASK`] = 0x80),
/// PRESERVING the existing DACL (including inherited ACEs).
///
/// This is the **minimal** ancestor grant for Node-ESM `realpathSync`/`lstat`
/// ancestor walks under AppContainer confinement (CPLT-01, Phase 77). The
/// Node.js runtime calls `lstat` on every path-chain ancestor to resolve
/// `realpathSync` during module loading; each ancestor's metadata query
/// requires `FILE_READ_ATTRIBUTES` on the directory object. AppContainer
/// children run as the per-run package SID (`S-1-15-2-*`), a DISTINCT
/// principal that has NO inherent access to the user-profile directory chain.
///
/// # Mask: FILE_READ_ATTRIBUTES = 0x80 (D-09)
///
/// The mask is exactly `FILE_READ_ATTRIBUTES` (0x80) — attribute-read only.
/// This is NARROWER than [`PACKAGE_SID_READ_MASK`] (`FILE_GENERIC_READ` =
/// 0x00120089) and intentionally does NOT include:
/// - `FILE_READ_DATA` (0x01) — cannot read or enumerate directory contents.
/// - `FILE_READ_EA` (0x08) — cannot read extended attributes.
/// - `READ_CONTROL` (0x20000) — cannot read the security descriptor.
/// - `FILE_TRAVERSE` (0x20) — traverse is a separate grant via
///   [`grant_sid_traverse_on_path`].
///
/// Always pass `NO_INHERITANCE` — this grant is scoped to the specific
/// directory object and must NOT propagate to descendants.
///
/// # Caller responsibility
///
/// The caller is expected to provide an [`AppliedAncestorReadAttributesGuard`]
/// (in `crates/nono-cli/src/exec_strategy_windows/dacl_guard.rs`) that walks
/// the user-owned ancestors of the confined target's resolution chain, grants
/// this RA on each, and reverts every grant on Drop. System ancestors (`C:\`,
/// `C:\Users`) are NOT grantable at runtime (no WRITE_DAC without elevation)
/// — those are covered by the one-time-admin `nono setup --grant-ancestors`
/// command (CPLT-02) which targets the well-known `ALL APPLICATION PACKAGES`
/// SID (`S-1-15-2-1`).
///
/// There is NO separate revoke function: the existing [`revoke_sid_on_path`]
/// is mask-agnostic trustee-match removal and handles revocation correctly.
///
/// # Errors
///
/// Returns [`NonoError::DaclApplyFailed`] if the SID string cannot be parsed,
/// the current DACL cannot be read, the ACE cannot be merged, or the merged
/// DACL cannot be written back (fail-closed at every step). The `hint` field
/// on the error names the likely Win32 cause (e.g., `WRITE_DAC` required).
#[cfg(target_os = "windows")]
pub fn grant_sid_read_attributes_on_path(path: &Path, sid: &str) -> Result<()> {
    use windows_sys::Win32::Security::Authorization::SET_ACCESS;
    use windows_sys::Win32::Security::NO_INHERITANCE;

    // NO_INHERITANCE: the RA grant is scoped to this specific directory
    // object and must NOT propagate to descendants. An ancestor RA grant
    // must never silently widen the access surface on child objects.
    edit_dacl_for_sid(
        path,
        sid,
        PACKAGE_SID_READ_ATTRS_MASK,
        SET_ACCESS,
        NO_INHERITANCE,
    )
}

/// Adds a DENY-ACE to the DACL of `path` denying the SDDL SID string `sid` the
/// rights named in `access_mask`, PRESERVING the existing DACL (including
/// inherited ACEs). This is D-08's **DACL half** of the receipt-sink guard —
/// the sibling of [`try_set_mandatory_label`]'s `NO_READ_UP` half (Phase 118,
/// `crates/nono-cli`'s receipt-sink code calls both). Unlike every existing
/// `grant_sid_*_on_path` wrapper (all of which pass `SET_ACCESS`), this is the
/// first `DENY_ACCESS` caller in this file — but it is still a thin sibling
/// wrapper over [`edit_dacl_for_sid`], not a new ACL code path.
///
/// # Why BOTH a DENY ACE and a mandatory label are required (D-08)
///
/// The supervisor and the confined child run as the **same user**, so an
/// ordinary allow-only DACL cannot structurally separate them — there is no
/// "not the supervisor" trustee an allow-list can exclude, only trustees an
/// explicit DENY can name. Neither mechanism alone covers every arm:
/// - `WRITE_RESTRICTED` tokens (the Low-IL primary-token broker arm) double-
///   check restricting SIDs on **write** access only — see
///   [`grant_sid_write_on_path`]'s doc for the same write-only asymmetry.
///   Reads go through the token's normal SID list, unchecked by the
///   restricting-SID pass. A DENY ACE naming the per-session synthetic SID
///   (or the package SID on the AppContainer arm) closes exactly this
///   read-bypass; the mandatory label's `NO_READ_UP` half does not, on its
///   own, guarantee the read-side token is even Low-IL on this arm.
/// - A Medium-IL broker child (`nono-shell-broker.exe`, Phase 31) is not
///   covered by ANY per-session SID — there is nothing for a DENY ACE to
///   name on that arm, **and** [`try_set_mandatory_label`]'s `NO_READ_UP`
///   half does NOT close it either (Phase 118 Plan 05 correction — see
///   below). Read protection against a semi-trusted Medium-IL co-supervisor
///   is an accepted, named residual scope boundary, not something either
///   mechanism claims to close.
///
/// # Correction (Phase 118 Plan 10 Task 3): the sink's READ coverage is nil
///
/// The Plan 05 correction below narrowed the mandatory label's coverage to
/// "Low-IL-or-below readers." Task 3's live check narrowed it further, to
/// nothing at all for the receipt sink's actual protected objects. Measured
/// 2026-09-05 on both confined arms: a confined child read receipt files
/// successfully in every configuration tried.
///
/// Two independent reasons, either of which alone is sufficient:
///
/// 1. **This function applies its ACE with `NO_INHERITANCE`** (see the call
///    below), and the companion mandatory label likewise carries no
///    `(OI)(CI)`. Both are therefore scoped to the DIRECTORY OBJECT. Reading
///    an existing file consults the FILE's DACL, which inherits only
///    allow-ACEs from its parent — `icacls` on a live receipt file shows no
///    DENY ACE and no `Mandatory Label` line whatsoever.
/// 2. **[`try_set_mandatory_label`] pins the object to a LOW RID**, and
///    Windows denies only subjects strictly BELOW the object's level, so a
///    Low-IL subject is EQUAL to a Low-labeled object rather than below it.
///    Plan 05's probe below reported a Low-IL denial, which does NOT
///    reproduce against the sink; that probe did not record the exact object
///    and inheritance shape it measured, so the discrepancy cannot be
///    reconstructed and the probe cannot be relied on to describe this
///    differently-shaped object. Reason 1 is sufficient on its own.
///
/// **The receipt sink's guard is therefore a WRITE-INTEGRITY guard.** It
/// prevents a confined child from creating, overwriting, or deleting sink
/// entries — creating a file is an operation on the DIRECTORY, where the
/// DENY ACE does apply, and that was verified denied on both arms even with
/// the sink granted writable. It provides no read confidentiality. Callers
/// must not describe it as doing so.
///
/// # Correction (Phase 118 Plan 05): what `NO_READ_UP` actually blocks
///
/// This doc previously claimed the mandatory label's `NO_READ_UP` closes the
/// Medium-IL-broker gap above. That claim was **empirically disproven**
/// while building the receipt sink (`crates/nono-cli/src/receipt_sink.rs`):
/// [`try_set_mandatory_label`] always pins the object's OWN integrity RID to
/// `SECURITY_MANDATORY_LOW_RID` (the hardcoded `LW` SDDL alias) — it can
/// never label an object Medium or higher. A live probe (real
/// `CreateProcessAsUserW` spawn using [`create_low_integrity_primary_token`]
/// against a tempdir labeled with `NO_READ_UP | NO_EXECUTE_UP`) confirmed: a
/// **Low-IL** subject reading that object is denied (`cmd /c type` exits
/// non-zero, "Access is denied"), while the **same test process at Medium
/// IL** reads the identical file without restriction. `NO_READ_UP` on a
/// Low-RID object therefore protects against Low-IL-or-below readers only —
/// it structurally cannot protect against a Medium-IL reader, because a
/// Medium-IL subject is never "below" a Low-RID object. The
/// receipt-sink guard's PRIMARY, empirically-validated coverage is: Low-IL
/// confined children (the `WriteRestricted`/`LowIlPrimary`/
/// `BrokerLaunchNoPty` arms) cannot read the sink via the mandatory label
/// alone, and — on arms that mint a session/package SID — cannot read it via
/// the token's normal SID list either, once the DENY ACE also names that
/// SID.
/// ^^^ **FALSIFIED — Phase 118 Plan 10 Task 3 (2026-09-05).** Confined
/// children on BOTH the `WriteRestricted` and broker/AppContainer arms read
/// receipt files successfully. Neither guard reaches the files (both are
/// directory-scoped, no inheritance). See the Plan 10 correction at the top
/// of this doc; the sentence above is retained only to show what was
/// believed when the guard was built.
/// Closing the Medium-IL-broker read path specifically would require a
/// DIFFERENT mechanism (e.g. a DENY ACE naming the broker's own token SID,
/// which today's `nono-shell-broker.exe` invocation does not mint) and is
/// out of scope for Phase 118 Plan 05 — tracked as a named residual boundary
/// rather than silently assumed closed.
///
/// Matches CLAUDE.md's defense-in-depth principle: two independent
/// mechanisms, applied together, because betting on either one alone leaves
/// an arm uncovered — even where, as documented above, one arm remains only
/// partially covered pending a future SID-naming mechanism for the broker.
///
/// # WRITE_OWNER / WRITE_DAC gotcha
///
/// Like every other `edit_dacl_for_sid` caller, mutating a path's DACL needs
/// `WRITE_DAC` that the caller does not always implicitly hold — see
/// [`path_is_owned_by_current_user`]'s doc for the drive-root-fails,
/// `%USERPROFILE%`/`%TEMP%`-succeeds story. Sink-directory creation should
/// check ownership the same way before attempting this call, rather than
/// re-deriving the WRITE_OWNER story at the call site.
///
/// # Errors
///
/// Returns `NonoError::DaclApplyFailed` if the SID string cannot be parsed,
/// the current DACL cannot be read, the ACE cannot be merged, or the merged
/// DACL cannot be written back (fail-closed at every step) — identical
/// failure shape to every `grant_sid_*_on_path` sibling.
#[cfg(target_os = "windows")]
pub fn deny_sid_on_path(path: &Path, sid: &str, access_mask: u32) -> Result<()> {
    use windows_sys::Win32::Security::Authorization::DENY_ACCESS;
    use windows_sys::Win32::Security::NO_INHERITANCE;

    // NO_INHERITANCE: the deny ACE is scoped to the sink directory object
    // itself, matching D-08's guard scope. If a future caller needs the deny
    // to propagate onto files the sink directory contains, that is a
    // deliberate widening decision to make at the call site, not a default.
    edit_dacl_for_sid(path, sid, access_mask, DENY_ACCESS, NO_INHERITANCE)
}

/// Removes every allow-or-deny ACE on `path`'s DACL whose trustee SID equals
/// `sid`, via a manual `GetAce`/`DeleteAce` walk rather than
/// `SetEntriesInAclW(REVOKE_ACCESS)`.
///
/// # Why not `SetEntriesInAclW(REVOKE_ACCESS)` (Phase 118 fix)
///
/// This function used to be `edit_dacl_for_sid(path, sid, 0, REVOKE_ACCESS,
/// NO_INHERITANCE)`, and its own doc comment claimed that removed "ALL
/// allow/deny ACEs for the trustee" — a claim inherited from
/// `SetEntriesInAclW`'s MSDN description ("all existing access-control
/// information for the trustee is revoked"). That claim was **never
/// exercised for a deny ACE**, because no `DENY_ACCESS` caller existed
/// before [`deny_sid_on_path`] (D-08's sink guard). Empirically verified
/// while implementing it: merging a `REVOKE_ACCESS` entry via
/// `SetEntriesInAclW` removes a matching `ACCESS_ALLOWED_ACE` for the
/// trustee but leaves an `ACCESS_DENIED_ACE` for the SAME trustee
/// completely untouched — confirmed by probing the merged ACL's `AceCount`
/// immediately after the merge step, before any write-back, which showed no
/// change at all. A stale deny ACE is fail-secure (it can only keep denying,
/// never grant something it shouldn't), so this was never a security
/// vulnerability — but it silently broke the documented cleanup contract:
/// every per-session synthetic SID's deny ACE would accumulate on the sink
/// directory's DACL forever, one per session, never revoked. Manually
/// walking the DACL and calling `DeleteAce` on every index whose ACE type is
/// `ACCESS_ALLOWED_ACE_TYPE` or `ACCESS_DENIED_ACE_TYPE` and whose trustee
/// SID matches is the mechanism verified (by this same round-trip test,
/// `deny_then_revoke_sid_round_trips_on_tempdir`) to remove both.
///
/// Walks ACE indices in reverse so deleting one never invalidates a
/// not-yet-visited lower index (`DeleteAce` shifts every later ACE down by
/// one slot).
///
/// # Errors
///
/// Returns `NonoError::DaclApplyFailed` if the SID string cannot be parsed,
/// the current DACL cannot be read, a matching ACE cannot be deleted, or the
/// resulting DACL cannot be written back.
#[cfg(target_os = "windows")]
pub fn revoke_sid_on_path(path: &Path, sid: &str) -> Result<()> {
    use windows_sys::Win32::Security::{
        DeleteAce, EqualSid, ACCESS_ALLOWED_ACE, ACCESS_DENIED_ACE, DACL_SECURITY_INFORMATION, PSID,
    };
    use windows_sys::Win32::System::SystemServices::{
        ACCESS_ALLOWED_ACE_TYPE, ACCESS_DENIED_ACE_TYPE,
    };

    let owned_sid = parse_sid(path, sid)?;

    let wide_path: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    // 1. Read the current DACL. We mutate it in place via DeleteAce below —
    //    DeleteAce only shrinks the ACL within its already-allocated buffer,
    //    so this is safe on the SD-owned buffer without a merge/reallocate
    //    step.
    let mut dacl: *mut ACL = std::ptr::null_mut();
    let mut security_descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
    let status = unsafe {
        // SAFETY: `wide_path` is a valid nul-terminated UTF-16 buffer; the
        // two out-pointers refer to live local storage. On success the SD is
        // heap-allocated and freed via OwnedSecurityDescriptor's Drop.
        GetNamedSecurityInfoW(
            wide_path.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut dacl,
            std::ptr::null_mut(),
            &mut security_descriptor,
        )
    };
    if status != 0 {
        return Err(NonoError::DaclApplyFailed {
            path: path.to_path_buf(),
            hresult: status,
            hint: format!(
                "GetNamedSecurityInfoW(DACL_SECURITY_INFORMATION) returned 0x{status:08X} while \
                 reading the current DACL for {}",
                path.display()
            ),
        });
    }
    let _sd_guard = OwnedSecurityDescriptor(security_descriptor);

    // 2. Walk in reverse, deleting every ALLOW or DENY ACE whose trustee SID
    //    matches. Non-simple ACE types (object ACEs, audit ACEs, ...) are
    //    left untouched — this crate never creates those.
    if !dacl.is_null() {
        // SAFETY: `dacl` points into the SD we own until the write-back below.
        let ace_count = unsafe { (*dacl).AceCount };
        for index in (0..ace_count).rev() {
            let mut ace = std::ptr::null_mut();
            // SAFETY: `dacl` is valid; `ace` is a valid out-pointer; `index`
            // is `< ace_count`, the count read from this same DACL above.
            let got = unsafe { GetAce(dacl, u32::from(index), &mut ace) };
            if got == 0 || ace.is_null() {
                continue;
            }
            // SAFETY: every ACE begins with an ACE_HEADER; check AceType
            // BEFORE any type-specific cast, matching the discipline in
            // `dacl_contains_sid`/`dacl_contains_deny_ace_for_sid`.
            let ace_type = unsafe { (*(ace as *const ACE_HEADER)).AceType };
            let ace_sid: PSID = if u32::from(ace_type) == ACCESS_ALLOWED_ACE_TYPE {
                // SAFETY: AceType checked above.
                unsafe { (&(*(ace as *const ACCESS_ALLOWED_ACE)).SidStart) as *const u32 as PSID }
            } else if u32::from(ace_type) == ACCESS_DENIED_ACE_TYPE {
                // SAFETY: AceType checked above.
                unsafe { (&(*(ace as *const ACCESS_DENIED_ACE)).SidStart) as *const u32 as PSID }
            } else {
                continue;
            };
            // SAFETY: both SIDs are valid for the duration of the call.
            let matches = unsafe { EqualSid(ace_sid, owned_sid.0) } != 0;
            if matches {
                // SAFETY: `dacl` is valid, owned until write-back; `index` is
                // a currently-valid ACE index just read via GetAce above.
                let deleted = unsafe { DeleteAce(dacl, u32::from(index)) };
                if deleted == 0 {
                    let hresult = unsafe {
                        // SAFETY: GetLastError has no preconditions.
                        GetLastError()
                    };
                    return Err(NonoError::DaclApplyFailed {
                        path: path.to_path_buf(),
                        hresult,
                        hint: format!(
                            "DeleteAce returned FALSE (GetLastError=0x{hresult:08X}) while \
                             removing an ACE for SID {sid:?} on {}",
                            path.display()
                        ),
                    });
                }
            }
        }
    }

    // 3. Write the (possibly mutated in place) DACL back. No PROTECTED flag
    //    → inherited ACEs survive.
    let status = unsafe {
        // SAFETY: `wide_path` is a valid nul-terminated UTF-16 buffer;
        // `dacl` is the SD-owned DACL, mutated in place above, still alive
        // via `_sd_guard`.
        SetNamedSecurityInfoW(
            wide_path.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            dacl,
            std::ptr::null(),
        )
    };
    if status != 0 {
        return Err(NonoError::DaclApplyFailed {
            path: path.to_path_buf(),
            hresult: status,
            hint: format!(
                "SetNamedSecurityInfoW(DACL_SECURITY_INFORMATION) returned 0x{status:08X} while \
                 writing the DACL for {} after removing SID {sid:?}'s ACEs",
                path.display()
            ),
        });
    }
    Ok(())
}

/// Reads back the mandatory-label RID on `path`, or `None` if there is no
/// SACL, no mandatory-label ACE, or the FFI fails.
///
/// Phase 117-29 WR-18: this used to be a standalone SACL walk duplicating
/// [`low_integrity_label_ace`]'s FFI logic, and unlike that function it never
/// picked up CR-01's `INHERIT_ONLY_ACE` rejection — its sole consumer,
/// [`is_low_integrity_compatible_dir`] (exported publicly as
/// `Sandbox::windows_supports_direct_writable_dir`), could report a
/// directory carrying only a structurally-inert inherit-only mandatory-label
/// ACE as label-compatible. Now delegates to `low_integrity_label_ace` (the
/// sole SACL reader for both call sites) and filters out `INHERIT_ONLY_ACE`
/// the same way CR-01's fix to that function does.
fn low_integrity_label_rid(path: &Path) -> Option<u32> {
    low_integrity_label_ace(path)
        .filter(|(_, _, flags)| (u32::from(*flags) & INHERIT_ONLY_ACE) == 0)
        .map(|(rid, _, _)| rid)
}

/// Reads back the mandatory-label ACE on `path`, returning
/// `Some((rid, mask, flags))` if a label is present, where `flags` is the
/// literal `header.AceFlags` byte (e.g. `INHERIT_ONLY_ACE`, `INHERITED_ACE`).
/// Returns `None` if the path has no SACL, no mandatory-label ACE, or the
/// FFI fails.
///
/// Companion to `try_set_mandatory_label` for verification in tests and for
/// the CLI's residue-equivalence predicate (`AppliedLabelsGuard`), which
/// needs `AceFlags` to distinguish a structurally-inert `INHERIT_ONLY_ACE`
/// from an effective one the OS actually evaluates.
#[must_use]
pub fn low_integrity_label_ace(path: &Path) -> Option<(u32, u32, u8)> {
    read_mandatory_label_ace(path).ok().flatten()
}

/// One mandatory-label ACE (`SYSTEM_MANDATORY_LABEL_ACE`) as read back from a
/// SACL: the integrity RID of its SID (e.g. `0x1000` for Low), its access
/// `mask` (`NO_WRITE_UP` and friends) and the literal `AceFlags` byte
/// (`INHERIT_ONLY_ACE`, `INHERITED_ACE`, ...).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MandatoryLabelAce {
    /// Last subauthority of the label SID (the integrity level RID).
    pub rid: u32,
    /// The ACE's access mask.
    pub mask: u32,
    /// The ACE header's `AceFlags` byte.
    pub flags: u8,
}

/// Walks EVERY ACE of `sacl` and returns every mandatory-label ACE, in ACL
/// order. Fail-closed: a `GetAce` failure, a null ACE or SID pointer, an ACE
/// that does not fit inside the ACL, a label ACE too short for its SID, or a
/// label SID with zero subauthorities is an `Err` naming `label`, never a
/// skipped ACE (R5-B-IN-01). A null `sacl` is "no SACL": `Ok(vec![])`.
///
/// # Safety
///
/// `sacl` must be null or point at a readable ACL whose first `AclSize` bytes
/// are valid for reads for the duration of the call.
#[cfg(target_os = "windows")]
unsafe fn label_aces_from_sacl(sacl: *const ACL, label: &Path) -> Result<Vec<MandatoryLabelAce>> {
    use windows_sys::Win32::Security::GetLengthSid;

    let malformed = |why: String| {
        NonoError::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!(
                "reading the mandatory label of {}: malformed SACL ({why})",
                label.display()
            ),
        ))
    };
    if sacl.is_null() {
        return Ok(Vec::new());
    }
    // SAFETY: the caller guarantees `sacl` points at a readable ACL header.
    let (ace_count, acl_size) = unsafe { ((*sacl).AceCount, usize::from((*sacl).AclSize)) };
    let acl_base = sacl as usize;
    let mut out = Vec::new();
    for index in 0..ace_count {
        let mut ace: *mut core::ffi::c_void = std::ptr::null_mut();
        let ok = unsafe {
            // SAFETY: `sacl` is a valid ACL pointer (caller contract); `ace`
            // is a live out-pointer. GetAce bounds the index by AceCount and
            // the ACE position by AclSize.
            GetAce(sacl, u32::from(index), &mut ace)
        };
        if ok == 0 {
            return Err(malformed(format!("GetAce failed for ACE {index}")));
        }
        if ace.is_null() {
            return Err(malformed(format!("GetAce returned a null ACE {index}")));
        }
        let offset = (ace as usize)
            .checked_sub(acl_base)
            .ok_or_else(|| malformed(format!("ACE {index} lies before the ACL")))?;
        let header_end = offset
            .checked_add(size_of::<ACE_HEADER>())
            .ok_or_else(|| malformed(format!("ACE {index} offset overflows")))?;
        if header_end > acl_size {
            return Err(malformed(format!(
                "ACE {index} header lies outside the ACL"
            )));
        }
        let header = unsafe {
            // SAFETY: GetAce returned this pointer and the header was just
            // shown to lie inside the ACL's AclSize bytes.
            &*(ace as *const ACE_HEADER)
        };
        let ace_size = usize::from(header.AceSize);
        let ace_end = offset
            .checked_add(ace_size)
            .ok_or_else(|| malformed(format!("ACE {index} size overflows")))?;
        if ace_size < size_of::<ACE_HEADER>() || ace_end > acl_size {
            return Err(malformed(format!(
                "ACE {index} (size {ace_size}) does not fit inside the ACL"
            )));
        }
        if u32::from(header.AceType) != SYSTEM_MANDATORY_LABEL_ACE_TYPE {
            continue;
        }
        // Header + Mask + the fixed part of a SID (revision, count, authority).
        let sid_offset = size_of::<ACE_HEADER>() + size_of::<u32>();
        if ace_size < sid_offset + 8 {
            return Err(malformed(format!(
                "label ACE {index} (size {ace_size}) is too short for a SID"
            )));
        }
        let label_ace = unsafe {
            // SAFETY: AceType checked above and the ACE's AceSize bytes lie
            // inside the ACL, covering the header, Mask and SID header.
            &*(ace as *const SYSTEM_MANDATORY_LABEL_ACE)
        };
        let mask = label_ace.Mask;
        let sid: windows_sys::Win32::Security::PSID =
            (&label_ace.SidStart as *const u32).cast_mut().cast();
        if sid.is_null() {
            return Err(malformed(format!("label ACE {index} has a null SID")));
        }
        let subauthority_count = unsafe {
            // SAFETY: `sid` points at the SID header embedded in the label ACE,
            // inside the ACE's bounds (checked above).
            GetSidSubAuthorityCount(sid)
        };
        if subauthority_count.is_null() {
            return Err(malformed(format!(
                "label ACE {index}: GetSidSubAuthorityCount returned null"
            )));
        }
        let subauthority_count = unsafe {
            // SAFETY: just checked for non-null; it points into the SID header.
            *subauthority_count
        };
        if subauthority_count == 0 {
            return Err(malformed(format!(
                "label ACE {index} SID has zero subauthorities"
            )));
        }
        // SAFETY: the SID header (8 bytes) lies inside the ACE (checked above),
        // so GetLengthSid reads only the subauthority count it needs.
        let sid_len = usize::try_from(unsafe { GetLengthSid(sid) })
            .map_err(|_| malformed(format!("label ACE {index} SID length overflows")))?;
        if sid_offset
            .checked_add(sid_len)
            .is_none_or(|end| end > ace_size)
        {
            return Err(malformed(format!(
                "label ACE {index} SID (length {sid_len}) overruns the ACE (size {ace_size})"
            )));
        }
        let rid = unsafe {
            // SAFETY: the SID has at least one subauthority and its full length
            // lies inside the ACE, so the last subauthority pointer is valid.
            GetSidSubAuthority(sid, u32::from(subauthority_count) - 1)
        };
        if rid.is_null() {
            return Err(malformed(format!(
                "label ACE {index}: GetSidSubAuthority returned null"
            )));
        }
        let rid = unsafe {
            // SAFETY: just checked for non-null; it points into the ACE buffer.
            *rid
        };
        out.push(MandatoryLabelAce {
            rid,
            mask,
            flags: header.AceFlags,
        });
    }
    Ok(out)
}

/// Reads EVERY mandatory-label ACE of the object behind the open file `file`,
/// BY HANDLE (`GetSecurityInfo(LABEL_SECURITY_INFORMATION)`), so the answer is
/// about the exact object the caller holds open. `label` names the object in
/// errors only. The handle needs `READ_CONTROL` (both
/// [`open_directory_holding`] and [`open_directory_no_follow_read`] have it).
///
/// `Ok(vec![])` means the label was READ and there is none.
///
/// # Errors
///
/// `NonoError::Io` whose text says "reading the mandatory label of ..." when
/// the label cannot be read or any ACE is malformed. Never `LabelApplyFailed`.
#[cfg(target_os = "windows")]
pub fn mandatory_label_aces_of_file(
    file: &std::fs::File,
    label: &Path,
) -> Result<Vec<MandatoryLabelAce>> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Security::Authorization::GetSecurityInfo;

    let mut sacl: *mut ACL = std::ptr::null_mut();
    let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
    let status = unsafe {
        // SAFETY: `file` owns a valid open handle for the duration of the
        // call; out-pointers are live; on success the SD is freed by
        // `_sd_guard` and `sacl` points into it.
        GetSecurityInfo(
            file.as_raw_handle() as HANDLE,
            SE_FILE_OBJECT,
            LABEL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut sacl,
            &mut sd,
        )
    };
    if status != 0 {
        return Err(reading_status_error(
            &format!("the mandatory label of {}", label.display()),
            status,
        ));
    }
    let _sd_guard = OwnedSecurityDescriptor(sd);
    // SAFETY: `sacl` is null or points into the self-relative SD owned by
    // `_sd_guard`, alive across this call.
    unsafe { label_aces_from_sacl(sacl, label) }
}

/// Fail-closed variant of [`low_integrity_label_ace`]: `Ok(None)` only when
/// the label was READ and there is no SACL or no mandatory-label ACE; a
/// failed read (`GetNamedSecurityInfoW` error) or a malformed ACE is `Err`,
/// never "no label". Returns the FIRST mandatory-label ACE; every ACE is
/// walked and checked ([`mandatory_label_aces_of_file`] returns all of them,
/// by handle).
///
/// Phase 126.1 plan 46: the receipt-sink shape check must not mistake an
/// unreadable label for an absent one. Plan 54 (R5-B-IN-01, R5-B-IN-03): a
/// malformed ACE is no longer skipped, and a read failure is `NonoError::Io`
/// with "reading the mandatory label of <path>", not `LabelApplyFailed`.
///
/// # Errors
///
/// `NonoError::Io` when the label cannot be read or an ACE is malformed.
pub fn read_mandatory_label_ace(path: &Path) -> Result<Option<(u32, u32, u8)>> {
    let wide_path: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut sacl: *mut ACL = std::ptr::null_mut();
    let mut security_descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();

    let status = unsafe {
        // SAFETY: `wide_path` is a valid nul-terminated UTF-16 buffer; the
        // output pointers refer to live local storage for the duration of the
        // call. On success, the SD is freed by OwnedSecurityDescriptor's Drop.
        GetNamedSecurityInfoW(
            wide_path.as_ptr(),
            SE_FILE_OBJECT,
            LABEL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut sacl,
            &mut security_descriptor,
        )
    };
    if status != 0 {
        return Err(reading_status_error(
            &format!("the mandatory label of {}", path.display()),
            status,
        ));
    }
    let _sd_guard = OwnedSecurityDescriptor(security_descriptor);
    // SAFETY: `sacl` is null or points into the SD owned by `_sd_guard`,
    // alive across this call.
    let aces = unsafe { label_aces_from_sacl(sacl, path) }?;
    Ok(aces.first().map(|ace| (ace.rid, ace.mask, ace.flags)))
}

/// Reads back the **effective** mandatory-label ACE on `path`, returning
/// `Some((rid, mask))` if one is present. Returns `None` if the path has no
/// SACL, no mandatory-label ACE, the ACE is structurally inert, or the FFI
/// fails.
///
/// Thin wrapper over [`low_integrity_label_ace`] that drops the `AceFlags`
/// byte for callers that only need `(rid, mask)`. Companion to
/// `try_set_mandatory_label` for verification in tests.
///
/// # `INHERIT_ONLY_ACE` rejection (Phase 117-43, WR-25)
///
/// Applies the same CR-01 filter as [`low_integrity_label_rid`] — see that
/// function for why an inherit-only mandatory-label ACE is not a label on the
/// object it sits on. This wrapper previously discarded `flags` entirely, so
/// an inert ACE was indistinguishable from an effective one at the **public
/// API boundary**, where external consumers (`bindings/c`, `nono-py`,
/// `nono-ts`) inherit the behaviour and never see `AceFlags` to filter it
/// themselves.
///
/// WR-18's ledger row claimed the workspace had "exactly two" label readers
/// and both were hardened. The independent re-enumeration for WR-25 found one
/// SACL walk and THREE production consumers, of which this was the unhardened
/// third.
///
/// Callers needing the raw ACE, inert or not, should use
/// [`low_integrity_label_ace`] directly.
#[must_use]
pub fn low_integrity_label_and_mask(path: &Path) -> Option<(u32, u32)> {
    low_integrity_label_ace(path)
        .filter(|(_, _, flags)| (u32::from(*flags) & INHERIT_ONLY_ACE) == 0)
        .map(|(rid, mask, _flags)| (rid, mask))
}

#[must_use]
pub fn is_low_integrity_compatible_dir(path: &Path) -> bool {
    let canonical = path.canonicalize().ok();
    let normalized = canonical
        .as_ref()
        .map(|path| normalize_windows_path(path))
        .unwrap_or_else(|| normalize_windows_path(path));

    if low_integrity_runtime_prefixes()
        .into_iter()
        .any(|prefix| windows_paths_start_with_case_insensitive(&normalized, &prefix))
    {
        return true;
    }

    canonical
        .as_deref()
        .and_then(low_integrity_label_rid)
        .is_some_and(|rid| rid <= SECURITY_MANDATORY_LOW_RID as u32)
}

#[must_use]
pub fn compile_filesystem_policy(caps: &CapabilitySet) -> WindowsFilesystemPolicy {
    let mut rules = Vec::new();
    let mut unsupported: Vec<crate::sandbox::WindowsUnsupportedIssue> = Vec::new();

    for cap in caps.fs_capabilities() {
        // Phase 21: single-file grants (any mode) and write-only directory grants
        // are now enforced via per-path SYSTEM_MANDATORY_LABEL_ACE (see
        // `try_set_mandatory_label` + `label_mask_for_access_mode`). All three
        // AccessMode variants x both path kinds (file/dir) compile to a
        // WindowsFilesystemRule; no branch emits `unsupported`.
        //
        // The WindowsUnsupportedIssueKind::SingleFileGrant and
        // WriteOnlyDirectoryGrant variants are retained in the enum as reserved
        // shapes for future unsupported cases (D-06 defers enum retirement).
        rules.push(WindowsFilesystemRule {
            path: normalize_windows_path(&cap.resolved),
            access: cap.access,
            is_file: cap.is_file,
            source: cap.source.clone(),
        });
    }

    rules.sort_by(|a, b| a.path.cmp(&b.path));
    rules.dedup_by(|left, right| {
        left.path == right.path
            && left.access == right.access
            && left.is_file == right.is_file
            && left.source == right.source
    });

    unsupported.sort_by(|left, right| {
        left.kind
            .cmp(&right.kind)
            .then_with(|| left.path.cmp(&right.path))
    });
    unsupported.dedup();

    WindowsFilesystemPolicy { rules, unsupported }
}

/// Validate that the Windows filesystem policy covers all paths required for
/// a confined launch: the wrapper executable, every declared interpreter the
/// wrapper will spawn, and (for user-intent-directory policies) the working
/// directory.
///
/// # Errors
///
/// Returns [`NonoError::UnsupportedPlatform`] if:
/// * The policy contains unsupported capability shapes.
/// * The wrapper program path is not covered (Read).
/// * Any interpreter path is not covered (Read) — this is the D-07 fail-secure
///   interpreter-coverage gate: nono will not launch a partially-confined engine.
/// * The working directory is outside the policy allowlist (user-intent rules).
///
/// This is the **single coverage chokepoint** — do NOT add a parallel gate.
/// All callers must pass the complete interpreter set; use an empty slice when
/// no interpreter coverage is required.
pub fn validate_launch_paths(
    policy: &WindowsFilesystemPolicy,
    program: &Path,
    current_dir: &Path,
    interpreters: &[std::path::PathBuf],
) -> Result<()> {
    if !policy.unsupported.is_empty() {
        return Err(NonoError::UnsupportedPlatform(format!(
            "Windows filesystem enforcement does not support this capability set yet ({}).",
            policy.unsupported_messages().join(", ")
        )));
    }

    if !policy.has_rules() {
        return Ok(());
    }

    let program = program
        .canonicalize()
        .unwrap_or_else(|_| program.to_path_buf());
    let program = normalize_windows_path(&program);

    if !policy.covers_path(&program, crate::AccessMode::Read) {
        // D-07: name the executable AND the least-privilege fix so the user can act.
        let parent_hint = launch_coverage_hint(&program);
        return Err(NonoError::UnsupportedPlatform(format!(
            "Windows filesystem policy does not cover the executable path required for launch: {}. \
             nono will not launch a partially-confined engine. Add coverage with `{parent_hint}` \
             or extend the profile's filesystem allow list.",
            program.display()
        )));
    }

    // D-07: coverage-check every declared interpreter the wrapper will spawn.
    // Reuses normalize_candidate_path (canon + normalize_windows_path) and
    // policy.covers_path (component-wise, case-insensitive — NEVER string
    // starts_with; see CLAUDE.md footgun #1).
    for interp in interpreters {
        let normalized = normalize_candidate_path(interp);
        if !policy.covers_path(&normalized, crate::AccessMode::Read) {
            // Name: (a) uncovered interpreter, (b) wrapper program, (c) fix.
            let parent_hint = launch_coverage_hint(&normalized);
            return Err(NonoError::UnsupportedPlatform(format!(
                "Windows filesystem policy does not cover the interpreter required for launch: {}. \
                 The wrapper program ({}) would spawn this interpreter, but it is outside the \
                 policy allowlist — nono will not launch a partially-confined engine. \
                 Add coverage with `{parent_hint}` or extend the profile's \
                 `windows_interpreters` coverage.",
                normalized.display(),
                program.display(),
            )));
        }
    }

    let current_dir = current_dir
        .canonicalize()
        .unwrap_or_else(|_| current_dir.to_path_buf());
    let current_dir = normalize_windows_path(&current_dir);
    if policy.has_user_intent_directory_rules() && !policy.covers_execution_dir(&current_dir) {
        return Err(NonoError::UnsupportedPlatform(
            "Windows cannot enforce the requested sandbox controls for this live run (execution directory outside supported allowlist). Use `nono run --dry-run ...` to validate policy, or rerun without those controls. This is an explicit Windows product-surface limitation, not a silent fallback."
                .to_string(),
        ));
    }

    Ok(())
}

fn extract_arg_path_candidate(arg: &str) -> Option<&str> {
    let candidate = if let Some((_, value)) = arg.split_once('=') {
        value
    } else {
        arg
    };

    let trimmed = candidate.trim_matches('"');
    if trimmed.is_empty() {
        return None;
    }

    let path = Path::new(trimmed);
    if path.is_absolute() {
        Some(trimmed)
    } else {
        None
    }
}

fn normalize_candidate_path(candidate: &Path) -> PathBuf {
    candidate
        .canonicalize()
        .map(|path| normalize_windows_path(&path))
        .unwrap_or_else(|_| normalize_windows_path(candidate))
}

fn validate_candidate_path(
    policy: &WindowsFilesystemPolicy,
    candidate: &Path,
    required: crate::AccessMode,
    description: &str,
) -> Result<()> {
    let normalized = normalize_candidate_path(candidate);
    if !policy.covers_path(&normalized, required) {
        return Err(NonoError::UnsupportedPlatform(format!(
            "Windows filesystem policy does not cover the {description} required for launch: {}",
            normalized.display()
        )));
    }
    Ok(())
}

fn validate_absolute_path_args(policy: &WindowsFilesystemPolicy, args: &[String]) -> Result<()> {
    if !policy.is_fully_supported() || !policy.has_rules() {
        return Ok(());
    }

    for arg in args {
        let Some(candidate) = extract_arg_path_candidate(arg) else {
            continue;
        };

        validate_candidate_path(
            policy,
            Path::new(candidate),
            crate::AccessMode::Read,
            "absolute path argument",
        )?;
    }

    Ok(())
}

fn resolve_relative_arg_path(current_dir: &Path, arg: &str) -> Option<PathBuf> {
    let candidate = arg.trim_matches('"');
    if candidate.is_empty() {
        return None;
    }
    if Path::new(candidate).is_absolute() {
        return Some(PathBuf::from(candidate));
    }
    if candidate.contains(['\\', '/']) || current_dir.join(candidate).exists() {
        return Some(current_dir.join(candidate));
    }
    None
}

fn split_powershell_command(command: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;

    for ch in command.chars() {
        match quote {
            Some(q) if ch == q => quote = None,
            Some(_) => current.push(ch),
            None if ch == '\'' || ch == '"' => quote = Some(ch),
            None if ch.is_whitespace() => {
                if !current.is_empty() {
                    tokens.push(std::mem::take(&mut current));
                }
            }
            None => current.push(ch),
        }
    }

    if !current.is_empty() {
        tokens.push(current);
    }

    tokens
}

fn first_named_value<'a>(tokens: &'a [String], names: &[&str]) -> Option<&'a str> {
    tokens.windows(2).find_map(|window| {
        let flag = window[0].to_ascii_lowercase();
        names.contains(&flag.as_str()).then_some(window[1].as_str())
    })
}

fn positional_values(tokens: &[String]) -> Vec<&str> {
    let mut values = Vec::new();
    let mut skip_next = false;

    for token in tokens.iter().skip(1) {
        if skip_next {
            skip_next = false;
            continue;
        }
        if token.starts_with('-') {
            skip_next = true;
            continue;
        }
        values.push(token.as_str());
    }

    values
}

fn validate_powershell_tokens(
    policy: &WindowsFilesystemPolicy,
    tokens: &[String],
    current_dir: &Path,
) -> Result<()> {
    let Some(command) = tokens.first() else {
        return Ok(());
    };

    let command = command.to_ascii_lowercase();
    match command.as_str() {
        "get-content" | "gc" | "cat" | "type" => {
            if let Some(path) = first_named_value(tokens, &["-path", "-literalpath"]) {
                if let Some(candidate) = resolve_relative_arg_path(current_dir, path) {
                    validate_candidate_path(
                        policy,
                        &candidate,
                        crate::AccessMode::Read,
                        "PowerShell file argument",
                    )?;
                }
            } else {
                for value in positional_values(tokens) {
                    if let Some(candidate) = resolve_relative_arg_path(current_dir, value) {
                        validate_candidate_path(
                            policy,
                            &candidate,
                            crate::AccessMode::Read,
                            "PowerShell file argument",
                        )?;
                    }
                }
            }
        }
        "set-content" | "sc" | "add-content" | "ac" | "out-file" => {
            let names = if command == "out-file" {
                &["-filepath"][..]
            } else {
                &["-path", "-literalpath"][..]
            };
            if let Some(path) = first_named_value(tokens, names) {
                if let Some(candidate) = resolve_relative_arg_path(current_dir, path) {
                    validate_candidate_path(
                        policy,
                        &candidate,
                        crate::AccessMode::Write,
                        "PowerShell write target",
                    )?;
                }
            } else if let Some(value) = positional_values(tokens).first() {
                if let Some(candidate) = resolve_relative_arg_path(current_dir, value) {
                    validate_candidate_path(
                        policy,
                        &candidate,
                        crate::AccessMode::Write,
                        "PowerShell write target",
                    )?;
                }
            }
        }
        "copy-item" | "cp" | "copy" | "move-item" | "mv" | "move" => {
            if let Some(path) = first_named_value(tokens, &["-path", "-literalpath"]) {
                if let Some(candidate) = resolve_relative_arg_path(current_dir, path) {
                    validate_candidate_path(
                        policy,
                        &candidate,
                        crate::AccessMode::Read,
                        "PowerShell source path",
                    )?;
                }
            }
            if let Some(dest) = first_named_value(tokens, &["-destination"]) {
                if let Some(candidate) = resolve_relative_arg_path(current_dir, dest) {
                    validate_candidate_path(
                        policy,
                        &candidate,
                        crate::AccessMode::Write,
                        "PowerShell destination path",
                    )?;
                }
            } else {
                let values = positional_values(tokens);
                if let Some(path) = values.first() {
                    if let Some(candidate) = resolve_relative_arg_path(current_dir, path) {
                        validate_candidate_path(
                            policy,
                            &candidate,
                            crate::AccessMode::Read,
                            "PowerShell source path",
                        )?;
                    }
                }
                if let Some(dest) = values.get(1) {
                    if let Some(candidate) = resolve_relative_arg_path(current_dir, dest) {
                        validate_candidate_path(
                            policy,
                            &candidate,
                            crate::AccessMode::Write,
                            "PowerShell destination path",
                        )?;
                    }
                }
            }
        }
        "remove-item" | "ri" | "rm" | "del" | "erase" | "new-item" | "ni" | "rename-item"
        | "rni" => {
            if let Some(path) = first_named_value(tokens, &["-path", "-literalpath"]) {
                if let Some(candidate) = resolve_relative_arg_path(current_dir, path) {
                    validate_candidate_path(
                        policy,
                        &candidate,
                        crate::AccessMode::Write,
                        "PowerShell filesystem mutation path",
                    )?;
                }
            } else {
                for value in positional_values(tokens) {
                    if let Some(candidate) = resolve_relative_arg_path(current_dir, value) {
                        validate_candidate_path(
                            policy,
                            &candidate,
                            crate::AccessMode::Write,
                            "PowerShell filesystem mutation path",
                        )?;
                    }
                }
            }
        }
        _ => {}
    }

    Ok(())
}

fn validate_powershell_args(
    policy: &WindowsFilesystemPolicy,
    args: &[String],
    current_dir: &Path,
) -> Result<()> {
    let mut i = 0;
    while i < args.len() {
        let flag = args[i].to_ascii_lowercase();
        match flag.as_str() {
            "-file" | "-f" => {
                if let Some(path) = args.get(i + 1) {
                    if let Some(candidate) = resolve_relative_arg_path(current_dir, path) {
                        validate_candidate_path(
                            policy,
                            &candidate,
                            crate::AccessMode::Read,
                            "PowerShell script path",
                        )?;
                    }
                }
                i += 2;
            }
            "-command" | "-c" => {
                if let Some(command) = args.get(i + 1) {
                    let tokens = split_powershell_command(command);
                    validate_powershell_tokens(policy, &tokens, current_dir)?;
                }
                i += 2;
            }
            _ => i += 1,
        }
    }

    Ok(())
}

fn validate_cmd_builtin_args(
    policy: &WindowsFilesystemPolicy,
    args: &[String],
    current_dir: &Path,
) -> Result<()> {
    if args.len() < 3 {
        return Ok(());
    }
    let switch = args[0].to_ascii_lowercase();
    if switch != "/c" && switch != "/k" {
        return Ok(());
    }

    let builtin = args[1].to_ascii_lowercase();
    match builtin.as_str() {
        "type" | "more" => {
            for arg in &args[2..] {
                if let Some(candidate) = resolve_relative_arg_path(current_dir, arg) {
                    validate_candidate_path(
                        policy,
                        &candidate,
                        crate::AccessMode::Read,
                        "file argument",
                    )?;
                }
            }
        }
        "copy" | "move" => {
            if let Some(source) = args
                .get(2)
                .and_then(|arg| resolve_relative_arg_path(current_dir, arg))
            {
                validate_candidate_path(
                    policy,
                    &source,
                    crate::AccessMode::Read,
                    "source path argument",
                )?;
            }
            if let Some(dest) = args
                .get(3)
                .and_then(|arg| resolve_relative_arg_path(current_dir, arg))
            {
                validate_candidate_path(
                    policy,
                    &dest,
                    crate::AccessMode::Write,
                    "destination path argument",
                )?;
            }
        }
        "del" | "erase" | "mkdir" | "md" | "rmdir" | "rd" | "ren" | "rename" => {
            for arg in &args[2..] {
                if let Some(candidate) = resolve_relative_arg_path(current_dir, arg) {
                    validate_candidate_path(
                        policy,
                        &candidate,
                        crate::AccessMode::Write,
                        "filesystem mutation argument",
                    )?;
                }
            }
        }
        _ => {}
    }

    Ok(())
}

fn validate_script_host_args(
    policy: &WindowsFilesystemPolicy,
    args: &[String],
    current_dir: &Path,
) -> Result<()> {
    let mut script_index = None;
    for (index, arg) in args.iter().enumerate() {
        if arg.starts_with("//") || arg.starts_with('/') {
            continue;
        }
        script_index = Some(index);
        break;
    }

    let Some(script_index) = script_index else {
        return Ok(());
    };

    if let Some(script_path) = args.get(script_index) {
        if let Some(candidate) = resolve_relative_arg_path(current_dir, script_path) {
            validate_candidate_path(
                policy,
                &candidate,
                crate::AccessMode::Read,
                "Windows Script Host script path",
            )?;
        }
    }

    for arg in &args[script_index + 1..] {
        if let Some(candidate) = resolve_relative_arg_path(current_dir, arg) {
            let required = if candidate.exists() {
                crate::AccessMode::Read
            } else {
                crate::AccessMode::Write
            };
            validate_candidate_path(
                policy,
                &candidate,
                required,
                "Windows Script Host path argument",
            )?;
        }
    }

    Ok(())
}

fn validate_findstr_args(
    policy: &WindowsFilesystemPolicy,
    args: &[String],
    current_dir: &Path,
) -> Result<()> {
    let mut file_args = Vec::new();
    let mut seen_pattern = false;

    for arg in args {
        if arg.starts_with('/') {
            continue;
        }
        if !seen_pattern {
            seen_pattern = true;
            continue;
        }
        file_args.push(arg.as_str());
    }

    for arg in file_args {
        if let Some(candidate) = resolve_relative_arg_path(current_dir, arg) {
            validate_candidate_path(
                policy,
                &candidate,
                crate::AccessMode::Read,
                "findstr file argument",
            )?;
        }
    }

    Ok(())
}

fn validate_fc_args(
    policy: &WindowsFilesystemPolicy,
    args: &[String],
    current_dir: &Path,
) -> Result<()> {
    let mut file_args = Vec::new();

    for arg in args {
        if arg.starts_with('/') {
            continue;
        }
        file_args.push(arg.as_str());
        if file_args.len() == 2 {
            break;
        }
    }

    for arg in file_args {
        if let Some(candidate) = resolve_relative_arg_path(current_dir, arg) {
            validate_candidate_path(
                policy,
                &candidate,
                crate::AccessMode::Read,
                "fc file argument",
            )?;
        }
    }

    Ok(())
}

fn validate_find_args(
    policy: &WindowsFilesystemPolicy,
    args: &[String],
    current_dir: &Path,
) -> Result<()> {
    let mut file_args = Vec::new();
    let mut seen_pattern = false;

    for arg in args {
        if arg.starts_with('/') {
            continue;
        }
        if !seen_pattern {
            seen_pattern = true;
            continue;
        }
        file_args.push(arg.as_str());
    }

    for arg in file_args {
        if let Some(candidate) = resolve_relative_arg_path(current_dir, arg) {
            validate_candidate_path(
                policy,
                &candidate,
                crate::AccessMode::Read,
                "find file argument",
            )?;
        }
    }

    Ok(())
}

fn validate_comp_args(
    policy: &WindowsFilesystemPolicy,
    args: &[String],
    current_dir: &Path,
) -> Result<()> {
    let mut file_args = Vec::new();

    for arg in args {
        if arg.starts_with('/') {
            continue;
        }
        file_args.push(arg.as_str());
        if file_args.len() == 2 {
            break;
        }
    }

    for arg in file_args {
        if let Some(candidate) = resolve_relative_arg_path(current_dir, arg) {
            validate_candidate_path(
                policy,
                &candidate,
                crate::AccessMode::Read,
                "comp file argument",
            )?;
        }
    }

    Ok(())
}

pub fn validate_command_args(
    policy: &WindowsFilesystemPolicy,
    resolved_program: &Path,
    args: &[String],
    current_dir: &Path,
) -> Result<()> {
    validate_absolute_path_args(policy, args)?;

    let program_name = resolved_program
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();

    match program_name.as_str() {
        "cmd.exe" | "cmd" => validate_cmd_builtin_args(policy, args, current_dir),
        "powershell.exe" | "powershell" | "pwsh.exe" | "pwsh" => {
            validate_powershell_args(policy, args, current_dir)
        }
        "cscript.exe" | "cscript" | "wscript.exe" | "wscript" => {
            validate_script_host_args(policy, args, current_dir)
        }
        "find.exe" | "find" => validate_find_args(policy, args, current_dir),
        "findstr.exe" | "findstr" => validate_findstr_args(policy, args, current_dir),
        "comp.exe" | "comp" => validate_comp_args(policy, args, current_dir),
        "fc.exe" | "fc" => validate_fc_args(policy, args, current_dir),
        "xcopy.exe" | "xcopy" => {
            if let Some(source) = args
                .first()
                .and_then(|arg| resolve_relative_arg_path(current_dir, arg))
            {
                validate_candidate_path(
                    policy,
                    &source,
                    crate::AccessMode::Read,
                    "xcopy source path",
                )?;
            }
            if let Some(dest) = args
                .get(1)
                .and_then(|arg| resolve_relative_arg_path(current_dir, arg))
            {
                validate_candidate_path(
                    policy,
                    &dest,
                    crate::AccessMode::Write,
                    "xcopy destination path",
                )?;
            }
            Ok(())
        }
        "robocopy.exe" | "robocopy" => {
            if let Some(source) = args
                .first()
                .and_then(|arg| resolve_relative_arg_path(current_dir, arg))
            {
                validate_candidate_path(
                    policy,
                    &source,
                    crate::AccessMode::Read,
                    "robocopy source path",
                )?;
            }
            if let Some(dest) = args
                .get(1)
                .and_then(|arg| resolve_relative_arg_path(current_dir, arg))
            {
                validate_candidate_path(
                    policy,
                    &dest,
                    crate::AccessMode::Write,
                    "robocopy destination path",
                )?;
            }
            Ok(())
        }
        "more.com" | "more" => {
            for arg in args {
                if let Some(candidate) = resolve_relative_arg_path(current_dir, arg) {
                    validate_candidate_path(
                        policy,
                        &candidate,
                        crate::AccessMode::Read,
                        "file argument",
                    )?;
                }
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

#[must_use]
pub fn runtime_state_dir(policy: &WindowsFilesystemPolicy, current_dir: &Path) -> Option<PathBuf> {
    if !policy.unsupported.is_empty() {
        return None;
    }

    let current_dir = current_dir
        .canonicalize()
        .unwrap_or_else(|_| current_dir.to_path_buf());
    let current_dir = normalize_windows_path(&current_dir);

    let user_intent_writable_rule = |rule: &crate::sandbox::WindowsFilesystemRule| {
        rule.source.is_user_intent() && rule.access.contains(crate::AccessMode::Write)
    };

    if policy.rules.iter().any(user_intent_writable_rule)
        && policy.covers_writable_directory_path(&current_dir)
    {
        return Some(current_dir);
    }

    policy
        .rules
        .iter()
        .find(|rule| !rule.is_file && user_intent_writable_rule(rule))
        .map(|rule| rule.path.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AccessMode, CapabilitySet, CapabilitySource, FsCapability, IpcMode, NetworkMode};
    use std::process::Command;
    use tempfile::tempdir;

    // Avoid relative-path `Command::new("<tool>")` for OS utilities — path-
    // hijack hazard on Windows. Resolve via `%SystemRoot%\System32\<tool>.exe`
    // with the same fallback chain used elsewhere in the codebase.
    fn system32_exe(name: &str) -> PathBuf {
        let system_root = std::env::var_os("SystemRoot")
            .or_else(|| std::env::var_os("windir"))
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        system_root.join("System32").join(format!("{name}.exe"))
    }

    fn try_create_symlink_file(link: &Path, target: &Path) -> bool {
        match std::os::windows::fs::symlink_file(target, link) {
            Ok(()) => true,
            Err(err) => {
                eprintln!("skipping symlink escape test because symlink creation failed: {err}");
                false
            }
        }
    }

    fn try_create_junction(link: &Path, target: &Path) -> bool {
        let Ok(output) = Command::new(system32_exe("cmd"))
            .args([
                "/c",
                "mklink",
                "/J",
                &link.to_string_lossy(),
                &target.to_string_lossy(),
            ])
            .output()
        else {
            eprintln!("skipping junction escape test because cmd/mklink is unavailable");
            return false;
        };

        if output.status.success() {
            true
        } else {
            eprintln!(
                "skipping junction escape test because mklink /J failed: {}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            false
        }
    }

    fn try_set_low_integrity_label(path: &Path) -> bool {
        let Ok(output) = Command::new(system32_exe("icacls"))
            .arg(path)
            .args(["/setintegritylevel", "(OI)(CI)L"])
            .output()
        else {
            eprintln!("skipping low-integrity label test because icacls is unavailable");
            return false;
        };

        if output.status.success() {
            true
        } else {
            eprintln!(
                "skipping low-integrity label test because icacls failed: {}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            false
        }
    }

    #[test]
    fn support_info_reports_supported_status_for_promoted_subset_contract() {
        let info = support_info();
        assert!(is_supported());
        assert!(info.is_supported);
        assert_eq!(info.status, SupportStatus::Supported);
        assert_eq!(info.platform, "windows");
        // details string must be non-empty and not mention "partial"
        assert!(!info.details.is_empty());
        assert!(!info.details.to_ascii_lowercase().contains("partial"));
    }

    #[test]
    fn label_mask_for_access_mode_read_denies_write_and_execute_up() {
        let mask = label_mask_for_access_mode(crate::AccessMode::Read);
        assert_eq!(
            mask,
            SYSTEM_MANDATORY_LABEL_NO_WRITE_UP | SYSTEM_MANDATORY_LABEL_NO_EXECUTE_UP,
            "Read mode must deny WRITE_UP and EXECUTE_UP; got 0x{mask:X}"
        );
    }

    #[test]
    fn label_mask_for_access_mode_write_denies_read_and_execute_up() {
        let mask = label_mask_for_access_mode(crate::AccessMode::Write);
        assert_eq!(
            mask,
            SYSTEM_MANDATORY_LABEL_NO_READ_UP | SYSTEM_MANDATORY_LABEL_NO_EXECUTE_UP,
            "Write mode must deny READ_UP and EXECUTE_UP; got 0x{mask:X}"
        );
    }

    #[test]
    fn label_mask_for_access_mode_read_write_denies_only_execute_up() {
        let mask = label_mask_for_access_mode(crate::AccessMode::ReadWrite);
        assert_eq!(
            mask, SYSTEM_MANDATORY_LABEL_NO_EXECUTE_UP,
            "ReadWrite mode must deny only EXECUTE_UP; got 0x{mask:X}"
        );
    }

    #[test]
    fn apply_accepts_minimal_supported_windows_subset() {
        let dir = tempdir().expect("tempdir");
        let caps = CapabilitySet::new()
            .allow_path(dir.path(), AccessMode::Read)
            .expect("allow path");
        assert!(apply(&caps).is_ok());
    }

    #[test]
    fn apply_accepts_network_blocked_capability_set() {
        let caps = CapabilitySet::new().set_network_mode(NetworkMode::Blocked);
        assert!(apply(&caps).is_ok());
    }

    #[test]
    fn compile_filesystem_policy_emits_rule_for_single_file_read_grant() {
        let dir = tempdir().expect("tempdir");
        let file = dir.path().join("note.txt");
        std::fs::write(&file, "x").expect("write file");
        let mut caps = CapabilitySet::new();
        caps.add_fs(FsCapability::new_file(&file, AccessMode::Read).expect("file cap"));
        let policy = compile_filesystem_policy(&caps);
        assert_eq!(
            policy.unsupported.len(),
            0,
            "single-file read grant must not emit unsupported entry"
        );
        assert_eq!(
            policy.rules.len(),
            1,
            "single-file read grant must emit one rule"
        );
        let rule = &policy.rules[0];
        assert!(rule.is_file, "rule must carry is_file=true");
        assert_eq!(rule.access, AccessMode::Read);
    }

    #[test]
    fn compile_filesystem_policy_emits_rule_for_single_file_write_grant() {
        let dir = tempdir().expect("tempdir");
        let file = dir.path().join("note.txt");
        std::fs::write(&file, "x").expect("write file");
        let mut caps = CapabilitySet::new();
        caps.add_fs(FsCapability::new_file(&file, AccessMode::Write).expect("file cap"));
        let policy = compile_filesystem_policy(&caps);
        assert_eq!(policy.unsupported.len(), 0);
        assert_eq!(policy.rules.len(), 1);
        assert!(policy.rules[0].is_file);
        assert_eq!(policy.rules[0].access, AccessMode::Write);
    }

    #[test]
    fn compile_filesystem_policy_emits_rule_for_single_file_read_write_grant() {
        let dir = tempdir().expect("tempdir");
        let file = dir.path().join("note.txt");
        std::fs::write(&file, "x").expect("write file");
        let mut caps = CapabilitySet::new();
        caps.add_fs(FsCapability::new_file(&file, AccessMode::ReadWrite).expect("file cap"));
        let policy = compile_filesystem_policy(&caps);
        assert_eq!(policy.unsupported.len(), 0);
        assert_eq!(policy.rules.len(), 1);
        assert!(policy.rules[0].is_file);
        assert_eq!(policy.rules[0].access, AccessMode::ReadWrite);
    }

    #[test]
    fn compile_filesystem_policy_emits_rule_for_write_only_directory_grant() {
        let dir = tempdir().expect("tempdir");
        let mut caps = CapabilitySet::new();
        caps.add_fs(FsCapability::new_dir(dir.path(), AccessMode::Write).expect("dir cap"));
        let policy = compile_filesystem_policy(&caps);
        assert_eq!(
            policy.unsupported.len(),
            0,
            "write-only dir grant must not emit unsupported entry"
        );
        assert_eq!(policy.rules.len(), 1);
        assert!(!policy.rules[0].is_file);
        assert_eq!(policy.rules[0].access, AccessMode::Write);
    }

    #[test]
    fn apply_accepts_single_file_grant_and_labels_low_integrity() {
        // Phase 21: single-file grants in all three access modes are now enforced
        // via per-file mandatory-label ACE. This test replaces the pre-phase-21
        // rejection test (apply_rejects_unsupported_single_file_grant).
        let dir = tempdir().expect("tempdir");
        let file = dir.path().join("note.txt");
        std::fs::write(&file, "x").expect("write file");
        let mut caps = CapabilitySet::new();
        caps.add_fs(FsCapability::new_file(&file, AccessMode::Read).expect("file cap"));
        apply(&caps).expect("Phase 21: single-file read grant must be accepted");
        let (rid, mask) = low_integrity_label_and_mask(&file)
            .expect("Phase 21: apply() must leave a mandatory-label ACE on the granted file");
        assert_eq!(
            rid, SECURITY_MANDATORY_LOW_RID as u32,
            "label RID must be SECURITY_MANDATORY_LOW_RID; got 0x{rid:X}"
        );
        assert_eq!(
            mask,
            SYSTEM_MANDATORY_LABEL_NO_WRITE_UP | SYSTEM_MANDATORY_LABEL_NO_EXECUTE_UP,
            "Read mode label mask must be NO_WRITE_UP | NO_EXECUTE_UP; got 0x{mask:X}"
        );
    }

    #[test]
    fn apply_accepts_write_only_directory_grant_and_labels_low_integrity() {
        // Phase 21: write-only directory grants are now enforced via directory-scope
        // mandatory-label ACE with the NO_READ_UP mask. This test replaces the
        // pre-phase-21 rejection test (apply_rejects_unsupported_write_only_directory_grant).
        let dir = tempdir().expect("tempdir");
        let mut caps = CapabilitySet::new();
        caps.add_fs(FsCapability::new_dir(dir.path(), AccessMode::Write).expect("dir cap"));
        apply(&caps).expect("Phase 21: write-only directory grant must be accepted");
        let (rid, mask) = low_integrity_label_and_mask(dir.path())
            .expect("Phase 21: apply() must leave a mandatory-label ACE on the granted directory");
        assert_eq!(
            rid, SECURITY_MANDATORY_LOW_RID as u32,
            "label RID must be SECURITY_MANDATORY_LOW_RID; got 0x{rid:X}"
        );
        assert_eq!(
            mask,
            SYSTEM_MANDATORY_LABEL_NO_READ_UP | SYSTEM_MANDATORY_LABEL_NO_EXECUTE_UP,
            "Write mode label mask must be NO_READ_UP | NO_EXECUTE_UP; got 0x{mask:X}"
        );
    }

    #[test]
    fn single_file_grant_does_not_label_parent_directory() {
        // Phase 21 Plan 21-05 silent-degradation regression test (CONTEXT.md § specifics).
        // Guards the I-01 fail-closed invariant: single-file grants must NEVER silently
        // degrade into a parent-directory grant. Future refactors that accidentally
        // route single-file grants through a parent-directory label path will fail this
        // test — the parent directory's integrity-label RID must be unchanged across
        // apply(), while the granted file's RID must transition to SECURITY_MANDATORY_LOW_RID.
        let dir = tempdir().expect("tempdir");
        let file = dir.path().join("only-this.txt");
        std::fs::write(&file, "x").expect("write file");
        let parent_label_before = low_integrity_label_rid(dir.path());
        let mut caps = CapabilitySet::new();
        caps.add_fs(FsCapability::new_file(&file, AccessMode::Read).expect("file cap"));
        apply(&caps).expect("apply");
        let parent_label_after = low_integrity_label_rid(dir.path());
        assert_eq!(
            parent_label_before, parent_label_after,
            "single-file grant must not mutate parent directory's label"
        );
        // File itself should now be Low IL.
        assert_eq!(
            low_integrity_label_rid(&file),
            Some(SECURITY_MANDATORY_LOW_RID as u32),
            "granted file must carry Low IL label after apply"
        );
    }

    #[test]
    fn apply_labels_single_file_write_mode_with_correct_mask() {
        // Phase 21 Plan 21-05 per-mode mask integration test for Write mode on a FILE
        // (Read mode on a file is covered by apply_accepts_single_file_grant_and_labels_low_integrity;
        // Write mode on a DIRECTORY is covered by apply_accepts_write_only_directory_grant_and_labels_low_integrity).
        let dir = tempdir().expect("tempdir");
        let file = dir.path().join("note.txt");
        std::fs::write(&file, "x").expect("write file");
        let mut caps = CapabilitySet::new();
        caps.add_fs(FsCapability::new_file(&file, AccessMode::Write).expect("file cap"));
        apply(&caps).expect("Phase 21: single-file write grant must be accepted");
        let (rid, mask) = low_integrity_label_and_mask(&file)
            .expect("Phase 21: apply() must leave a mandatory-label ACE on the granted file");
        assert_eq!(rid, SECURITY_MANDATORY_LOW_RID as u32);
        assert_eq!(
            mask,
            SYSTEM_MANDATORY_LABEL_NO_READ_UP | SYSTEM_MANDATORY_LABEL_NO_EXECUTE_UP,
            "Write mode mask must be NO_READ_UP | NO_EXECUTE_UP per D-01; got 0x{mask:X}"
        );
    }

    #[test]
    fn apply_labels_single_file_read_write_mode_with_correct_mask() {
        // Phase 21 Plan 21-05 per-mode mask integration test for ReadWrite mode on a FILE.
        let dir = tempdir().expect("tempdir");
        let file = dir.path().join("note.txt");
        std::fs::write(&file, "x").expect("write file");
        let mut caps = CapabilitySet::new();
        caps.add_fs(FsCapability::new_file(&file, AccessMode::ReadWrite).expect("file cap"));
        apply(&caps).expect("Phase 21: single-file read-write grant must be accepted");
        let (rid, mask) = low_integrity_label_and_mask(&file)
            .expect("Phase 21: apply() must leave a mandatory-label ACE on the granted file");
        assert_eq!(rid, SECURITY_MANDATORY_LOW_RID as u32);
        assert_eq!(
            mask, SYSTEM_MANDATORY_LABEL_NO_EXECUTE_UP,
            "ReadWrite mode mask must be NO_EXECUTE_UP only per D-01; got 0x{mask:X}"
        );
    }

    /// Phase 126.1 plan 46: an unreadable label is an `Err` from the
    /// fail-closed reader, while the legacy reader still reports `None`; a
    /// readable unlabelled object is `Ok(None)` and a labelled one `Ok(Some)`.
    #[test]
    fn read_mandatory_label_ace_fails_closed_on_an_unreadable_path() {
        let dir = tempdir().expect("tempdir");
        let missing = dir.path().join("does-not-exist");
        assert!(read_mandatory_label_ace(&missing).is_err());
        assert!(low_integrity_label_ace(&missing).is_none());

        let file = dir.path().join("unlabelled.txt");
        std::fs::write(&file, "x").expect("write file");
        assert!(matches!(read_mandatory_label_ace(&file), Ok(None)));
        try_set_mandatory_label(&file, SYSTEM_MANDATORY_LABEL_NO_WRITE_UP)
            .expect("try_set_mandatory_label must succeed");
        let read = read_mandatory_label_ace(&file).expect("label readable");
        assert_eq!(read, low_integrity_label_ace(&file));
        assert!(read.is_some());
    }

    #[test]
    fn low_integrity_label_ace_reports_zero_flags_for_a_freshly_applied_label() {
        // CR-01 root-cause fix (Task 1): try_set_mandatory_label writes an SDDL
        // ACE with an EMPTY ACE-flags field (AceFlags == 0). This test plants
        // a label with try_set_mandatory_label and asserts the widened reader
        // reports flags == 0 for it, pinning the "nono's own ACE shape" baseline
        // the CLI residue-equivalence predicate (labels_guard.rs) relies on.
        let dir = tempdir().expect("tempdir");
        let file = dir.path().join("plant-and-read.txt");
        std::fs::write(&file, "x").expect("write file");
        let mask = SYSTEM_MANDATORY_LABEL_NO_WRITE_UP | SYSTEM_MANDATORY_LABEL_NO_EXECUTE_UP;
        try_set_mandatory_label(&file, mask).expect("try_set_mandatory_label must succeed");
        let (rid, read_mask, flags) = low_integrity_label_ace(&file)
            .expect("low_integrity_label_ace must find the just-planted label");
        assert_eq!(rid, SECURITY_MANDATORY_LOW_RID as u32);
        assert_eq!(read_mask, mask);
        assert_eq!(
            flags, 0,
            "try_set_mandatory_label's SDDL has an empty ACE-flags field; got 0x{flags:X}"
        );
        // The 2-tuple wrapper must agree with the 3-tuple reader for an
        // EFFECTIVE ACE. Phase 117-43 (WR-25) narrowed the wrapper: it now
        // also rejects INHERIT_ONLY_ACE, so it is no longer an unconditional
        // thin wrapper — see
        // `inherit_only_ace_is_rejected_by_low_integrity_label_and_mask`.
        // This fixture plants via `try_set_mandatory_label`, whose SDDL has an
        // empty ACE-flags field, so the filter is a no-op here.
        assert_eq!(
            low_integrity_label_and_mask(&file),
            Some((rid, read_mask)),
            "low_integrity_label_and_mask must agree with low_integrity_label_ace for an \
             effective (non-inherit-only) ACE"
        );
    }

    /// WR-25 (Phase 117-43): the public wrapper must reject a structurally
    /// inert `INHERIT_ONLY_ACE` mandatory label, matching
    /// `low_integrity_label_rid`'s CR-01 hardening.
    ///
    /// This is the public API boundary: `bindings/c`, `nono-py` and `nono-ts`
    /// consume this function and never see `AceFlags`, so they cannot apply
    /// the filter themselves. WR-18's ledger row claimed the workspace had
    /// exactly two label readers and both were hardened; the re-enumeration
    /// for WR-25 found one SACL walk and three production consumers, of which
    /// this was the unhardened third.
    #[test]
    fn inherit_only_ace_is_rejected_by_low_integrity_label_and_mask() {
        let dir = tempdir().expect("tempdir");
        let file = dir.path().join("inherit-only.txt");
        std::fs::write(&file, "x").expect("write file");
        let mask = SYSTEM_MANDATORY_LABEL_NO_WRITE_UP | SYSTEM_MANDATORY_LABEL_NO_EXECUTE_UP;

        // "OICIIO" = OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE | INHERIT_ONLY_ACE.
        plant_mandatory_label_with_flags(&file, mask, "OICIIO");

        // Non-vacuity: the SACL walk DOES see the ACE, and it IS inherit-only.
        // Without this, the assertion below could pass because nothing was
        // planted at all.
        let (rid, read_mask, flags) =
            low_integrity_label_ace(&file).expect("the planted inherit-only ACE must be readable");
        assert_eq!(rid, SECURITY_MANDATORY_LOW_RID as u32);
        assert_eq!(read_mask, mask);
        assert_ne!(
            u32::from(flags) & INHERIT_ONLY_ACE,
            0,
            "test precondition: the planted ACE must carry INHERIT_ONLY_ACE; got 0x{flags:X}"
        );

        assert_eq!(
            low_integrity_label_and_mask(&file),
            None,
            "WR-25: an inherit-only mandatory-label ACE is inert on the object it sits on and \
             must not be reported as an effective label by the public wrapper"
        );
    }

    /// WR-34 (Phase 117-43): the two `plant_mandatory_label_with_flags`
    /// helpers must keep planting the SAME ACE shape.
    ///
    /// The helper is duplicated across two crates because there is no shared
    /// test-support crate — `crates/nono/src/sandbox/windows.rs`'s copy carries
    /// a doc comment saying it was ported verbatim from `nono-cli`'s. CR-01 and
    /// WR-18's hardening is only meaningful if both crates' tests plant the
    /// identical ACE, and until this gate nothing failed when they drifted.
    ///
    /// # Why this gates the SDDL, not whole-body equality
    ///
    /// The plan's default route was a normalised whole-body comparison. The
    /// bodies have ALREADY diverged — 53 vs 61 normalised lines, differing from
    /// the first line — because the `nono-cli` copy declares its `use`
    /// statements inside the function while this one has some at module scope.
    /// A body-equality gate is therefore not implementable without first
    /// manufacturing equality, and would then be brittle against exactly that
    /// kind of harmless placement difference.
    ///
    /// What CR-01/WR-18 actually depend on is the ACE SHAPE, which is the SDDL
    /// string. Both construct it identically today; this pins that. A change to
    /// either crate's ACE shape without the matching change fails the build.
    #[test]
    fn plant_mandatory_label_helpers_plant_the_same_ace_shape() {
        const THIS_SRC: &str = include_str!("windows.rs");
        const CLI_GUARD_SRC: &str =
            include_str!("../../../nono-cli/src/exec_strategy_windows/labels_guard.rs");

        fn sddl_line(src: &str, label: &str) -> String {
            // Anchor on a line that DECLARES the fn, not any occurrence of its
            // name: `include_str!` pulls in this test, whose own scanning code
            // mentions the name in a string literal EARLIER in the file than
            // the real declaration (line ~3373 vs ~3544). A plain
            // `src.find("fn plant_...")` matches this test instead.
            let decl_line = src
                .lines()
                .position(|l| {
                    l.trim_start()
                        .starts_with("fn plant_mandatory_label_with_flags")
                })
                .unwrap_or_else(|| {
                    panic!(
                        "{label}: no `fn plant_mandatory_label_with_flags` DECLARATION found — \
                            if it moved or was consolidated into a shared test-support helper, \
                            update or retire this gate rather than deleting it"
                    )
                });
            // `split_inclusive('\n')` keeps the real terminator (LF or CRLF), so the
            // byte offset is exact on CRLF checkouts too.
            let fn_pos: usize = src
                .split_inclusive('\n')
                .take(decl_line)
                .map(str::len)
                .sum();
            // Scope to the helper's OWN brace-matched body. A fixed line window
            // is not safe: `include_str!` pulls in THIS test too, and an 80-line
            // window swept past the helper into this function's own scanning
            // code, which mentions the same literals — the gate then extracted
            // its own source line and failed on the non-vacuity check.
            let open = src[fn_pos..]
                .find('{')
                .unwrap_or_else(|| panic!("{label}: helper declaration has no body"));
            let body_start = fn_pos + open;
            let mut depth = 0usize;
            let mut body_end = body_start;
            for (off, ch) in src[body_start..].char_indices() {
                match ch {
                    '{' => depth += 1,
                    '}' => {
                        depth -= 1;
                        if depth == 0 {
                            body_end = body_start + off + 1;
                            break;
                        }
                    }
                    _ => {}
                }
            }
            assert!(
                body_end > body_start,
                "{label}: unbalanced braces in plant_mandatory_label_with_flags"
            );

            src[body_start..body_end]
                .lines()
                .find(|l| l.contains("format!(") && l.contains("S:(ML;"))
                .unwrap_or_else(|| {
                    panic!(
                        "{label}: no SDDL construction found in plant_mandatory_label_with_flags"
                    )
                })
                .trim()
                .to_string()
        }

        let nono_sddl = sddl_line(THIS_SRC, "crates/nono");
        let cli_sddl = sddl_line(CLI_GUARD_SRC, "crates/nono-cli");

        // Non-vacuity: this must be a real mandatory-label SDDL, not any
        // format! that happens to be named `sddl`.
        assert!(
            nono_sddl.contains("S:(ML;"),
            "the extracted SDDL must be a mandatory-label ACE: {nono_sddl}"
        );

        assert_eq!(
            nono_sddl, cli_sddl,
            "WR-34: the two plant_mandatory_label_with_flags helpers must plant the IDENTICAL \
             ACE shape. CR-01/WR-18's hardening is verified in both crates against fixtures \
             these helpers create, so a divergence silently makes one crate's regression tests \
             assert against an ACE the other never plants.\n  crates/nono:     {nono_sddl}\n  \
             crates/nono-cli: {cli_sddl}"
        );
    }

    /// WR-25 class gate (Phase 117-43): every consumer of the single SACL walk
    /// must filter `INHERIT_ONLY_ACE`.
    ///
    /// WR-18 closed this class by grep and its ledger row recorded the wrong
    /// count; WR-25 was the consumer that enumeration missed. This makes the
    /// enumeration mechanical, so the NEXT consumer added without the filter
    /// fails the build instead of depending on a reviewer repeating the grep.
    ///
    /// Scoped to PRODUCTION call sites. Test code legitimately reads the raw
    /// 3-tuple — `low_integrity_label_ace_reports_zero_flags_for_a_freshly_applied_label`
    /// and `inherit_only_ace_is_rejected_by_low_integrity_label_and_mask` both
    /// assert on `flags` directly, which is the whole point of the widened
    /// reader — so the scan stops at the test module. Using a line-exact
    /// `mod tests {` marker rather than `#[cfg(test)]`, which also occurs
    /// inside doc comments.
    #[test]
    fn every_low_integrity_label_ace_consumer_filters_inherit_only() {
        const THIS_SRC: &str = include_str!("windows.rs");
        const CLI_GUARD_SRC: &str =
            include_str!("../../../nono-cli/src/exec_strategy_windows/labels_guard.rs");

        /// Production half of a source file: everything before the line that
        /// is exactly `mod tests {`.
        fn production_half(src: &str) -> Vec<(usize, &str)> {
            src.lines()
                .enumerate()
                .take_while(|(_, line)| line.trim() != "mod tests {")
                .collect()
        }

        for (label, src) in [
            ("crates/nono/src/sandbox/windows.rs", THIS_SRC),
            (
                "crates/nono-cli/src/exec_strategy_windows/labels_guard.rs",
                CLI_GUARD_SRC,
            ),
        ] {
            let production = production_half(src);
            assert!(
                production.len() < src.lines().count(),
                "{label}: no line exactly `mod tests {{` found, so the whole file was treated as \
                 production — the marker changed and this gate's scoping is wrong"
            );

            let mut checked = 0usize;
            for (idx, line) in production {
                let trimmed = line.trim_start();
                // Skip the declaration and any doc/comment mention.
                if trimmed.starts_with("//") || trimmed.starts_with("pub fn ") {
                    continue;
                }
                if !line.contains("low_integrity_label_ace(") {
                    continue;
                }
                checked += 1;

                // Scope the check to the ENCLOSING FUNCTION, not a fixed line
                // window. The two production consumers have very different
                // shapes: `low_integrity_label_rid` chains `.filter(..)` on the
                // very next line, while `labels_guard.rs`'s residue predicate
                // stores into a local and applies the check ~20 lines later,
                // after a long explanatory comment. A fixed window either
                // false-positives on the second or is too loose to mean
                // anything.
                let is_fn_decl = |l: &str| {
                    let t = l.trim_start();
                    t.starts_with("fn ")
                        || t.starts_with("pub fn ")
                        || t.starts_with("pub(") && t.contains(" fn ")
                };
                let all: Vec<&str> = src.lines().collect();
                let fn_start = all[..=idx].iter().rposition(|l| is_fn_decl(l)).unwrap_or(0);
                let fn_end = all[idx + 1..]
                    .iter()
                    .position(|l| is_fn_decl(l))
                    .map_or(all.len(), |off| idx + 1 + off);
                let window: String = all[fn_start..fn_end].join("\n");
                assert!(
                    window.contains("INHERIT_ONLY_ACE"),
                    "WR-25: {label}:{} calls low_integrity_label_ace( without an \
                     INHERIT_ONLY_ACE filter within the same expression. Every consumer of the \
                     single SACL walk must reject a structurally-inert ACE — see \
                     low_integrity_label_rid for the canonical form.\nline: {}",
                    idx + 1,
                    line.trim()
                );
            }
            assert!(
                checked > 0,
                "found no low_integrity_label_ace( call sites in {label} — this gate has gone \
                 blind by construction; if the reader moved, move this gate with it"
            );
        }
    }

    /// Test-only helper (WR-18 regression coverage, Phase 117-29, ported
    /// verbatim from `nono-cli`'s `labels_guard.rs::plant_mandatory_label_with_flags`
    /// — it cannot be imported cross-crate as it is not `pub`): plants a
    /// `SYSTEM_MANDATORY_LABEL_ACE` on `path` with a caller-supplied SDDL
    /// ace-flags string (e.g. `"OICIIO"` for `INHERIT_ONLY_ACE` plus
    /// object/container inherit), bypassing `try_set_mandatory_label` (which
    /// always writes an EMPTY ace-flags field).
    fn plant_mandatory_label_with_flags(path: &Path, mask: u32, ace_flags_sddl: &str) {
        use windows_sys::Win32::Foundation::LocalFree;

        let wide_path: Vec<u16> = path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();

        let sddl = format!("S:(ML;{ace_flags_sddl};0x{mask:X};;;LW)");
        let wide_sddl: Vec<u16> = sddl.encode_utf16().chain(std::iter::once(0)).collect();

        let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        let ok = unsafe {
            // SAFETY: `wide_sddl` is a valid nul-terminated UTF-16 buffer;
            // `sd` is a valid mutable out-pointer. On success the callee
            // allocates an SD which we free below via LocalFree.
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                wide_sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut sd,
                std::ptr::null_mut(),
            )
        };
        assert_ne!(
            ok,
            0,
            "test setup: ConvertStringSecurityDescriptorToSecurityDescriptorW must succeed for \
             SDDL {sddl:?} (GetLastError=0x{:08X})",
            unsafe {
                // SAFETY: thread-local read with no preconditions.
                GetLastError()
            }
        );

        let mut sacl: *mut ACL = std::ptr::null_mut();
        let mut sacl_present: i32 = 0;
        let mut sacl_defaulted: i32 = 0;
        let _ = unsafe {
            // SAFETY: `sd` is a valid SD pointer returned by
            // ConvertStringSecurityDescriptorToSecurityDescriptorW above; the
            // three out-parameters refer to live local storage for the
            // duration of the call.
            GetSecurityDescriptorSacl(sd, &mut sacl_present, &mut sacl, &mut sacl_defaulted)
        };

        let status = unsafe {
            // SAFETY: `wide_path` is a valid nul-terminated UTF-16 buffer;
            // `sacl` points into `sd`, which is kept alive until the
            // LocalFree call below.
            SetNamedSecurityInfoW(
                wide_path.as_ptr(),
                SE_FILE_OBJECT,
                LABEL_SECURITY_INFORMATION,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null(),
                sacl,
            )
        };

        unsafe {
            // SAFETY: `sd` was allocated by
            // ConvertStringSecurityDescriptorToSecurityDescriptorW and must
            // be freed with LocalFree per the Win32 contract.
            LocalFree(sd as _);
        }

        assert_eq!(
            status, 0,
            "test setup: SetNamedSecurityInfoW(LABEL_) must succeed for SDDL {sddl:?} \
             (status=0x{status:08X})"
        );
    }

    /// WR-18 regression test (Phase 117-29): `low_integrity_label_rid` used
    /// to be a standalone SACL walk that never gained CR-01's
    /// `INHERIT_ONLY_ACE` rejection. Plants a mandatory-label ACE at
    /// `SECURITY_MANDATORY_LOW_RID` — a genuine low-integrity RID — but with
    /// `AceFlags` carrying `INHERIT_ONLY_ACE` (structurally inert on the
    /// object it sits on; the OS only evaluates it against children created
    /// under it, never the object itself). Pre-fix, `low_integrity_label_rid`
    /// would return `Some(rid)` for this and
    /// `is_low_integrity_compatible_dir` would report `true`. Post-fix, both
    /// must reject it — mirrors `labels_guard.rs`'s
    /// `inherit_only_residue_is_not_treated_as_already_covered`.
    #[test]
    fn is_low_integrity_compatible_dir_rejects_an_inherit_only_label() {
        let dir = tempdir().expect("tempdir");

        // "OICIIO" = OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE | INHERIT_ONLY_ACE.
        plant_mandatory_label_with_flags(dir.path(), SYSTEM_MANDATORY_LABEL_NO_WRITE_UP, "OICIIO");

        assert_eq!(
            low_integrity_label_rid(dir.path()),
            None,
            "an INHERIT_ONLY_ACE mandatory-label ACE, even at the Low RID, must never be \
             reported as an effective label by low_integrity_label_rid (WR-18)"
        );
        assert!(
            !is_low_integrity_compatible_dir(dir.path()),
            "is_low_integrity_compatible_dir must not treat an inherit-only residue ACE as \
             label-compatible (WR-18)"
        );
    }

    #[test]
    fn compile_filesystem_policy_accepts_git_config_shape() {
        // Phase 21 motivator regression: the `claude-code` profile's `git_config`
        // group grants read access to 5 single files. Pre-phase-21 this tripped
        // 5 x WindowsUnsupportedIssueKind::SingleFileGrant. Post-phase-21 these
        // compile to 5 WindowsFilesystemRule entries, enabling the Phase 18 UAT
        // Path B + Path C to run. Mirrors crates/nono-cli/data/policy.json
        // § git_config (lines 501-512) but anchored at tempdir for test isolation.
        let dir = tempdir().expect("tempdir");
        let files = [
            dir.path().join(".gitconfig"),
            dir.path().join(".gitignore_global"),
            dir.path().join(".config_git_config"),
            dir.path().join(".config_git_ignore"),
            dir.path().join(".config_git_attributes"),
        ];
        for f in &files {
            std::fs::write(f, "x").expect("write file");
        }
        let mut caps = CapabilitySet::new();
        for f in &files {
            caps.add_fs(FsCapability::new_file(f, AccessMode::Read).expect("file cap"));
        }
        let policy = compile_filesystem_policy(&caps);
        assert_eq!(
            policy.unsupported.len(),
            0,
            "git_config-shaped CapabilitySet must not emit any unsupported entries; got: {:?}",
            policy.unsupported
        );
        assert_eq!(
            policy.rules.len(),
            5,
            "git_config-shaped CapabilitySet must emit exactly 5 rules; got {} rules: {:?}",
            policy.rules.len(),
            policy.rules
        );
        for rule in &policy.rules {
            assert!(
                rule.is_file,
                "every git_config rule must carry is_file=true"
            );
            assert_eq!(rule.access, AccessMode::Read);
        }
    }

    #[test]
    fn apply_labels_multiple_single_file_grants_all_succeed() {
        // Phase 21 end-to-end motivator regression: the full `git_config`-shaped apply
        // path, proving all 5 files are labeled Low IL with the Read-mode mask.
        let dir = tempdir().expect("tempdir");
        let files = [
            dir.path().join(".gitconfig"),
            dir.path().join(".gitignore_global"),
            dir.path().join(".config_git_config"),
            dir.path().join(".config_git_ignore"),
            dir.path().join(".config_git_attributes"),
        ];
        for f in &files {
            std::fs::write(f, "x").expect("write file");
        }
        let mut caps = CapabilitySet::new();
        for f in &files {
            caps.add_fs(FsCapability::new_file(f, AccessMode::Read).expect("file cap"));
        }
        apply(&caps).expect("Phase 21: 5 single-file grants must all succeed");
        for f in &files {
            let (rid, mask) = low_integrity_label_and_mask(f).unwrap_or_else(|| {
                panic!("file {} must be Low-IL labeled after apply()", f.display())
            });
            assert_eq!(
                rid,
                SECURITY_MANDATORY_LOW_RID as u32,
                "rid mismatch for {}",
                f.display()
            );
            assert_eq!(
                mask,
                SYSTEM_MANDATORY_LABEL_NO_WRITE_UP | SYSTEM_MANDATORY_LABEL_NO_EXECUTE_UP,
                "mask mismatch for {}; got 0x{mask:X}",
                f.display()
            );
        }
    }

    #[test]
    fn apply_accepts_port_level_wfp_caps() {
        // Phase 09 removed the PortConnectAllowlist / PortBindAllowlist /
        // LocalhostPortAllowlist unsupported markers from compile_network_policy().
        // apply() now returns Ok(()) for port-populated capability sets on Windows
        // because the unsupported vec stays empty and the guard at line ~50 passes.
        let mut caps = CapabilitySet::new();
        caps.add_tcp_bind_port(8080);
        caps.add_tcp_connect_port(8443);
        apply(&caps).expect("port-level WFP caps must be accepted on Windows");
    }

    #[test]
    fn apply_rejects_capability_expansion_shape() {
        let caps = CapabilitySet::new().enable_extensions();
        let err = apply(&caps).expect_err("extensions_enabled must be rejected");
        assert!(matches!(err, NonoError::UnsupportedPlatform(_)));
    }

    #[test]
    fn apply_rejects_non_default_ipc_mode() {
        let caps = CapabilitySet::new().set_ipc_mode(IpcMode::Full);
        let err = apply(&caps).expect_err("non-default IPC mode must be rejected");
        assert!(matches!(err, NonoError::UnsupportedPlatform(_)));
    }

    #[test]
    fn apply_error_message_remains_explicit_for_unsupported_subset() {
        // Phase 21: single-file grants are now supported. The original unsupported-
        // subset assertion was repointed from FsCapability::new_file to
        // set_ipc_mode(IpcMode::Full) — a still-unsupported shape that is orthogonal
        // to apply_rejects_capability_expansion_shape (which covers enable_extensions)
        // and apply_rejects_non_default_ipc_mode (which asserts only the error
        // *variant*, not the message content). This test's contribution is the
        // message-quality assertion: the error string must name the specific
        // unsupported feature, not emit a generic stub.
        let caps = CapabilitySet::new().set_ipc_mode(IpcMode::Full);
        let err = apply(&caps).expect_err("non-default IPC mode must be rejected");
        assert!(matches!(err, NonoError::UnsupportedPlatform(_)));
        let msg = err.to_string();
        // Must not be the old generic stub message
        assert!(
            !msg.contains("library-wide `Sandbox::apply()` contract remains partial"),
            "error is still the old stub: {msg}"
        );
        // Must contain a recognizable feature name — "IPC mode" per the
        // Windows apply() branch for non-default IpcMode.
        assert!(
            msg.contains("IPC mode") || msg.contains("ipc mode"),
            "expected named IPC-mode feature in error, got: {msg}"
        );
    }

    #[test]
    fn preview_runtime_status_allows_advisory_only_cwd_read_baseline() {
        let dir = tempdir().expect("tempdir");
        let caps = CapabilitySet::new()
            .allow_path(dir.path(), AccessMode::Read)
            .expect("allow path");

        let status = preview_runtime_status(&caps, dir.path(), WindowsPreviewContext::default());
        assert!(status.is_advisory_only());
    }

    #[test]
    fn preview_runtime_status_allows_blocked_network_mode() {
        let caps = CapabilitySet::new().set_network_mode(NetworkMode::Blocked);

        let status =
            preview_runtime_status(&caps, Path::new("."), WindowsPreviewContext::default());
        assert_eq!(status, PreviewRuntimeStatus::AdvisoryOnly);
    }

    #[test]
    fn compile_network_policy_allow_all_has_no_unsupported_shapes() {
        let policy = compile_network_policy(&CapabilitySet::new());
        assert_eq!(policy.mode, WindowsNetworkPolicyMode::AllowAll);
        assert!(policy.is_fully_supported());
        assert_eq!(policy.preferred_backend, WindowsNetworkBackendKind::None);
        assert_eq!(policy.active_backend, WindowsNetworkBackendKind::None);
    }

    #[test]
    fn compile_network_policy_tracks_blocked_mode() {
        let policy =
            compile_network_policy(&CapabilitySet::new().set_network_mode(NetworkMode::Blocked));
        assert_eq!(policy.mode, WindowsNetworkPolicyMode::Blocked);
        assert!(policy.is_fully_supported());
        assert_eq!(policy.preferred_backend, WindowsNetworkBackendKind::Wfp);
        assert_eq!(policy.active_backend, WindowsNetworkBackendKind::Wfp);
    }

    #[test]
    fn network_launch_support_allows_shell_hosts_for_wfp_backed_mode() {
        let policy =
            compile_network_policy(&CapabilitySet::new().set_network_mode(NetworkMode::Blocked));
        assert_eq!(
            network_launch_support(&policy, Path::new(r"C:\Windows\System32\cmd.exe")),
            WindowsNetworkLaunchSupport::Supported
        );
    }

    #[test]
    fn network_launch_support_allows_standalone_binary_for_blocked_mode() {
        let policy =
            compile_network_policy(&CapabilitySet::new().set_network_mode(NetworkMode::Blocked));
        assert_eq!(
            network_launch_support(&policy, Path::new(r"C:\tools\probe.exe")),
            WindowsNetworkLaunchSupport::Supported
        );
    }

    #[test]
    fn compile_network_policy_carries_port_filters_into_wfp_policy() {
        let mut caps = CapabilitySet::new().set_network_mode(NetworkMode::Blocked);
        caps.add_tcp_connect_port(443);
        caps.add_tcp_bind_port(8080);
        caps.add_localhost_port(3000);

        let policy = compile_network_policy(&caps);
        assert_eq!(policy.mode, WindowsNetworkPolicyMode::Blocked);
        assert!(
            policy.unsupported.is_empty(),
            "port caps should now be fully supported"
        );
        assert!(policy.is_fully_supported());
        assert_eq!(policy.tcp_connect_ports, vec![443]);
        assert_eq!(policy.tcp_bind_ports, vec![8080]);
        assert_eq!(policy.localhost_ports, vec![3000]);
        assert_eq!(policy.preferred_backend, WindowsNetworkBackendKind::Wfp);
        assert_eq!(policy.active_backend, WindowsNetworkBackendKind::Wfp);
    }

    #[test]
    fn compile_network_policy_carries_port_ranges_into_wfp_policy() {
        let mut caps = CapabilitySet::new().set_network_mode(NetworkMode::Blocked);
        caps.add_localhost_port_range(3000, 3999)
            .expect("valid port range");

        let policy = compile_network_policy(&caps);
        assert_eq!(policy.mode, WindowsNetworkPolicyMode::Blocked);
        assert!(
            policy.unsupported.is_empty(),
            "port ranges should be fully supported"
        );
        assert!(policy.is_fully_supported());
        assert_eq!(policy.localhost_port_ranges, vec![(3000, 3999)]);
        assert_eq!(policy.preferred_backend, WindowsNetworkBackendKind::Wfp);
        assert_eq!(policy.active_backend, WindowsNetworkBackendKind::Wfp);
    }

    #[test]
    fn compile_network_policy_merges_overlapping_port_ranges() {
        let mut caps = CapabilitySet::new().set_network_mode(NetworkMode::Blocked);
        caps.add_localhost_port_range(1000, 2000)
            .expect("valid port range");
        caps.add_localhost_port_range(1500, 2500)
            .expect("valid port range");

        let policy = compile_network_policy(&caps);
        assert_eq!(policy.localhost_port_ranges, vec![(1000, 2500)]);
    }

    #[test]
    fn compile_network_policy_with_connect_ports_only_is_fully_supported() {
        let mut caps = CapabilitySet::new().set_network_mode(NetworkMode::Blocked);
        caps.add_tcp_connect_port(443);
        let policy = compile_network_policy(&caps);
        assert!(policy.is_fully_supported());
        assert_eq!(policy.tcp_connect_ports, vec![443]);
        assert!(policy.tcp_bind_ports.is_empty());
        assert!(policy.localhost_ports.is_empty());
        assert!(policy.unsupported.is_empty());
    }

    #[test]
    fn compile_network_policy_with_bind_ports_only_is_fully_supported() {
        let mut caps = CapabilitySet::new().set_network_mode(NetworkMode::Blocked);
        caps.add_tcp_bind_port(8080);
        let policy = compile_network_policy(&caps);
        assert!(policy.is_fully_supported());
        assert!(policy.tcp_connect_ports.is_empty());
        assert_eq!(policy.tcp_bind_ports, vec![8080]);
        assert!(policy.localhost_ports.is_empty());
        assert!(policy.unsupported.is_empty());
    }

    #[test]
    fn compile_network_policy_with_localhost_ports_only_is_fully_supported() {
        let mut caps = CapabilitySet::new().set_network_mode(NetworkMode::Blocked);
        caps.add_localhost_port(3000);
        let policy = compile_network_policy(&caps);
        assert!(policy.is_fully_supported());
        assert!(policy.tcp_connect_ports.is_empty());
        assert!(policy.tcp_bind_ports.is_empty());
        assert_eq!(policy.localhost_ports, vec![3000]);
        assert!(policy.unsupported.is_empty());
    }

    #[test]
    fn preview_runtime_status_blocks_extra_filesystem_grants() {
        let dir = tempdir().expect("tempdir");
        let other = tempdir().expect("other tempdir");
        let caps = CapabilitySet::new()
            .allow_path(other.path(), AccessMode::Read)
            .expect("allow path");

        let status = preview_runtime_status(&caps, dir.path(), WindowsPreviewContext::default());
        assert_eq!(
            status,
            PreviewRuntimeStatus::RequiresEnforcement {
                reasons: vec!["execution directory outside supported allowlist"]
            }
        );
    }

    #[test]
    fn preview_runtime_status_allows_supported_directory_allowlist() {
        let dir = tempdir().expect("tempdir");
        let work_dir = dir.path().join("work");
        std::fs::create_dir_all(&work_dir).expect("mkdir work");
        let caps = CapabilitySet::new()
            .allow_path(dir.path(), AccessMode::ReadWrite)
            .expect("allow path");

        let status = preview_runtime_status(&caps, &work_dir, WindowsPreviewContext::default());
        assert!(status.is_advisory_only());
    }

    #[test]
    fn preview_runtime_status_allows_deny_override_when_remaining_policy_is_supported() {
        let status = preview_runtime_status(
            &CapabilitySet::new(),
            Path::new("."),
            WindowsPreviewContext {
                has_deny_override_policy: true,
            },
        );
        assert!(status.is_advisory_only());
    }

    #[test]
    fn validate_preview_entry_point_shell_fails_below_min_build() {
        let result = validate_preview_entry_point(
            WindowsPreviewEntryPoint::Shell,
            &CapabilitySet::new(),
            Path::new("."),
            WindowsPreviewContext::default(),
        );
        assert!(
            result.is_ok(),
            "shell with no enforcement-required caps should succeed on build 17763+: {:?}",
            result
        );
    }

    #[test]
    fn validate_preview_entry_point_allows_wrap_with_empty_caps() {
        validate_preview_entry_point(
            WindowsPreviewEntryPoint::Wrap,
            &CapabilitySet::new(),
            Path::new("."),
            WindowsPreviewContext::default(),
        )
        .expect("wrap with no enforcement-required caps should succeed on Windows");
    }

    #[test]
    fn classify_supervisor_support_tracks_supported_and_unsupported_features() {
        let support = classify_supervisor_support(WindowsSupervisorContext {
            rollback_snapshots: true,
            proxy_filtering: true,
            runtime_capability_expansion: true,
            runtime_trust_interception: false,
        });

        assert_eq!(
            support.supported,
            vec![WindowsSupervisorFeatureKind::RollbackSnapshots]
        );
        assert_eq!(
            support.unsupported,
            vec![
                WindowsSupervisorFeatureKind::ProxyFiltering,
                WindowsSupervisorFeatureKind::RuntimeCapabilityExpansion,
            ]
        );
        assert_eq!(
            support.requested_feature_labels(),
            vec![
                "proxy filtering",
                "rollback snapshots",
                "runtime capability elevation",
            ]
        );
    }

    #[test]
    fn compile_filesystem_policy_keeps_directory_rules() {
        let dir = tempdir().expect("tempdir");
        let caps = CapabilitySet::new()
            .allow_path(dir.path(), AccessMode::ReadWrite)
            .expect("allow path");

        let policy = compile_filesystem_policy(&caps);
        assert!(policy.is_fully_supported());
        assert_eq!(policy.rules.len(), 1);
        assert_eq!(
            policy.rules[0].path,
            normalize_windows_path(&dir.path().canonicalize().expect("canonical"))
        );
        assert_eq!(policy.rules[0].access, AccessMode::ReadWrite);
        assert_eq!(policy.rules[0].source, CapabilitySource::User);
    }

    #[test]
    fn compile_filesystem_policy_classifies_single_file_as_rule() {
        // Phase 21: single-file grants are now enforced via per-file mandatory-label
        // ACE (see try_set_mandatory_label). Pre-phase-21 this test asserted the
        // grant was classified as SingleFileGrant *unsupported*; post-phase-21 the
        // grant MUST be classified as a WindowsFilesystemRule with is_file=true.
        let dir = tempdir().expect("tempdir");
        let file = dir.path().join("note.txt");
        std::fs::write(&file, "hello").expect("write file");
        let mut caps = CapabilitySet::new();
        caps.add_fs(FsCapability::new_file(&file, AccessMode::Read).expect("file cap"));

        let policy = compile_filesystem_policy(&caps);
        assert!(
            policy.is_fully_supported(),
            "Phase 21: single-file grants are fully supported; got: {:?}",
            policy.unsupported
        );
        assert!(
            policy.unsupported.is_empty(),
            "Phase 21: no unsupported entries expected; got: {:?}",
            policy.unsupported
        );
        assert_eq!(
            policy.rules.len(),
            1,
            "single-file grant must emit one rule"
        );
        assert!(
            policy.rules[0].is_file,
            "single-file grant rule must carry is_file=true"
        );
        assert_eq!(policy.rules[0].access, AccessMode::Read);
    }

    #[test]
    fn compile_filesystem_policy_classifies_write_only_directory_as_rule() {
        // Phase 21: write-only directory grants are now enforced via directory-scope
        // mandatory-label ACE with the NO_READ_UP mask. Pre-phase-21 this test
        // asserted the grant was classified as WriteOnlyDirectoryGrant *unsupported*;
        // post-phase-21 the grant MUST be classified as a WindowsFilesystemRule with
        // is_file=false and access=Write.
        let dir = tempdir().expect("tempdir");
        let mut caps = CapabilitySet::new();
        caps.add_fs(FsCapability::new_dir(dir.path(), AccessMode::Write).expect("dir cap"));

        let policy = compile_filesystem_policy(&caps);
        assert!(
            policy.is_fully_supported(),
            "Phase 21: write-only dir grants are fully supported; got: {:?}",
            policy.unsupported
        );
        assert!(
            policy.unsupported.is_empty(),
            "Phase 21: no unsupported entries expected; got: {:?}",
            policy.unsupported
        );
        assert_eq!(
            policy.rules.len(),
            1,
            "write-only dir grant must emit one rule"
        );
        assert!(
            !policy.rules[0].is_file,
            "write-only dir grant rule must carry is_file=false"
        );
        assert_eq!(policy.rules[0].access, AccessMode::Write);
    }

    #[test]
    fn normalize_windows_path_strips_verbatim_prefix() {
        assert_eq!(
            normalize_windows_path(Path::new(r"\\?\C:\Windows\System32\cmd.exe")),
            PathBuf::from(r"C:\Windows\System32\cmd.exe")
        );
    }

    #[test]
    fn normalize_windows_path_strips_unc_verbatim_prefix() {
        assert_eq!(
            normalize_windows_path(Path::new(r"\\?\UNC\server\share\dir\file.txt")),
            PathBuf::from(r"\\server\share\dir\file.txt")
        );
    }

    #[test]
    fn windows_paths_start_with_case_insensitive_matches_drive_case() {
        assert!(windows_paths_start_with_case_insensitive(
            Path::new(r"c:\Users\OMACK\Nono\workspace"),
            Path::new(r"C:\users\omack\nono")
        ));
    }

    #[test]
    fn filesystem_policy_covers_directory_path_case_insensitively() {
        let policy = WindowsFilesystemPolicy {
            rules: vec![WindowsFilesystemRule {
                path: PathBuf::from(r"C:\Users\Omack\Workspace"),
                access: AccessMode::ReadWrite,
                is_file: false,
                source: CapabilitySource::User,
            }],
            unsupported: Vec::new(),
        };

        assert!(policy.covers_path(
            Path::new(r"c:\users\OMACK\workspace\child.txt"),
            AccessMode::Read
        ));
    }

    #[test]
    fn filesystem_policy_covers_directory_path_with_verbatim_prefix_case_insensitively() {
        let policy = WindowsFilesystemPolicy {
            rules: vec![WindowsFilesystemRule {
                path: PathBuf::from(r"C:\Users\Omack\Workspace"),
                access: AccessMode::ReadWrite,
                is_file: false,
                source: CapabilitySource::User,
            }],
            unsupported: Vec::new(),
        };

        assert!(policy.covers_path(
            Path::new(r"\\?\c:\users\omack\workspace\child.txt"),
            AccessMode::Write
        ));
    }

    #[test]
    fn filesystem_policy_covers_single_file_with_verbatim_prefix() {
        let policy = WindowsFilesystemPolicy {
            rules: vec![WindowsFilesystemRule {
                path: PathBuf::from(r"C:\Users\Omack\Workspace\file.txt"),
                access: AccessMode::ReadWrite,
                is_file: true,
                source: CapabilitySource::User,
            }],
            unsupported: Vec::new(),
        };

        assert!(policy.covers_path(
            Path::new(r"\\?\c:\users\omack\workspace\file.txt"),
            AccessMode::Write
        ));
    }

    #[test]
    fn validate_launch_paths_accepts_supported_executable() {
        let dir = tempdir().expect("tempdir");
        let bin_dir = dir.path().join("bin");
        std::fs::create_dir_all(&bin_dir).expect("mkdir bin");
        let program = bin_dir.join("tool.exe");
        std::fs::write(&program, "binary").expect("write program");

        let mut caps = CapabilitySet::new();
        caps.add_fs(FsCapability::new_dir(dir.path(), AccessMode::ReadWrite).expect("dir cap"));
        let policy = compile_filesystem_policy(&caps);

        validate_launch_paths(&policy, &program, dir.path(), &[])
            .expect("launch paths should validate");
    }

    #[test]
    fn validate_launch_paths_rejects_executable_outside_policy() {
        let allowed = tempdir().expect("allowed");
        let outside = tempdir().expect("outside");
        let program = outside.path().join("tool.exe");
        std::fs::write(&program, "binary").expect("write program");

        let caps = CapabilitySet::new()
            .allow_path(allowed.path(), AccessMode::ReadWrite)
            .expect("allow path");
        let policy = compile_filesystem_policy(&caps);

        let err = validate_launch_paths(&policy, &program, allowed.path(), &[])
            .expect_err("executable outside policy should fail");
        assert!(err.to_string().contains("executable path"));
    }

    #[test]
    fn validate_launch_paths_accepts_single_file_policy_shapes() {
        // Phase 21: single-file grants are now enforced via per-file mandatory-label
        // ACE (see try_set_mandatory_label). Pre-phase-21 this test asserted that
        // validate_launch_paths rejected single-file policies as unsupported;
        // post-phase-21 the policy is fully supported and the launch-path check
        // succeeds as long as the executable path is covered by the rule.
        let dir = tempdir().expect("tempdir");
        let file = dir.path().join("note.txt");
        std::fs::write(&file, "hello").expect("write file");
        let mut caps = CapabilitySet::new();
        caps.add_fs(FsCapability::new_file(&file, AccessMode::Read).expect("file cap"));
        let policy = compile_filesystem_policy(&caps);

        // Single-file grant now a supported WindowsFilesystemRule; the executable
        // path (&file) is covered by the rule, so validate_launch_paths accepts.
        validate_launch_paths(&policy, &file, dir.path(), &[])
            .expect("Phase 21: single-file policy covering the executable path must be accepted");
    }

    // ── Task 1 RED: validate_launch_paths interpreter coverage ──────────────

    #[test]
    fn validate_launch_paths_refuses_uncovered_interpreter() {
        // Program is covered; the interpreter that program would spawn is NOT.
        let dir = tempdir().expect("tempdir");
        let bin_dir = dir.path().join("bin");
        std::fs::create_dir_all(&bin_dir).expect("mkdir bin");
        let program = bin_dir.join("engine.exe");
        std::fs::write(&program, "binary").expect("write program");

        // Interpreter lives in a DIFFERENT directory that is not in the policy.
        let interp_dir = tempdir().expect("interp tempdir");
        let interpreter = interp_dir.path().join("python.exe");
        std::fs::write(&interpreter, "binary").expect("write interpreter");

        let mut caps = CapabilitySet::new();
        caps.add_fs(FsCapability::new_dir(dir.path(), AccessMode::ReadWrite).expect("dir cap"));
        let policy = compile_filesystem_policy(&caps);

        let err = validate_launch_paths(
            &policy,
            &program,
            dir.path(),
            std::slice::from_ref(&interpreter),
        )
        .expect_err("uncovered interpreter must be refused");

        let msg = err.to_string();
        // D-07: message must name the interpreter path
        let interp_str = interpreter.to_string_lossy().to_lowercase();
        let prog_str = program.to_string_lossy().to_lowercase();
        let msg_lower = msg.to_lowercase();
        assert!(
            msg_lower.contains(&interp_str)
                || msg.contains("python.exe")
                || msg.contains("interpreter"),
            "error must mention the uncovered interpreter; got: {msg}"
        );
        // D-07: message must name the wrapper program
        assert!(
            msg.contains("engine.exe") || msg_lower.contains(&prog_str),
            "error must mention the wrapper program; got: {msg}"
        );
        // D-07: message must contain a least-privilege fix hint (Phase 125
        // D-27/APPR-04: coverage checks Read only and the hint names the exact
        // interpreter, never its parent and never a read-write --allow).
        assert!(
            msg.contains("`--read-file ")
                && msg.contains("python.exe`")
                && !msg.contains("--allow"),
            "error must contain an exact --read-file fix hint and no --allow; got: {msg}"
        );
        // D-07: must mention partial confinement
        assert!(
            msg.contains("partially-confined")
                || msg.contains("partial confinement")
                || msg.contains("not cover"),
            "error must reference partial confinement risk; got: {msg}"
        );
    }

    #[test]
    fn launch_hint_root_parent_suggests_read_file() {
        let allowed = tempdir().expect("allowed");
        let caps = CapabilitySet::new()
            .allow_path(allowed.path(), AccessMode::ReadWrite)
            .expect("allow path");
        let policy = compile_filesystem_policy(&caps);

        // Program directly under a drive root: widening to the parent would be
        // a drive-root grant, so the hint must name the file instead.
        let program = PathBuf::from(r"C:\nono-hint-probe-program.exe");
        let msg = validate_launch_paths(&policy, &program, allowed.path(), &[])
            .expect_err("uncovered program must be refused")
            .to_string();
        assert!(
            msg.contains(&format!("--read-file {}", program.display())),
            "root-parent program hint must be --read-file <exe>; got: {msg}"
        );
        assert!(!msg.contains("--allow"), "no --allow hint; got: {msg}");

        // Same rule for an interpreter directly under a drive root.
        let covered = allowed.path().join("engine.exe");
        std::fs::write(&covered, "binary").expect("write program");
        let interp = PathBuf::from(r"C:\nono-hint-probe-interp.exe");
        let msg = validate_launch_paths(
            &policy,
            &covered,
            allowed.path(),
            std::slice::from_ref(&interp),
        )
        .expect_err("uncovered interpreter must be refused")
        .to_string();
        assert!(
            msg.contains(&format!("--read-file {}", interp.display())),
            "root-parent interpreter hint must be --read-file <interp>; got: {msg}"
        );
        assert!(!msg.contains("--allow"), "no --allow hint; got: {msg}");
    }

    #[test]
    fn launch_hint_non_root_suggests_read_file_not_parent() {
        let allowed = tempdir().expect("allowed");
        let outside = tempdir().expect("outside");
        let program = outside.path().join("tool.exe");
        std::fs::write(&program, "binary").expect("write program");
        let caps = CapabilitySet::new()
            .allow_path(allowed.path(), AccessMode::ReadWrite)
            .expect("allow path");
        let policy = compile_filesystem_policy(&caps);

        let msg = validate_launch_paths(&policy, &program, allowed.path(), &[])
            .expect_err("uncovered program must be refused")
            .to_string();
        let canonical = program.canonicalize().expect("canonicalize program");
        let normalized = normalize_windows_path(&canonical);
        let parent = normalized.parent().expect("program parent");
        assert!(
            msg.contains(&format!("`--read-file {}`", normalized.display())),
            "hint must name the exact executable; got: {msg}"
        );
        assert!(
            !msg.contains(&format!("--read {}", parent.display())),
            "hint must never widen to the parent directory; got: {msg}"
        );
        assert!(
            !msg.contains("--allow"),
            "coverage checks Read only, so a read-write --allow hint is over-broad; got: {msg}"
        );
    }

    /// APPR-04: the library cannot tell a home or AppData directory from a
    /// project directory (it is policy-free), so the hint never widens at all.
    /// An exe sitting directly in a home-like or AppData-like directory must
    /// not produce `--read C:\Users\<user>` or `--read ...\AppData\Roaming`.
    #[test]
    fn launch_hint_never_widens_to_home_or_appdata_parent() {
        let allowed = tempdir().expect("allowed");
        let caps = CapabilitySet::new()
            .allow_path(allowed.path(), AccessMode::ReadWrite)
            .expect("allow path");
        let policy = compile_filesystem_policy(&caps);
        let covered = allowed.path().join("engine.exe");
        std::fs::write(&covered, "binary").expect("write program");

        for exe in [
            r"C:\Users\nono-hint-probe-user\tool.exe",
            r"C:\Users\nono-hint-probe-user\AppData\Roaming\tool.exe",
            r"C:\Users\nono-hint-probe-user\AppData\Local\tool.exe",
        ] {
            let exe = PathBuf::from(exe);
            let parent = exe.parent().expect("parent");

            let msg = validate_launch_paths(&policy, &exe, allowed.path(), &[])
                .expect_err("uncovered program must be refused")
                .to_string();
            assert!(
                msg.contains(&format!("--read-file {}", exe.display())),
                "program hint must name the exact file; got: {msg}"
            );
            assert!(
                !msg.contains(&format!("--read {}", parent.display())),
                "program hint must not widen to {}; got: {msg}",
                parent.display()
            );

            let msg = validate_launch_paths(
                &policy,
                &covered,
                allowed.path(),
                std::slice::from_ref(&exe),
            )
            .expect_err("uncovered interpreter must be refused")
            .to_string();
            assert!(
                msg.contains(&format!("--read-file {}", exe.display())),
                "interpreter hint must name the exact file; got: {msg}"
            );
            assert!(
                !msg.contains(&format!("--read {}", parent.display())),
                "interpreter hint must not widen to {}; got: {msg}",
                parent.display()
            );
        }
    }

    #[test]
    fn validate_launch_paths_accepts_covered_program_and_interpreter() {
        let dir = tempdir().expect("tempdir");
        let bin_dir = dir.path().join("bin");
        std::fs::create_dir_all(&bin_dir).expect("mkdir bin");
        let program = bin_dir.join("engine.exe");
        std::fs::write(&program, "binary").expect("write program");
        let interpreter = bin_dir.join("python.exe");
        std::fs::write(&interpreter, "binary").expect("write interpreter");

        let mut caps = CapabilitySet::new();
        caps.add_fs(FsCapability::new_dir(dir.path(), AccessMode::ReadWrite).expect("dir cap"));
        let policy = compile_filesystem_policy(&caps);

        // Both program and interpreter are under the same allowed dir → Ok
        validate_launch_paths(&policy, &program, dir.path(), &[interpreter])
            .expect("covered program and interpreter must be accepted");
    }

    #[test]
    fn validate_launch_paths_empty_interpreter_slice_is_unchanged() {
        // An empty interpreter slice reproduces the pre-extension behavior:
        // only program + current_dir are checked.
        let dir = tempdir().expect("tempdir");
        let program = dir.path().join("tool.exe");
        std::fs::write(&program, "binary").expect("write program");

        let mut caps = CapabilitySet::new();
        caps.add_fs(FsCapability::new_dir(dir.path(), AccessMode::ReadWrite).expect("dir cap"));
        let policy = compile_filesystem_policy(&caps);

        validate_launch_paths(&policy, &program, dir.path(), &[])
            .expect("empty interpreter slice must leave existing behavior unchanged");
    }

    // ── Task 2 RED: path_has_write_owner helper ──────────────────────────────

    #[test]
    fn path_has_write_owner_returns_true_for_userprofile_tempdir() {
        // A directory we create in %TEMP% is user-owned and the user holds
        // WRITE_OWNER on it (mandatory-label relabel will succeed).
        let dir = tempdir().expect("tempdir");
        let result = path_has_write_owner(dir.path())
            .expect("WRITE_OWNER query must not error on a user-created tempdir");
        assert!(
            result,
            "user-created tempdir must be reported as having WRITE_OWNER (relabel-capable)"
        );
    }

    #[test]
    fn runtime_state_dir_prefers_writable_current_dir_inside_policy() {
        let dir = tempdir().expect("tempdir");
        let work_dir = dir.path().join("work");
        std::fs::create_dir_all(&work_dir).expect("mkdir work");
        let caps = CapabilitySet::new()
            .allow_path(dir.path(), AccessMode::ReadWrite)
            .expect("allow path");
        let policy = compile_filesystem_policy(&caps);
        let expected =
            normalize_windows_path(&work_dir.canonicalize().expect("canonical work dir"));

        assert_eq!(runtime_state_dir(&policy, &work_dir), Some(expected));
    }

    #[test]
    fn runtime_state_dir_returns_none_for_file_only_policy() {
        let dir = tempdir().expect("tempdir");
        let file = dir.path().join("note.txt");
        std::fs::write(&file, "hello").expect("write file");
        let mut caps = CapabilitySet::new();
        caps.add_fs(FsCapability::new_file(&file, AccessMode::Read).expect("file cap"));
        let policy = compile_filesystem_policy(&caps);

        assert_eq!(runtime_state_dir(&policy, dir.path()), None);
    }

    #[test]
    fn preview_runtime_status_allows_advisory_only_for_single_file_policy() {
        // Phase 21: single-file grants are now enforced via per-file mandatory-label
        // ACE at launch time. Pre-phase-21 this test asserted that preview status
        // reported RequiresEnforcement because single-file grants were classified
        // as unsupported. Post-phase-21 a pure single-file policy has no
        // unsupported entries and no user-intent directory rules, so no reasons
        // are collected and the status is AdvisoryOnly (the label application
        // itself happens during Sandbox::apply and is transparent to the preview).
        let dir = tempdir().expect("tempdir");
        let file = dir.path().join("note.txt");
        std::fs::write(&file, "hello").expect("write file");
        let mut caps = CapabilitySet::new();
        caps.add_fs(FsCapability::new_file(&file, AccessMode::Read).expect("file cap"));

        let status = preview_runtime_status(
            &caps,
            Path::new(r"C:\outside-workdir"),
            WindowsPreviewContext::default(),
        );
        assert!(
            matches!(status, PreviewRuntimeStatus::AdvisoryOnly),
            "Phase 21: single-file policy must be advisory-only; got: {status:?}"
        );
    }

    #[test]
    fn preview_runtime_status_allows_advisory_only_for_write_only_directory() {
        // Phase 21: write-only directory grants are now enforced via directory-scope
        // mandatory-label ACE with NO_READ_UP mask. Pre-phase-21 this test asserted
        // RequiresEnforcement because write-only directory grants were unsupported.
        // Post-phase-21 the grant compiles to a WindowsFilesystemRule and — as long
        // as the execution directory is covered by the rule — no enforcement
        // reasons are collected (parity with read-write directory grants).
        let dir = tempdir().expect("tempdir");
        let work_dir = dir.path().join("work");
        std::fs::create_dir_all(&work_dir).expect("mkdir work");
        let mut caps = CapabilitySet::new();
        caps.add_fs(FsCapability::new_dir(dir.path(), AccessMode::Write).expect("dir cap"));

        let status = preview_runtime_status(&caps, &work_dir, WindowsPreviewContext::default());
        assert!(
            matches!(status, PreviewRuntimeStatus::AdvisoryOnly),
            "Phase 21: write-only directory policy covering execution dir must be advisory-only; got: {status:?}"
        );
    }

    #[test]
    fn low_integrity_compatible_dir_matches_localappdata_temp_low() {
        let Some(local) = std::env::var_os("LOCALAPPDATA") else {
            return;
        };
        let candidate = PathBuf::from(local)
            .join("Temp")
            .join("Low")
            .join("nono-test");
        assert!(is_low_integrity_compatible_dir(&candidate));
    }

    #[test]
    fn low_integrity_compatible_dir_matches_locallow() {
        let Some(local) = std::env::var_os("LOCALAPPDATA") else {
            return;
        };
        let Some(appdata_root) = PathBuf::from(local).parent().map(Path::to_path_buf) else {
            return;
        };
        let candidate = appdata_root.join("LocalLow").join("nono-test");
        assert!(is_low_integrity_compatible_dir(&candidate));
    }

    #[test]
    fn low_integrity_compatible_dir_rejects_normal_tempdir() {
        let dir = tempdir().expect("tempdir");
        assert!(!is_low_integrity_compatible_dir(dir.path()));
    }

    #[test]
    fn low_integrity_compatible_dir_matches_dynamically_labeled_directory() {
        let dir = tempdir().expect("tempdir");
        let labeled = dir.path().join("labeled-low");
        std::fs::create_dir_all(&labeled).expect("mkdir");
        if !try_set_low_integrity_label(&labeled) {
            return;
        }

        assert!(is_low_integrity_compatible_dir(&labeled));
    }

    #[test]
    fn validate_command_args_accepts_absolute_path_inside_policy() {
        let dir = tempdir().expect("tempdir");
        let file = dir.path().join("inside.txt");
        std::fs::write(&file, "hello").expect("write file");
        let caps = CapabilitySet::new()
            .allow_path(dir.path(), AccessMode::ReadWrite)
            .expect("allow path");
        let policy = compile_filesystem_policy(&caps);
        let args = vec![file.to_string_lossy().into_owned()];

        validate_command_args(&policy, Path::new("more.com"), &args, dir.path())
            .expect("path inside policy should validate");
    }

    #[test]
    fn validate_command_args_rejects_absolute_path_outside_policy() {
        let allowed = tempdir().expect("allowed");
        let outside = tempdir().expect("outside");
        let file = outside.path().join("outside.txt");
        std::fs::write(&file, "hello").expect("write file");
        let caps = CapabilitySet::new()
            .allow_path(allowed.path(), AccessMode::ReadWrite)
            .expect("allow path");
        let policy = compile_filesystem_policy(&caps);
        let args = vec![file.to_string_lossy().into_owned()];

        let err = validate_command_args(&policy, Path::new("more.com"), &args, allowed.path())
            .expect_err("path outside policy should fail validation");
        assert!(err.to_string().contains("absolute path argument"));
    }

    #[test]
    fn validate_command_args_accepts_relative_cmd_type_path_inside_policy() {
        let dir = tempdir().expect("tempdir");
        let workspace = dir.path().join("workspace");
        std::fs::create_dir_all(&workspace).expect("mkdir workspace");
        let file = workspace.join("inside.txt");
        std::fs::write(&file, "hello").expect("write file");
        let caps = CapabilitySet::new()
            .allow_path(dir.path(), AccessMode::ReadWrite)
            .expect("allow path");
        let policy = compile_filesystem_policy(&caps);
        let args = vec![
            "/c".to_string(),
            "type".to_string(),
            "inside.txt".to_string(),
        ];

        validate_command_args(&policy, Path::new("cmd.exe"), &args, &workspace)
            .expect("relative type path inside policy should validate");
    }

    #[test]
    fn validate_command_args_rejects_relative_cmd_type_path_outside_policy() {
        let allowed = tempdir().expect("allowed");
        let workspace = allowed.path().join("workspace");
        std::fs::create_dir_all(&workspace).expect("mkdir workspace");
        let outside = tempdir().expect("outside");
        let file = outside.path().join("outside.txt");
        std::fs::write(&file, "hello").expect("write file");
        let caps = CapabilitySet::new()
            .allow_path(allowed.path(), AccessMode::ReadWrite)
            .expect("allow path");
        let policy = compile_filesystem_policy(&caps);
        let args = vec![
            "/c".to_string(),
            "type".to_string(),
            file.to_string_lossy().into_owned(),
        ];

        let err = validate_command_args(&policy, Path::new("cmd.exe"), &args, &workspace)
            .expect_err("relative/absolute type path outside policy should fail validation");
        assert!(
            err.to_string().contains("absolute path argument")
                || err.to_string().contains("file argument")
        );
    }

    #[test]
    fn validate_command_args_rejects_relative_parent_escape_outside_policy() {
        let dir = tempdir().expect("tempdir");
        let allowed = dir.path().join("allowed");
        let workspace = allowed.join("workspace");
        let outside = dir.path().join("outside");
        std::fs::create_dir_all(&workspace).expect("mkdir workspace");
        std::fs::create_dir_all(&outside).expect("mkdir outside");
        let outside_file = outside.join("outside.txt");
        std::fs::write(&outside_file, "hello").expect("write file");

        let caps = CapabilitySet::new()
            .allow_path(&allowed, AccessMode::ReadWrite)
            .expect("allow path");
        let policy = compile_filesystem_policy(&caps);
        let args = vec![
            "/c".to_string(),
            "type".to_string(),
            r"..\..\outside\outside.txt".to_string(),
        ];

        let err = validate_command_args(&policy, Path::new("cmd.exe"), &args, &workspace)
            .expect_err("parent-dir escape should fail validation");
        assert!(err.to_string().contains("file argument"));
    }

    #[test]
    fn validate_command_args_rejects_symlink_escape_inside_policy() {
        let dir = tempdir().expect("tempdir");
        let allowed = dir.path().join("allowed");
        let workspace = allowed.join("workspace");
        let outside = dir.path().join("outside");
        std::fs::create_dir_all(&workspace).expect("mkdir workspace");
        std::fs::create_dir_all(&outside).expect("mkdir outside");
        let outside_file = outside.join("secret.txt");
        std::fs::write(&outside_file, "secret").expect("write outside file");
        let link = workspace.join("inside-link.txt");
        if !try_create_symlink_file(&link, &outside_file) {
            return;
        }

        let caps = CapabilitySet::new()
            .allow_path(&allowed, AccessMode::ReadWrite)
            .expect("allow path");
        let policy = compile_filesystem_policy(&caps);
        let args = vec![link.to_string_lossy().into_owned()];

        let err = validate_command_args(&policy, Path::new("more.com"), &args, &workspace)
            .expect_err("symlink escape should fail validation");
        assert!(err.to_string().contains("absolute path argument"));
    }

    #[test]
    fn validate_command_args_rejects_junction_escape_inside_policy() {
        let dir = tempdir().expect("tempdir");
        let allowed = dir.path().join("allowed");
        let workspace = allowed.join("workspace");
        let outside = dir.path().join("outside");
        std::fs::create_dir_all(&workspace).expect("mkdir workspace");
        std::fs::create_dir_all(&outside).expect("mkdir outside");
        let outside_file = outside.join("secret.txt");
        std::fs::write(&outside_file, "secret").expect("write outside file");
        let junction = workspace.join("outside-link");
        if !try_create_junction(&junction, &outside) {
            return;
        }

        let caps = CapabilitySet::new()
            .allow_path(&allowed, AccessMode::ReadWrite)
            .expect("allow path");
        let policy = compile_filesystem_policy(&caps);
        let args = vec![
            "/c".to_string(),
            "type".to_string(),
            r"outside-link\secret.txt".to_string(),
        ];

        let err = validate_command_args(&policy, Path::new("cmd.exe"), &args, &workspace)
            .expect_err("junction escape should fail validation");
        assert!(err.to_string().contains("file argument"));
    }

    #[test]
    fn validate_command_args_accepts_relative_cmd_copy_paths_inside_policy() {
        let dir = tempdir().expect("tempdir");
        let workspace = dir.path().join("workspace");
        std::fs::create_dir_all(&workspace).expect("mkdir workspace");
        let source = workspace.join("source.txt");
        std::fs::write(&source, "hello").expect("write file");
        let caps = CapabilitySet::new()
            .allow_path(dir.path(), AccessMode::ReadWrite)
            .expect("allow path");
        let policy = compile_filesystem_policy(&caps);
        let args = vec![
            "/c".to_string(),
            "copy".to_string(),
            "source.txt".to_string(),
            "dest.txt".to_string(),
        ];

        validate_command_args(&policy, Path::new("cmd.exe"), &args, &workspace)
            .expect("relative copy paths inside policy should validate");
    }

    #[test]
    fn validate_command_args_rejects_cmd_copy_destination_outside_policy() {
        let allowed = tempdir().expect("allowed");
        let workspace = allowed.path().join("workspace");
        std::fs::create_dir_all(&workspace).expect("mkdir workspace");
        let source = workspace.join("source.txt");
        std::fs::write(&source, "hello").expect("write file");
        let outside = tempdir().expect("outside");
        let dest = outside.path().join("dest.txt");
        let caps = CapabilitySet::new()
            .allow_path(allowed.path(), AccessMode::ReadWrite)
            .expect("allow path");
        let policy = compile_filesystem_policy(&caps);
        let args = vec![
            "/c".to_string(),
            "copy".to_string(),
            "source.txt".to_string(),
            dest.to_string_lossy().into_owned(),
        ];

        let err = validate_command_args(&policy, Path::new("cmd.exe"), &args, &workspace)
            .expect_err("copy destination outside policy should fail validation");
        assert!(
            err.to_string().contains("absolute path argument")
                || err.to_string().contains("destination path argument")
        );
    }

    #[test]
    fn validate_command_args_accepts_powershell_get_content_inside_policy() {
        let dir = tempdir().expect("tempdir");
        let workspace = dir.path().join("workspace");
        std::fs::create_dir_all(&workspace).expect("mkdir workspace");
        let file = workspace.join("inside.txt");
        std::fs::write(&file, "hello").expect("write file");
        let caps = CapabilitySet::new()
            .allow_path(dir.path(), AccessMode::ReadWrite)
            .expect("allow path");
        let policy = compile_filesystem_policy(&caps);
        let args = vec!["-Command".to_string(), "Get-Content inside.txt".to_string()];

        validate_command_args(&policy, Path::new("powershell.exe"), &args, &workspace)
            .expect("PowerShell Get-Content inside policy should validate");
    }

    #[test]
    fn validate_command_args_rejects_powershell_copy_destination_outside_policy() {
        let allowed = tempdir().expect("allowed");
        let workspace = allowed.path().join("workspace");
        std::fs::create_dir_all(&workspace).expect("mkdir workspace");
        let source = workspace.join("source.txt");
        std::fs::write(&source, "hello").expect("write file");
        let outside = tempdir().expect("outside");
        let dest = outside.path().join("dest.txt");
        let caps = CapabilitySet::new()
            .allow_path(allowed.path(), AccessMode::ReadWrite)
            .expect("allow path");
        let policy = compile_filesystem_policy(&caps);
        let args = vec![
            "-Command".to_string(),
            format!(
                "Copy-Item source.txt -Destination '{}'",
                dest.to_string_lossy()
            ),
        ];

        let err = validate_command_args(&policy, Path::new("powershell.exe"), &args, &workspace)
            .expect_err("PowerShell copy destination outside policy should fail");
        assert!(
            err.to_string().contains("absolute path argument")
                || err.to_string().contains("PowerShell destination path")
        );
    }

    #[test]
    fn validate_command_args_accepts_xcopy_inside_policy() {
        let dir = tempdir().expect("tempdir");
        let workspace = dir.path().join("workspace");
        std::fs::create_dir_all(&workspace).expect("mkdir workspace");
        let source = workspace.join("source.txt");
        std::fs::write(&source, "hello").expect("write file");
        let caps = CapabilitySet::new()
            .allow_path(dir.path(), AccessMode::ReadWrite)
            .expect("allow path");
        let policy = compile_filesystem_policy(&caps);
        let args = vec!["source.txt".to_string(), "dest.txt".to_string()];

        validate_command_args(&policy, Path::new("xcopy.exe"), &args, &workspace)
            .expect("xcopy inside policy should validate");
    }

    #[test]
    fn validate_command_args_rejects_robocopy_destination_outside_policy() {
        let allowed = tempdir().expect("allowed");
        let workspace = allowed.path().join("workspace");
        std::fs::create_dir_all(&workspace).expect("mkdir workspace");
        let source = workspace.join("source");
        std::fs::create_dir_all(&source).expect("mkdir source");
        let outside = tempdir().expect("outside");
        let dest = outside.path().join("dest");
        let caps = CapabilitySet::new()
            .allow_path(allowed.path(), AccessMode::ReadWrite)
            .expect("allow path");
        let policy = compile_filesystem_policy(&caps);
        let args = vec![
            source.to_string_lossy().into_owned(),
            dest.to_string_lossy().into_owned(),
        ];

        let err = validate_command_args(&policy, Path::new("robocopy.exe"), &args, &workspace)
            .expect_err("robocopy destination outside policy should fail");
        assert!(
            err.to_string().contains("absolute path argument")
                || err.to_string().contains("robocopy destination path")
        );
    }

    #[test]
    fn validate_command_args_accepts_cscript_paths_inside_policy() {
        let dir = tempdir().expect("tempdir");
        let workspace = dir.path().join("workspace");
        std::fs::create_dir_all(&workspace).expect("mkdir workspace");
        let script = workspace.join("copy.vbs");
        std::fs::write(&script, "WScript.Echo \"ok\"").expect("write script");
        let source = workspace.join("source.txt");
        std::fs::write(&source, "hello").expect("write source");
        let caps = CapabilitySet::new()
            .allow_path(dir.path(), AccessMode::ReadWrite)
            .expect("allow path");
        let policy = compile_filesystem_policy(&caps);
        let args = vec![
            "//NoLogo".to_string(),
            "copy.vbs".to_string(),
            "source.txt".to_string(),
            "dest.txt".to_string(),
        ];

        validate_command_args(&policy, Path::new("cscript.exe"), &args, &workspace)
            .expect("cscript paths inside policy should validate");
    }

    #[test]
    fn validate_command_args_rejects_cscript_destination_outside_policy() {
        let allowed = tempdir().expect("allowed");
        let workspace = allowed.path().join("workspace");
        std::fs::create_dir_all(&workspace).expect("mkdir workspace");
        let script = workspace.join("copy.vbs");
        std::fs::write(&script, "WScript.Echo \"ok\"").expect("write script");
        let source = workspace.join("source.txt");
        std::fs::write(&source, "hello").expect("write source");
        let outside = tempdir().expect("outside");
        let dest = outside.path().join("dest.txt");
        let caps = CapabilitySet::new()
            .allow_path(allowed.path(), AccessMode::ReadWrite)
            .expect("allow path");
        let policy = compile_filesystem_policy(&caps);
        let args = vec![
            "//NoLogo".to_string(),
            "copy.vbs".to_string(),
            "source.txt".to_string(),
            dest.to_string_lossy().into_owned(),
        ];

        let err = validate_command_args(&policy, Path::new("cscript.exe"), &args, &workspace)
            .expect_err("cscript destination outside policy should fail");
        assert!(
            err.to_string().contains("absolute path argument")
                || err
                    .to_string()
                    .contains("Windows Script Host path argument")
        );
    }

    #[test]
    fn validate_command_args_accepts_findstr_inside_policy() {
        let dir = tempdir().expect("tempdir");
        let workspace = dir.path().join("workspace");
        std::fs::create_dir_all(&workspace).expect("mkdir workspace");
        let file = workspace.join("inside.txt");
        std::fs::write(&file, "needle").expect("write file");
        let caps = CapabilitySet::new()
            .allow_path(dir.path(), AccessMode::ReadWrite)
            .expect("allow path");
        let policy = compile_filesystem_policy(&caps);
        let args = vec![
            "/c:needle".to_string(),
            "needle".to_string(),
            "inside.txt".to_string(),
        ];

        validate_command_args(&policy, Path::new("findstr.exe"), &args, &workspace)
            .expect("findstr file inside policy should validate");
    }

    #[test]
    fn validate_command_args_rejects_fc_file_outside_policy() {
        let allowed = tempdir().expect("allowed");
        let workspace = allowed.path().join("workspace");
        std::fs::create_dir_all(&workspace).expect("mkdir workspace");
        let file = workspace.join("inside.txt");
        std::fs::write(&file, "same").expect("write file");
        let outside = tempdir().expect("outside");
        let outside_file = outside.path().join("outside.txt");
        std::fs::write(&outside_file, "same").expect("write outside file");
        let caps = CapabilitySet::new()
            .allow_path(allowed.path(), AccessMode::ReadWrite)
            .expect("allow path");
        let policy = compile_filesystem_policy(&caps);
        let args = vec![
            "inside.txt".to_string(),
            outside_file.to_string_lossy().into_owned(),
        ];

        let err = validate_command_args(&policy, Path::new("fc.exe"), &args, &workspace)
            .expect_err("fc path outside policy should fail");
        assert!(
            err.to_string().contains("absolute path argument")
                || err.to_string().contains("fc file argument")
        );
    }

    #[test]
    fn validate_command_args_accepts_find_inside_policy() {
        let dir = tempdir().expect("tempdir");
        let workspace = dir.path().join("workspace");
        std::fs::create_dir_all(&workspace).expect("mkdir workspace");
        let file = workspace.join("inside.txt");
        std::fs::write(&file, "needle").expect("write file");
        let caps = CapabilitySet::new()
            .allow_path(dir.path(), AccessMode::ReadWrite)
            .expect("allow path");
        let policy = compile_filesystem_policy(&caps);
        let args = vec![
            "/n".to_string(),
            "needle".to_string(),
            "inside.txt".to_string(),
        ];

        validate_command_args(&policy, Path::new("find.exe"), &args, &workspace)
            .expect("find file inside policy should validate");
    }

    #[test]
    fn validate_command_args_rejects_comp_file_outside_policy() {
        let allowed = tempdir().expect("allowed");
        let workspace = allowed.path().join("workspace");
        std::fs::create_dir_all(&workspace).expect("mkdir workspace");
        let file = workspace.join("inside.txt");
        std::fs::write(&file, "same").expect("write file");
        let outside = tempdir().expect("outside");
        let outside_file = outside.path().join("outside.txt");
        std::fs::write(&outside_file, "same").expect("write outside file");
        let caps = CapabilitySet::new()
            .allow_path(allowed.path(), AccessMode::ReadWrite)
            .expect("allow path");
        let policy = compile_filesystem_policy(&caps);
        let args = vec![
            "inside.txt".to_string(),
            outside_file.to_string_lossy().into_owned(),
        ];

        let err = validate_command_args(&policy, Path::new("comp.exe"), &args, &workspace)
            .expect_err("comp path outside policy should fail");
        assert!(
            err.to_string().contains("absolute path argument")
                || err.to_string().contains("comp file argument")
        );
    }

    #[test]
    fn path_is_owned_by_current_user_returns_true_for_tempfile() {
        // Files we create in a tempdir are owned by the current user.
        let dir = tempdir().expect("tempdir");
        let file = dir.path().join("mine.txt");
        std::fs::write(&file, "x").expect("write file");

        let owned = path_is_owned_by_current_user(&file)
            .expect("owner read must succeed for a user-created tempfile");
        assert!(
            owned,
            "a file just created by the current user must be reported as owned"
        );
    }

    #[test]
    fn path_is_owned_by_current_user_returns_false_for_system_windows_dir() {
        // C:\Windows is owned by TrustedInstaller (or the system) on a clean
        // install and is NEVER owned by an unprivileged interactive user.
        // This test is the whole reason path_is_owned_by_current_user exists:
        // the label guard must skip labeling system paths to avoid
        // ERROR_ACCESS_DENIED from SetNamedSecurityInfoW.
        let system_root = std::env::var_os("SystemRoot")
            .unwrap_or_else(|| std::ffi::OsString::from(r"C:\Windows"));
        let system_root = PathBuf::from(system_root);
        // Only assert the shape; if a developer is somehow running tests as
        // the TrustedInstaller principal the assertion would flip — but in
        // that environment the label guard wouldn't need to skip anyway, so
        // the test would still reflect reality.
        let is_current = path_is_owned_by_current_user(&system_root)
            .expect("owner read must succeed for C:\\Windows (readable by everyone)");
        assert!(
            !is_current,
            "an unprivileged user must not be reported as the owner of {}",
            system_root.display()
        );
    }

    /// 260522-wn0 (v2) negative case: synthesize the `C:\poc\temp` failure mode
    /// in a sandboxed location — create a tempdir (user-owned), then
    /// programmatically replace its DACL with one that grants the **current
    /// user's explicit SID** `Modify` only (mask `0x1301BF`, missing the
    /// `WRITE_OWNER` bit). Assert that `try_set_mandatory_label` fails at
    /// the actual `SetNamedSecurityInfoW(LABEL_SECURITY_INFORMATION)` call
    /// (NOT at any pre-flight — v2 removed the broken effective-rights
    /// pre-flight) and that the catch-all
    /// `ERROR_ACCESS_DENIED` branch surfaces the WRITE_OWNER directive hint
    /// because `path_is_owned_by_current_user` reports `Ok(true)` on a
    /// `tempfile::tempdir()`-created path (proven by the existing regression
    /// test `path_is_owned_by_current_user_returns_true_for_tempfile`).
    ///
    /// **Why explicit user SID (not `Authenticated Users` /
    /// `BUILTIN\Administrators`):** `SetNamedSecurityInfoW(LABEL_*)`
    /// access-checks against the current-user SID under the UAC-filtered
    /// token. We need the synthesized DACL to deterministically lack
    /// `WRITE_OWNER` for that exact trustee so the apply call deterministically
    /// fails with `ERROR_ACCESS_DENIED` regardless of which groups the user
    /// belongs to under the full vs filtered token. An explicit user-SID
    /// ACE — not a group ACE — is the only way to be sure `WRITE_OWNER` is
    /// missing under both tokens.
    ///
    /// **Cleanup:** `0x1301BF` includes `DELETE` (0x00010000), so tempfile's
    /// Drop can still remove the dir. To allow Drop's recursive cleanup
    /// past the protected DACL we restore inheritance + Authenticated
    /// Users FullControl at end-of-test (best effort).
    ///
    /// The synthesized-DACL approach is preferred over a drive-root
    /// reproduction because it does NOT depend on the test runner's
    /// drive-root permissions or default `C:\` ACL state — it builds the
    /// failure shape from scratch inside a tempdir the test owns.
    #[test]
    fn try_set_mandatory_label_surfaces_directive_when_user_owned_apply_fails() {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Foundation::{CloseHandle, LocalFree, HANDLE};
        use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
        use windows_sys::Win32::Security::{
            GetSecurityDescriptorDacl, GetTokenInformation, TokenUser, DACL_SECURITY_INFORMATION,
            PROTECTED_DACL_SECURITY_INFORMATION, PSID, TOKEN_USER,
        };
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

        let dir = tempdir().expect("tempdir");
        let path = dir.path().to_path_buf();

        // 1. Resolve the current user SID, then format it as an SDDL-style
        //    string ("S-1-5-21-...") so we can embed it as the ACE trustee.
        let mut token: HANDLE = std::ptr::null_mut();
        let ok = unsafe {
            // SAFETY: GetCurrentProcess() returns a pseudo-handle; `&mut token`
            // is a valid out-pointer.
            OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)
        };
        assert_ne!(ok, 0, "test setup: OpenProcessToken must succeed");

        let mut required: u32 = 0;
        let _ = unsafe {
            // SAFETY: documented null+0 size-probe pattern.
            GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut required)
        };
        assert!(required > 0, "test setup: TokenUser size probe failed");
        let mut buffer: Vec<u8> = vec![0u8; required as usize];
        let ok = unsafe {
            // SAFETY: `buffer` sized per probe; `&mut required` is a valid out-pointer.
            GetTokenInformation(
                token,
                TokenUser,
                buffer.as_mut_ptr().cast(),
                required,
                &mut required,
            )
        };
        assert_ne!(
            ok, 0,
            "test setup: GetTokenInformation(TokenUser) must succeed"
        );
        let token_user = unsafe {
            // SAFETY: GetTokenInformation populated `buffer` with TOKEN_USER.
            &*(buffer.as_ptr() as *const TOKEN_USER)
        };
        let user_sid: PSID = token_user.User.Sid;
        assert!(
            !user_sid.is_null(),
            "test setup: TokenUser.Sid must not be null"
        );

        let mut sid_string_ptr: *mut u16 = std::ptr::null_mut();
        let ok = unsafe {
            // SAFETY: `user_sid` is a valid SID; out-pointer is valid local storage.
            // Returned PWSTR must be freed with LocalFree.
            ConvertSidToStringSidW(user_sid, &mut sid_string_ptr)
        };
        assert_ne!(ok, 0, "test setup: ConvertSidToStringSidW must succeed");
        assert!(!sid_string_ptr.is_null());
        let user_sid_string: String = unsafe {
            // SAFETY: `sid_string_ptr` was just populated by Convert...W with a
            // nul-terminated UTF-16 string.
            let mut len = 0usize;
            while *sid_string_ptr.add(len) != 0 {
                len += 1;
            }
            let slice = std::slice::from_raw_parts(sid_string_ptr, len);
            String::from_utf16(slice).expect("valid UTF-16 SID string")
        };
        unsafe {
            // SAFETY: `sid_string_ptr` was allocated by ConvertSidToStringSidW.
            let _ = LocalFree(sid_string_ptr as _);
        }
        unsafe {
            // SAFETY: `token` was opened above; closing exactly once.
            let _ = CloseHandle(token);
        }

        // 2. Build SDDL granting the explicit current-user SID Modify only
        //    (mask 0x1301BF). Mask bits enumerated:
        //      0x00000001 FILE_READ_DATA
        //      0x00000002 FILE_WRITE_DATA
        //      0x00000004 FILE_APPEND_DATA
        //      0x00000008 FILE_READ_EA
        //      0x00000010 FILE_WRITE_EA
        //      0x00000020 FILE_EXECUTE
        //      0x00000080 FILE_READ_ATTRIBUTES
        //      0x00000100 FILE_WRITE_ATTRIBUTES
        //      0x00010000 DELETE
        //      0x00020000 READ_CONTROL
        //      0x00100000 SYNCHRONIZE
        //    Total: 0x001301BF (NO WRITE_OWNER, NO WRITE_DAC).
        let sddl = format!("D:PAI(A;OICI;0x1301BF;;;{user_sid_string})");
        let wide_sddl: Vec<u16> = sddl.encode_utf16().chain(std::iter::once(0)).collect();

        let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        let ok = unsafe {
            // SAFETY: `wide_sddl` is nul-terminated; `&mut sd` is a valid out-pointer.
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                wide_sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut sd,
                std::ptr::null_mut(),
            )
        };
        assert_ne!(ok, 0, "test setup: SDDL parse must succeed for {sddl}");
        let _sd_guard = OwnedSecurityDescriptor(sd);

        // Extract the DACL from the synthetic SD.
        let mut dacl: *mut ACL = std::ptr::null_mut();
        let mut dacl_present: i32 = 0;
        let mut dacl_defaulted: i32 = 0;
        let ok = unsafe {
            // SAFETY: `sd` is valid; out-pointers are valid local storage.
            GetSecurityDescriptorDacl(sd, &mut dacl_present, &mut dacl, &mut dacl_defaulted)
        };
        assert_ne!(ok, 0, "test setup: DACL extract must succeed");
        assert_ne!(
            dacl_present, 0,
            "test setup: DACL must be present in synthetic SD"
        );

        // Apply the restricted DACL with PROTECTED_DACL_SECURITY_INFORMATION so
        // inheritance from the parent tempdir does not restore WRITE_OWNER.
        let wide_path: Vec<u16> = path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let status = unsafe {
            // SAFETY: `wide_path` nul-terminated; `dacl` lives in `sd`.
            SetNamedSecurityInfoW(
                wide_path.as_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                dacl,
                std::ptr::null(),
            )
        };
        assert_eq!(
            status, 0,
            "test setup: SetNamedSecurityInfoW(DACL) must succeed (status=0x{status:08X})"
        );

        // 3. The actual assertion: try_set_mandatory_label must return the new
        //    directive error WITHOUT reaching SetNamedSecurityInfoW(LABEL_).
        let result = try_set_mandatory_label(&path, 0x4);

        // 4. Best-effort cleanup BEFORE re-asserting: restore inheritance so
        //    tempfile::tempdir() Drop can remove the dir. We do this here
        //    (before the asserts) so a failed assertion still leaves the
        //    dir in a deletable state.
        let restore_sddl = "D:AI";
        let wide_restore_sddl: Vec<u16> = restore_sddl
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let mut restore_sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        let restore_parse = unsafe {
            // SAFETY: nul-terminated UTF-16 buffer; valid out-pointer.
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                wide_restore_sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut restore_sd,
                std::ptr::null_mut(),
            )
        };
        if restore_parse != 0 {
            let _restore_guard = OwnedSecurityDescriptor(restore_sd);
            let mut restore_dacl: *mut ACL = std::ptr::null_mut();
            let mut rp: i32 = 0;
            let mut rd: i32 = 0;
            let extract = unsafe {
                // SAFETY: `restore_sd` valid; out-pointers valid.
                GetSecurityDescriptorDacl(restore_sd, &mut rp, &mut restore_dacl, &mut rd)
            };
            if extract != 0 {
                let _ = unsafe {
                    // SAFETY: wide_path nul-terminated; restore_dacl lives in restore_sd.
                    // UNPROTECTED_DACL_SECURITY_INFORMATION = 0x20000000 — drops the
                    // Protected flag so inheritance resumes.
                    SetNamedSecurityInfoW(
                        wide_path.as_ptr(),
                        SE_FILE_OBJECT,
                        DACL_SECURITY_INFORMATION | 0x2000_0000,
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                        restore_dacl,
                        std::ptr::null(),
                    )
                };
            }
        }

        // 5. Asserts (after cleanup, so a failure still allows tempdir drop).
        let err = result.expect_err(
            "try_set_mandatory_label must fail when the apply call hits ACCESS_DENIED on a user-owned WRITE_OWNER-stripped path",
        );
        let msg = err.to_string();
        assert!(
            matches!(err, NonoError::LabelApplyFailed { .. }),
            "must be LabelApplyFailed variant; got {err:?}"
        );
        assert!(
            msg.contains("WRITE_OWNER"),
            "directive hint must name WRITE_OWNER literally; got: {msg}"
        );
        assert!(
            msg.contains("%USERPROFILE%") || msg.contains("%TEMP%"),
            "directive hint must point user to a profile-tree working dir; got: {msg}"
        );
    }
}

// Phase 31 D-06: library-side guarantor that the lifted function still produces
// a token at Low IL (RID 0x1000). Mirrors the pre-lift assertion that lived in
// nono-cli's `low_integrity_primary_token_sets_low_il`; this version proves the
// new home crate works without going through `nono-cli`.
#[cfg(all(test, target_os = "windows"))]
#[allow(clippy::unwrap_used)]
mod app_container_tests {
    use super::{create_app_container_profile, derive_app_container_sid, package_sid_to_string};

    /// Plan 62-12: deriving a package SID from a well-formed AppContainer name
    /// succeeds, yields a non-null PSID, and its string form is an
    /// `S-1-15-2-*` (APPLICATION_PACKAGE_AUTHORITY) SID — a REAL OS SID class,
    /// unlike the synthetic `S-1-5-117-*` session SID. Derivation needs no
    /// elevation and is deterministic from the name.
    #[test]
    fn derive_app_container_sid_yields_package_sid_string() {
        let name = "nono.session.deadbeefcafebabe0123456789abcdef";
        let sid = derive_app_container_sid(name).expect("derive must succeed for a valid name");
        assert!(
            !sid.as_psid().is_null(),
            "derived package PSID must be non-null"
        );

        let s = package_sid_to_string(&sid).expect("package SID must stringify");
        assert!(
            s.starts_with("S-1-15-2-"),
            "package SID must be S-1-15-2-* (APPLICATION_PACKAGE_AUTHORITY); got {s}"
        );
    }

    /// Plan 62-12: the derivation is deterministic — the same name yields the
    /// same package SID string. This is the load-bearing property of the
    /// single-source invariant (broker and WFP both derive from the same name).
    #[test]
    fn derive_app_container_sid_is_deterministic_for_same_name() {
        let name = "nono.session.0011223344556677889900aabbccddee";
        let a = package_sid_to_string(&derive_app_container_sid(name).expect("derive a"))
            .expect("stringify a");
        let b = package_sid_to_string(&derive_app_container_sid(name).expect("derive b"))
            .expect("stringify b");
        assert_eq!(
            a, b,
            "same name must derive the same package SID (single-source)"
        );
    }

    /// Plan 62-12 FAIL-CLOSED: an empty AppContainer name is rejected before
    /// any FFI call (a null/empty moniker must never silently derive a SID).
    #[test]
    fn derive_app_container_sid_rejects_empty_name() {
        match derive_app_container_sid("") {
            Err(super::NonoError::SandboxInit(_)) => {}
            other => panic!(
                "empty-name rejection must be a SandboxInit error; got {:?}",
                other.map(|_| "Ok(<sid>)")
            ),
        }
    }

    /// Plan 62-13 Task 1: registering an AppContainer profile returns a guard,
    /// double-registration (ERROR_ALREADY_EXISTS) is tolerated (still Ok), and
    /// after the guard drops a fresh registration succeeds again.
    ///
    /// CreateAppContainerProfile is a per-USER profile op (no elevation needed),
    /// but it may still be environment-sensitive in some CI sandboxes. We assert
    /// Ok in the normal case; if the environment rejects it we document the limit
    /// rather than fail the suite (the live elevated UAT is the proof).
    #[test]
    fn create_app_container_profile_round_trips() {
        // Unique per-process name so concurrent test runs never collide and a
        // crashed prior run cannot poison this one.
        let name = format!("nono.test.{}", std::process::id());

        let first = match create_app_container_profile(&name) {
            Ok(guard) => guard,
            Err(err) => {
                eprintln!(
                    "skipping create_app_container_profile_round_trips: \
                     CreateAppContainerProfile rejected in this environment: {err} \
                     (the live elevated UAT is the proof for this FFI)"
                );
                return;
            }
        };

        // Second create with the SAME name → ERROR_ALREADY_EXISTS, tolerated as Ok.
        let second = create_app_container_profile(&name)
            .expect("second create_app_container_profile (ALREADY_EXISTS) must still be Ok");
        drop(second);
        drop(first); // Drop deletes the profile.

        // After the profile was deleted on Drop, a fresh registration succeeds.
        let again = create_app_container_profile(&name)
            .expect("create after Drop-delete must succeed fresh");
        drop(again);
    }

    /// An empty AppContainer profile name fails closed with `SandboxInit`
    /// (never registers a nameless profile).
    #[test]
    fn create_app_container_profile_empty_name_fails_closed() {
        match create_app_container_profile("") {
            Err(super::NonoError::SandboxInit(_)) => {}
            other => panic!(
                "empty profile name must yield SandboxInit; got {:?}",
                other.map(|_| "Ok(<profile>)")
            ),
        }
    }
}

#[cfg(all(test, target_os = "windows"))]
mod create_low_integrity_primary_token_tests {
    use super::{create_low_integrity_primary_token, OwnedHandle};
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::Security::{
        GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TokenIntegrityLevel,
        TOKEN_MANDATORY_LABEL,
    };
    use windows_sys::Win32::System::SystemServices::SECURITY_MANDATORY_LOW_RID;

    /// Phase 31 D-06: library-side guarantor that the lifted function still
    /// produces a token at Low IL (RID 0x1000). Acceptance #3 (write-deny)
    /// depends on this — RESEARCH Assumption A2.
    #[test]
    #[allow(clippy::unwrap_used)]
    fn create_low_integrity_primary_token_returns_low_il_token() {
        let token = create_low_integrity_primary_token().expect(
            "create_low_integrity_primary_token must succeed in a normal user-logon test process",
        );
        assert!(
            !token.0.is_null(),
            "low-integrity primary token handle is non-null"
        );

        // Two-call GetTokenInformation pattern: probe size, then fetch.
        let mut needed: u32 = 0;
        unsafe {
            // SAFETY: Probe call with a null buffer is the documented
            // size-discovery pattern. ERROR_INSUFFICIENT_BUFFER is expected.
            GetTokenInformation(
                token.0,
                TokenIntegrityLevel,
                std::ptr::null_mut(),
                0,
                &mut needed,
            );
        }
        assert!(
            needed >= std::mem::size_of::<TOKEN_MANDATORY_LABEL>() as u32,
            "TokenIntegrityLevel buffer size should be at least \
             size_of::<TOKEN_MANDATORY_LABEL>(); got {needed}"
        );

        let mut buf = vec![0u8; needed as usize];
        let ok = unsafe {
            // SAFETY: `buf` is sized by the probe call above; `token.0` is a
            // valid HANDLE owned by `token`.
            GetTokenInformation(
                token.0,
                TokenIntegrityLevel,
                buf.as_mut_ptr() as *mut _,
                needed,
                &mut needed,
            )
        };
        assert!(
            ok != 0,
            "GetTokenInformation(TokenIntegrityLevel) must succeed on a duplicated token"
        );

        // SAFETY: GetTokenInformation populated `buf` with a
        // TOKEN_MANDATORY_LABEL prefix; layout is documented in the Win32 SDK.
        let label = unsafe { &*(buf.as_ptr() as *const TOKEN_MANDATORY_LABEL) };
        // SAFETY: `label.Label.Sid` is a valid SID pointer for the duration of
        // `buf`'s lifetime; `GetSidSubAuthorityCount` returns a valid pointer.
        let count = unsafe { *GetSidSubAuthorityCount(label.Label.Sid) };
        assert!(
            count > 0,
            "integrity-label SID must have at least one sub-authority; got {count}"
        );
        // SAFETY: same SID pointer is still valid; `(count - 1)` is in-range.
        let last = unsafe { *GetSidSubAuthority(label.Label.Sid, (count - 1) as u32) };
        assert_eq!(
            last, SECURITY_MANDATORY_LOW_RID as u32,
            "duplicated token must be at Low integrity (RID 0x1000); got 0x{last:x}"
        );
    }

    /// Phase 31 D-06: validate `OwnedHandle::Drop` does not panic / double-close.
    /// Exercises the lifted RAII wrapper directly.
    #[test]
    #[allow(clippy::unwrap_used)]
    fn owned_handle_drop_is_safe_for_low_il_token() {
        let token = create_low_integrity_primary_token()
            .expect("create_low_integrity_primary_token must succeed");
        assert!(!token.0.is_null());
        // Explicit drop closes the handle exactly once. If `OwnedHandle::Drop`
        // were ill-formed, this would panic, abort, or surface as
        // ERROR_INVALID_HANDLE on a recycled handle value in a later test.
        drop(token);
    }

    /// Phase 31 D-06: confirm `OwnedHandle` Drop is a no-op when the inner
    /// HANDLE is null. This guards Pitfall 5 (double-close) at the
    /// boundary where a null sentinel can flow through.
    #[test]
    fn owned_handle_drop_on_null_is_noop() {
        let null_handle: HANDLE = std::ptr::null_mut();
        let owned = OwnedHandle(null_handle);
        // Must not panic, abort, or call CloseHandle(null).
        drop(owned);
    }
}

/// Library-level tests for the DACL session-SID grant/revoke primitives
/// (`grant_sid_write_on_path` / `revoke_sid_on_path`). Self-contained imports
/// (this module does NOT `use super::*`) so the FFI symbols resolve regardless
/// of which parent `use` items are in scope.
#[cfg(all(test, target_os = "windows"))]
#[allow(clippy::unwrap_used)]
mod dacl_grant_tests {
    use super::{grant_sid_traverse_on_path, grant_sid_write_on_path, revoke_sid_on_path};
    use crate::error::NonoError;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use tempfile::tempdir;
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Authorization::{
        ConvertStringSidToSidW, GetNamedSecurityInfoW, SE_FILE_OBJECT,
    };
    use windows_sys::Win32::Security::{
        EqualSid, GetAce, ACCESS_ALLOWED_ACE, ACL, DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR,
        PSID,
    };
    use windows_sys::Win32::System::SystemServices::ACCESS_ALLOWED_ACE_TYPE;

    /// A unique synthetic SID, shaped like `generate_session_sid`'s
    /// `S-1-5-117-...` output but with fixed sub-authorities for a deterministic
    /// round-trip. Pre-exists in NO real ACE, so REVOKE removes only what we add.
    const TEST_SESSION_SID: &str = "S-1-5-117-1-2-3-4";

    /// Returns true iff `path`'s DACL contains at least one **ALLOW** ACE
    /// whose trustee SID equals `sid`. Walks the DACL (vs the SACL the label
    /// tests walk).
    ///
    /// Phase 118 D-08 fix: this used to skip the `AceType` check entirely
    /// (reading `SidStart` directly on the assumption that "we only ever add
    /// allow-ACEs" — true when every caller in this test module only called
    /// grant wrappers). That assumption broke the moment `deny_sid_on_path`
    /// landed in the same module: this reader would report `true` for a
    /// DENY ACE too, since `ACCESS_ALLOWED_ACE` and `ACCESS_DENIED_ACE` share
    /// the same `Header`/`Mask`/`SidStart` layout. Explicitly checking
    /// `AceType == ACCESS_ALLOWED_ACE_TYPE` makes this reader genuinely
    /// ALLOW-only, which is what every existing caller's assertion already
    /// assumed, and what `deny_then_revoke_sid_round_trips_on_tempdir`'s
    /// perturbation proof (a DENY ACE must never satisfy this reader) needs
    /// to be a real check rather than a vacuous one.
    fn dacl_contains_sid(path: &Path, sid: &str) -> bool {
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
                // SAFETY: every ACE begins with an ACE_HEADER; `GetAce`
                // guarantees `ace` points at a live ACE of at least header
                // size. Read AceType via the shared header layout BEFORE any
                // type-specific cast (see the doc comment above for why this
                // check is load-bearing, not defensive decoration).
                let ace_type =
                    unsafe { (*(ace as *const windows_sys::Win32::Security::ACE_HEADER)).AceType };
                if u32::from(ace_type) != ACCESS_ALLOWED_ACE_TYPE {
                    continue;
                }
                // SAFETY: AceType checked above == ACCESS_ALLOWED_ACE_TYPE,
                // so this cast matches the ACE's real layout. allow/deny ACEs
                // share the SidStart offset, but only allow-ACEs reach here.
                let ace_sid = unsafe {
                    (&(*(ace as *const ACCESS_ALLOWED_ACE)).SidStart) as *const u32 as PSID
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

    /// Round-trip on a directory (inheritable): grant adds the SID ACE, revoke
    /// removes it.
    #[test]
    fn grant_then_revoke_sid_round_trips_on_tempdir() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path();

        assert!(
            !dacl_contains_sid(path, TEST_SESSION_SID),
            "test precondition: synthetic SID must not pre-exist in the DACL"
        );

        grant_sid_write_on_path(path, TEST_SESSION_SID, /*inheritable=*/ true).expect("grant");
        assert!(
            dacl_contains_sid(path, TEST_SESSION_SID),
            "after grant, the DACL must contain the synthetic SID's allow-ACE"
        );

        revoke_sid_on_path(path, TEST_SESSION_SID).expect("revoke");
        assert!(
            !dacl_contains_sid(path, TEST_SESSION_SID),
            "after revoke, the synthetic SID's ACE must be gone"
        );
    }

    /// A single-file grant (inheritable = false) round-trips, and a malformed
    /// SID string fails closed with `DaclApplyFailed`.
    #[test]
    fn grant_single_file_and_invalid_sid_fails_closed() {
        let dir = tempdir().expect("tempdir");
        let file = dir.path().join("note.txt");
        std::fs::write(&file, "x").expect("write file");

        grant_sid_write_on_path(&file, TEST_SESSION_SID, /*inheritable=*/ false).expect("grant");
        assert!(dacl_contains_sid(&file, TEST_SESSION_SID));
        revoke_sid_on_path(&file, TEST_SESSION_SID).expect("revoke");
        assert!(!dacl_contains_sid(&file, TEST_SESSION_SID));

        let err = grant_sid_write_on_path(&file, "not-a-sid", false)
            .expect_err("malformed SID must fail closed");
        assert!(
            matches!(err, NonoError::DaclApplyFailed { .. }),
            "malformed SID must yield DaclApplyFailed; got {err:?}"
        );
    }

    /// Plan 62-13 Task 1: the traverse-only grant adds the SID's ACE on a
    /// tempdir and `revoke_sid_on_path` removes it (mirrors
    /// `grant_then_revoke_sid_round_trips_on_tempdir`). The package-SID-shaped
    /// SID (`S-1-15-2-*`) pre-exists in NO real ACE, so revoke removes only what
    /// the grant added.
    #[test]
    fn grant_traverse_then_revoke_round_trips_on_tempdir() {
        // A package-SID-shaped (S-1-15-2-*) test SID — the real ancestor-traverse
        // grantee is a per-run package SID of this shape. On no real ACE.
        const TEST_PACKAGE_SID: &str = "S-1-15-2-1-2-3-4-5-6-7-8-9-10-11";

        let dir = tempdir().expect("tempdir");
        let path = dir.path();

        assert!(
            !dacl_contains_sid(path, TEST_PACKAGE_SID),
            "test precondition: package SID must not pre-exist in the DACL"
        );

        grant_sid_traverse_on_path(path, TEST_PACKAGE_SID).expect("grant traverse");
        assert!(
            dacl_contains_sid(path, TEST_PACKAGE_SID),
            "after grant, the DACL must contain the package SID's traverse allow-ACE"
        );

        revoke_sid_on_path(path, TEST_PACKAGE_SID).expect("revoke");
        assert!(
            !dacl_contains_sid(path, TEST_PACKAGE_SID),
            "after revoke, the package SID's ACE must be gone"
        );
    }

    /// A malformed SID string fails the traverse grant closed with
    /// `DaclApplyFailed` (never a silent no-op).
    #[test]
    fn grant_traverse_invalid_sid_fails_closed() {
        let dir = tempdir().expect("tempdir");
        let err = grant_sid_traverse_on_path(dir.path(), "not-a-sid")
            .expect_err("malformed SID must fail closed");
        assert!(
            matches!(err, NonoError::DaclApplyFailed { .. }),
            "malformed SID must yield DaclApplyFailed; got {err:?}"
        );
    }

    // Package-SID-shaped test SID (S-1-15-2-*) for the read-grant primitive.
    const TEST_PACKAGE_SID: &str = "S-1-15-2-10-20-30-40-50-60-70";

    /// `grant_sid_read_on_path` adds the package-SID ACE to a tempfile's DACL
    /// and `revoke_sid_on_path` removes it (round-trip, FIX 1 primitive test).
    #[test]
    fn grant_read_then_revoke_sid_round_trips_on_tempfile() {
        use super::grant_sid_read_on_path;

        let dir = tempdir().expect("tempdir");
        let file = dir.path().join("rendezvous.json");
        std::fs::write(&file, b"{}").expect("write rendezvous stub");

        assert!(
            !dacl_contains_sid(&file, TEST_PACKAGE_SID),
            "test precondition: package SID must not pre-exist on file DACL"
        );

        grant_sid_read_on_path(&file, TEST_PACKAGE_SID).expect("grant read");
        assert!(
            dacl_contains_sid(&file, TEST_PACKAGE_SID),
            "after grant the package SID's ACE must be present on the DACL"
        );

        revoke_sid_on_path(&file, TEST_PACKAGE_SID).expect("revoke");
        assert!(
            !dacl_contains_sid(&file, TEST_PACKAGE_SID),
            "after revoke the package SID's ACE must be absent from the DACL"
        );
    }

    /// A malformed SID string fails the read grant closed with
    /// `DaclApplyFailed` (never a silent no-op).
    #[test]
    fn grant_read_invalid_sid_fails_closed() {
        use super::grant_sid_read_on_path;

        let dir = tempdir().expect("tempdir");
        let file = dir.path().join("rendezvous-bad.json");
        std::fs::write(&file, b"{}").expect("write stub");

        let err =
            grant_sid_read_on_path(&file, "not-a-sid").expect_err("malformed SID must fail closed");
        assert!(
            matches!(err, NonoError::DaclApplyFailed { .. }),
            "malformed SID must yield DaclApplyFailed; got {err:?}"
        );
    }

    // ── grant_sid_read_attributes_on_path tests (CPLT-01) ──────────────────

    /// `grant_sid_read_attributes_on_path` adds the package-SID ACE to a
    /// tempdir's DACL and `revoke_sid_on_path` removes it (round-trip).
    /// The mask is FILE_READ_ATTRIBUTES (0x80) — attribute-read only (D-09).
    #[test]
    fn grant_read_attributes_then_revoke_sid_round_trips_on_tempdir() {
        use super::grant_sid_read_attributes_on_path;

        // A package-SID-shaped (S-1-15-2-*) test SID — distinct from
        // TEST_PACKAGE_SID above to prevent any cross-test state leak.
        const TEST_RA_SID: &str = "S-1-15-2-100-200-300-400-500-600-700";

        let dir = tempdir().expect("tempdir");
        let path = dir.path();

        assert!(
            !dacl_contains_sid(path, TEST_RA_SID),
            "test precondition: package SID must not pre-exist in the DACL"
        );

        grant_sid_read_attributes_on_path(path, TEST_RA_SID).expect("grant read-attributes");
        assert!(
            dacl_contains_sid(path, TEST_RA_SID),
            "after grant, the DACL must contain the package SID's RA allow-ACE"
        );

        revoke_sid_on_path(path, TEST_RA_SID).expect("revoke");
        assert!(
            !dacl_contains_sid(path, TEST_RA_SID),
            "after revoke, the package SID's ACE must be absent from the DACL"
        );
    }

    /// `revoke_sid_on_path` after `grant_sid_read_attributes_on_path` leaves the
    /// original DACL intact (no pre-existing ACEs were removed).
    #[test]
    fn grant_read_attributes_revoke_preserves_original_dacl() {
        use super::grant_sid_read_attributes_on_path;

        const TEST_RA_SID: &str = "S-1-15-2-111-222-333-444-555-666-777";

        let dir = tempdir().expect("tempdir");
        let path = dir.path();

        // Capture the pre-grant state: the test SID is absent.
        assert!(
            !dacl_contains_sid(path, TEST_RA_SID),
            "precondition: SID absent before grant"
        );

        grant_sid_read_attributes_on_path(path, TEST_RA_SID).expect("grant");
        revoke_sid_on_path(path, TEST_RA_SID).expect("revoke");

        // After round-trip: SID is gone again.
        assert!(
            !dacl_contains_sid(path, TEST_RA_SID),
            "round-trip must leave the SID absent from the DACL"
        );
    }

    /// A malformed SID string fails the RA grant closed with `DaclApplyFailed`
    /// (never a silent no-op), mirroring `grant_read_invalid_sid_fails_closed`.
    #[test]
    fn grant_read_attributes_invalid_sid_fails_closed() {
        use super::grant_sid_read_attributes_on_path;

        let dir = tempdir().expect("tempdir");
        let err = grant_sid_read_attributes_on_path(dir.path(), "not-a-sid")
            .expect_err("malformed SID must fail closed");
        assert!(
            matches!(err, NonoError::DaclApplyFailed { .. }),
            "malformed SID must yield DaclApplyFailed; got {err:?}"
        );
    }

    // ── deny_sid_on_path tests (Phase 118 D-08 DACL half) ──────────────────

    /// Returns true iff `path`'s DACL contains a **DENY** (not allow) ACE
    /// whose trustee SID equals `sid`. `ACCESS_DENIED_ACE` shares
    /// `ACCESS_ALLOWED_ACE`'s layout (`Header`, `Mask`, `SidStart`) but this
    /// walk checks `ACE_HEADER::AceType` FIRST so a passing assertion cannot
    /// be satisfied by an accidentally-added ALLOW entry — the exact
    /// distinction D-08 depends on (see `deny_then_revoke_sid_round_trips`'s
    /// converse assertion against [`dacl_contains_sid`]).
    fn dacl_contains_deny_ace_for_sid(path: &Path, sid: &str) -> bool {
        use windows_sys::Win32::Security::{ACCESS_DENIED_ACE, ACE_HEADER};
        use windows_sys::Win32::System::SystemServices::ACCESS_DENIED_ACE_TYPE;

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
                // SAFETY: every ACE begins with an ACE_HEADER; reading it
                // here to check AceType before ANY type-specific cast is the
                // whole point of this helper.
                let header = unsafe { *(ace as *const ACE_HEADER) };
                if u32::from(header.AceType) != ACCESS_DENIED_ACE_TYPE {
                    continue;
                }
                // SAFETY: AceType checked above == ACCESS_DENIED_ACE_TYPE, so
                // this cast matches the ACE's real layout.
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

    /// `deny_sid_on_path` adds a DENY (not allow) ACE for the SID and
    /// `revoke_sid_on_path` removes it — the round-trip shape shared with
    /// every grant wrapper, but checked against the DENY-specific reader.
    /// Carries D-08's perturbation proof: a deny ACE must never be
    /// satisfiable by [`dacl_contains_sid`] (the ALLOW-only reader every
    /// grant test above uses), or this guard would be silently vacuous.
    #[test]
    fn deny_then_revoke_sid_round_trips_on_tempdir() {
        use super::deny_sid_on_path;

        const TEST_DENY_SID: &str = "S-1-5-117-9-8-7-6";

        let dir = tempdir().expect("tempdir");
        let path = dir.path();

        assert!(
            !dacl_contains_sid(path, TEST_DENY_SID),
            "precondition: no pre-existing allow ACE for the test SID"
        );
        assert!(
            !dacl_contains_deny_ace_for_sid(path, TEST_DENY_SID),
            "precondition: no pre-existing deny ACE for the test SID"
        );

        deny_sid_on_path(path, TEST_DENY_SID, super::SESSION_SID_WRITE_MASK).expect("deny");

        assert!(
            dacl_contains_deny_ace_for_sid(path, TEST_DENY_SID),
            "after deny_sid_on_path, the DACL must contain a DENY ace for the SID"
        );
        assert!(
            !dacl_contains_sid(path, TEST_DENY_SID),
            "perturbation proof: a deny ACE must NOT be readable as an allow \
             ACE — if this assertion ever fails, dacl_contains_deny_ace_for_sid \
             is not actually distinguishing ACE type and the guard is vacuous"
        );

        revoke_sid_on_path(path, TEST_DENY_SID).expect("revoke");
        assert!(
            !dacl_contains_deny_ace_for_sid(path, TEST_DENY_SID),
            "after revoke, the deny ACE must be gone (Phase 118 fix: revoke_sid_on_path \
             now manually walks and deletes ALLOW+DENY ACEs instead of relying on \
             SetEntriesInAclW(REVOKE_ACCESS), which was empirically found to skip \
             DENY-type ACEs for the trustee)"
        );
    }

    /// A malformed SID string fails the deny ACE closed with
    /// `DaclApplyFailed` (never a silent no-op), mirroring every other
    /// `grant_*_invalid_sid_fails_closed` sibling in this module.
    #[test]
    fn deny_invalid_sid_fails_closed() {
        use super::deny_sid_on_path;

        let dir = tempdir().expect("tempdir");
        let err = deny_sid_on_path(dir.path(), "not-a-sid", super::SESSION_SID_WRITE_MASK)
            .expect_err("malformed SID must fail closed");
        assert!(
            matches!(err, NonoError::DaclApplyFailed { .. }),
            "malformed SID must yield DaclApplyFailed; got {err:?}"
        );
    }
}

#[cfg(all(test, target_os = "windows"))]
#[allow(clippy::unwrap_used)]
mod protected_dacl_tests {
    use super::{
        apply_protected_dacl, create_dir_with_protected_dacl, create_file_with_protected_dacl,
        current_user_sid_string, dacl_to_sddl, owner_dacl_sddl, ProtectedAce, OWNER_RIGHTS_SID,
        PROTECTED_ACE_FULL_CONTROL, PROTECTED_ACE_READ,
    };
    use tempfile::tempdir;

    const UNRELATED_SID: &str = "S-1-5-117-9-8-7-6";

    fn base_entries() -> Vec<ProtectedAce> {
        vec![
            ProtectedAce {
                sid: "S-1-5-18".to_string(),
                mask: PROTECTED_ACE_FULL_CONTROL,
                inherit: false,
            },
            ProtectedAce {
                sid: "S-1-5-32-544".to_string(),
                mask: PROTECTED_ACE_FULL_CONTROL,
                inherit: false,
            },
            ProtectedAce {
                sid: current_user_sid_string().unwrap(),
                mask: PROTECTED_ACE_READ,
                inherit: false,
            },
        ]
    }

    #[test]
    fn protected_dacl_sddl_has_protected_flag_and_exact_aces() {
        let dir = tempdir().unwrap();
        let file = dir.path().join("f.json");
        std::fs::write(&file, b"{}").unwrap();
        apply_protected_dacl(&file, &base_entries()).unwrap();
        let sddl = dacl_to_sddl(&file).unwrap();
        assert!(sddl.starts_with("D:P"), "DACL must be protected: {sddl}");
        assert!(sddl.contains(";FA;;;SY)"), "SYSTEM full control: {sddl}");
        assert!(
            sddl.contains(";FA;;;BA)"),
            "Administrators full control: {sddl}"
        );
        assert_eq!(sddl.matches("(A;").count(), 3, "exactly 3 ACEs: {sddl}");

        // Phase 126.1 plan 19: an OWNER RIGHTS entry is rendered as `OW`.
        let ow_file = dir.path().join("ow.json");
        std::fs::write(&ow_file, b"{}").unwrap();
        apply_protected_dacl(&ow_file, &with_owner_rights(base_entries())).unwrap();
        let sddl = dacl_to_sddl(&ow_file).unwrap();
        assert!(sddl.starts_with("D:P"), "{sddl}");
        assert!(sddl.contains("(A;;FR;;;OW)"), "OW read-only ACE: {sddl}");
        assert_eq!(sddl.matches("(A;").count(), 4, "exactly 4 ACEs: {sddl}");
    }

    fn with_owner_rights(mut entries: Vec<ProtectedAce>) -> Vec<ProtectedAce> {
        entries.push(ProtectedAce {
            sid: OWNER_RIGHTS_SID.to_string(),
            mask: PROTECTED_ACE_READ,
            inherit: false,
        });
        entries
    }

    #[test]
    fn protected_dacl_create_dir_atomic() {
        let parent = tempdir().unwrap();
        let target = parent.path().join("x");
        create_dir_with_protected_dacl(&target, &base_entries()).unwrap();
        assert!(target.is_dir());
        let sddl = dacl_to_sddl(&target).unwrap();
        assert!(sddl.starts_with("D:P"), "protected from creation: {sddl}");
        assert!(!sddl.contains(";ID;"), "no inherited ACE: {sddl}");
        assert!(
            sddl.contains(";FA;;;SY)") && sddl.contains(";FA;;;BA)"),
            "{sddl}"
        );
        assert_eq!(sddl.matches("(A;").count(), 3, "exactly 3 ACEs: {sddl}");
        for alias in [";BU)", ";AU)", ";WD)", ";CO)"] {
            assert!(!sddl.contains(alias), "{alias} must not appear: {sddl}");
        }
        assert!(create_dir_with_protected_dacl(&parent.path().join("y"), &[]).is_err());
        assert!(
            !parent.path().join("y").exists(),
            "empty list creates nothing"
        );
    }

    #[test]
    fn protected_dacl_create_dir_refuses_existing() {
        let parent = tempdir().unwrap();
        let target = parent.path().join("x");
        create_dir_with_protected_dacl(&target, &base_entries()).unwrap();
        let err = create_dir_with_protected_dacl(&target, &base_entries()).unwrap_err();
        assert!(
            matches!(
                err,
                crate::error::NonoError::DaclApplyFailed { hresult: 183, .. }
            ),
            "ERROR_ALREADY_EXISTS expected: {err:?}"
        );
        // A plain pre-existing directory is not adopted either.
        let plain = parent.path().join("plain");
        std::fs::create_dir(&plain).unwrap();
        assert!(create_dir_with_protected_dacl(&plain, &base_entries()).is_err());
        assert!(
            !dacl_to_sddl(&plain).unwrap().starts_with("D:P"),
            "the pre-existing directory's DACL must be left untouched"
        );
    }

    /// Spike A14 turned into a regression test. Both halves run: without an
    /// OWNER RIGHTS ACE the owner re-applies the DACL (implicit WRITE_DAC);
    /// with it the re-application is denied while owner read still works.
    #[test]
    fn protected_dacl_owner_rights_strips_owner_write_dac() {
        let dir = tempdir().unwrap();

        // Control half: no OW ACE -> owner keeps implicit WRITE_DAC.
        let plain = dir.path().join("plain.json");
        std::fs::write(&plain, b"x").unwrap();
        apply_protected_dacl(&plain, &base_entries()).unwrap();
        apply_protected_dacl(&plain, &base_entries())
            .expect("without OW the owner must still be able to re-apply the DACL");

        // OW half.
        let g = dir.path().join("ow.json");
        std::fs::write(&g, b"x").unwrap();
        apply_protected_dacl(&g, &with_owner_rights(base_entries())).unwrap();
        assert_eq!(std::fs::read(&g).unwrap(), b"x", "owner read succeeds");
        let write = std::fs::OpenOptions::new().write(true).open(&g);
        assert_eq!(
            write.map(|_| ()).unwrap_err().raw_os_error(),
            Some(5),
            "owner write-open must be denied"
        );
        let reapply = apply_protected_dacl(&g, &base_entries()).unwrap_err();
        assert!(
            matches!(
                reapply,
                crate::error::NonoError::DaclApplyFailed { hresult: 5, .. }
            ),
            "owner re-application must be ACCESS_DENIED with OW present: {reapply:?}"
        );
    }

    #[test]
    fn protected_dacl_has_no_ace_for_unrelated_sid() {
        let dir = tempdir().unwrap();
        let file = dir.path().join("f.json");
        std::fs::write(&file, b"{}").unwrap();
        apply_protected_dacl(&file, &base_entries()).unwrap();
        let sddl = dacl_to_sddl(&file).unwrap();
        assert!(!sddl.contains(UNRELATED_SID), "{sddl}");
        // Perturbation: adding the unrelated SID must be visible in the SDDL.
        let mut entries = base_entries();
        entries.push(ProtectedAce {
            sid: UNRELATED_SID.to_string(),
            mask: PROTECTED_ACE_READ,
            inherit: false,
        });
        apply_protected_dacl(&file, &entries).unwrap();
        assert!(dacl_to_sddl(&file).unwrap().contains(UNRELATED_SID));
    }

    #[test]
    fn protected_dacl_refuses_empty_list_and_bad_sid() {
        let dir = tempdir().unwrap();
        let file = dir.path().join("f.json");
        std::fs::write(&file, b"{}").unwrap();
        assert!(apply_protected_dacl(&file, &[]).is_err());
        let bad = [ProtectedAce {
            sid: "not-a-sid".to_string(),
            mask: PROTECTED_ACE_READ,
            inherit: false,
        }];
        assert!(apply_protected_dacl(&file, &bad).is_err());
    }

    #[test]
    fn protected_dacl_current_user_sid_is_well_formed() {
        let sid = current_user_sid_string().unwrap();
        assert!(sid.starts_with("S-1-5-"), "{sid}");
    }

    /// Phase 126.1 plan 45: the chain-file entries shape (append-only writer).
    fn file_entries() -> Vec<ProtectedAce> {
        vec![
            ProtectedAce {
                sid: "S-1-5-18".to_string(),
                mask: PROTECTED_ACE_FULL_CONTROL,
                inherit: false,
            },
            ProtectedAce {
                sid: "S-1-5-32-544".to_string(),
                mask: PROTECTED_ACE_FULL_CONTROL,
                inherit: false,
            },
            ProtectedAce {
                sid: current_user_sid_string().unwrap(),
                mask: PROTECTED_ACE_READ | FILE_APPEND,
                inherit: false,
            },
            ProtectedAce {
                sid: OWNER_RIGHTS_SID.to_string(),
                mask: PROTECTED_ACE_READ,
                inherit: false,
            },
        ]
    }

    /// FILE_APPEND_DATA.
    const FILE_APPEND: u32 = 0x0004;
    /// FILE_APPEND_DATA | SYNCHRONIZE.
    const APPEND_ACCESS: u32 = 0x0010_0004;

    #[test]
    fn protected_file_create_exact_dacl() {
        let parent = tempdir().unwrap();
        // The parent carries an inheritable Everyone ACE: a file created with
        // an inherited DACL would show it (as `;ID;` ... `;;;WD)`).
        apply_protected_dacl(
            parent.path(),
            &[
                ProtectedAce {
                    sid: current_user_sid_string().unwrap(),
                    mask: PROTECTED_ACE_FULL_CONTROL,
                    inherit: true,
                },
                ProtectedAce {
                    sid: "S-1-1-0".to_string(),
                    mask: PROTECTED_ACE_FULL_CONTROL,
                    inherit: true,
                },
            ],
        )
        .unwrap();
        let control = parent.path().join("control.jsonl");
        std::fs::write(&control, b"").unwrap();
        assert!(
            owner_dacl_sddl(&control).unwrap().contains(";;;WD)"),
            "control: the parent's inheritable Everyone ACE must reach a plain file"
        );

        let target = parent.path().join("seg.jsonl");
        let file =
            create_file_with_protected_dacl(&target, &file_entries(), APPEND_ACCESS).unwrap();
        drop(file);
        let sddl = owner_dacl_sddl(&target).unwrap();
        let dacl = &sddl[sddl.find("D:").unwrap()..];
        assert!(dacl.starts_with("D:P"), "protected from creation: {sddl}");
        assert!(!dacl.contains(";ID;"), "no inherited ACE: {sddl}");
        assert!(!dacl.contains(";;;WD)"), "no Everyone ACE: {sddl}");
        assert_eq!(dacl.matches("(A;").count(), 4, "exactly 4 ACEs: {sddl}");
        assert!(
            dacl.contains("(A;;FA;;;SY)") && dacl.contains("(A;;FA;;;BA)"),
            "{sddl}"
        );
        assert!(dacl.contains("(A;;FR;;;OW)"), "{sddl}");
        let user = current_user_sid_string().unwrap();
        assert!(
            dacl.contains(&format!("(A;;0x12008d;;;{user})")),
            "user read+append: {sddl}"
        );
    }

    #[test]
    fn protected_file_create_refuses_existing() {
        let dir = tempdir().unwrap();
        let target = dir.path().join("seg.jsonl");
        std::fs::write(&target, b"original bytes").unwrap();
        let err = create_file_with_protected_dacl(&target, &file_entries(), APPEND_ACCESS)
            .map(|_| ())
            .unwrap_err();
        assert!(
            matches!(
                err,
                crate::error::NonoError::DaclApplyFailed { hresult: 80, .. }
            ),
            "ERROR_FILE_EXISTS expected: {err:?}"
        );
        assert_eq!(std::fs::read(&target).unwrap(), b"original bytes");
        assert!(
            !owner_dacl_sddl(&target).unwrap().contains("D:P"),
            "the existing file's DACL must be left untouched"
        );
    }

    #[test]
    fn protected_file_create_refuses_empty_entries() {
        let dir = tempdir().unwrap();
        let target = dir.path().join("seg.jsonl");
        let err = create_file_with_protected_dacl(&target, &[], APPEND_ACCESS)
            .map(|_| ())
            .unwrap_err();
        assert!(
            matches!(err, crate::error::NonoError::DaclApplyFailed { .. }),
            "{err:?}"
        );
        assert!(!target.exists(), "an empty list creates nothing");
    }

    #[test]
    fn protected_file_create_handle_appends() {
        use std::io::Write;
        let dir = tempdir().unwrap();
        let target = dir.path().join("seg.jsonl");
        let mut file =
            create_file_with_protected_dacl(&target, &file_entries(), APPEND_ACCESS).unwrap();
        file.write_all(b"line-1\n").unwrap();
        file.write_all(b"line-2\n").unwrap();
        drop(file);
        assert_eq!(std::fs::read(&target).unwrap(), b"line-1\nline-2\n");
        // A later append-only open (what the receipt writer does) works under
        // the protected DACL and appends.
        use std::os::windows::fs::OpenOptionsExt;
        let mut again = std::fs::OpenOptions::new()
            .append(true)
            .access_mode(APPEND_ACCESS)
            .open(&target)
            .unwrap();
        again.write_all(b"line-3\n").unwrap();
        drop(again);
        assert_eq!(std::fs::read(&target).unwrap(), b"line-1\nline-2\nline-3\n");
    }

    /// Phase 126.1 plan 08 Wave-0 spike (A4, A14). Run with
    /// `cargo test -p nono-sandbox --lib protected_dacl_spike -- --ignored --nocapture`
    /// from a NON-elevated shell. Measurements are recorded in
    /// 126.1-SPIKE-ACL.md.
    #[test]
    #[ignore = "spike: prints measurements, run manually"]
    fn protected_dacl_spike_a4_a14() {
        use std::io::Write;
        let dir = tempdir().unwrap();

        // A4: create, write via creating handle, THEN apply protected DACL
        // (SY:F BA:F user:R); owner can still read; same-user write fails.
        let f = dir.path().join("a4.json");
        {
            let mut h = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&f)
                .unwrap();
            h.write_all(b"initial").unwrap();
            apply_protected_dacl(&f, &base_entries()).unwrap();
            // Same creating handle still writes after DACL change:
            let more = h.write_all(b"-more");
            println!("A4 creating-handle write after DACL: {:?}", more.is_ok());
        }
        println!("A4 owner read: {:?}", std::fs::read(&f).map(|b| b.len()));
        println!(
            "A4 fresh write open: {:?}",
            std::fs::OpenOptions::new().write(true).open(&f).map(|_| ())
        );
        println!("A4 sddl: {}", dacl_to_sddl(&f).unwrap());

        // A14: OWNER RIGHTS (S-1-3-4) read-only ACE side effects.
        let g = dir.path().join("a14.json");
        std::fs::write(&g, b"x").unwrap();
        let mut e = base_entries();
        e.retain(|a| a.mask != PROTECTED_ACE_READ);
        e.push(ProtectedAce {
            sid: "S-1-3-4".to_string(),
            mask: PROTECTED_ACE_READ,
            inherit: false,
        });
        apply_protected_dacl(&g, &e).unwrap();
        println!("A14 sddl: {}", dacl_to_sddl(&g).unwrap());
        println!("A14 owner read: {:?}", std::fs::read(&g).map(|b| b.len()));
        println!(
            "A14 owner write open: {:?}",
            std::fs::OpenOptions::new().write(true).open(&g).map(|_| ())
        );
        // Can owner (no WRITE_DAC due to OWNER RIGHTS) still re-apply DACL?
        println!(
            "A14 owner re-apply DACL: {:?}",
            apply_protected_dacl(&g, &base_entries()).map(|_| ())
        );
    }
}

/// Phase 126.1 plan 54: the no-follow directory opens (holding and read-only),
/// the all-ACE label reader and its fail-closed read errors.
#[cfg(all(test, target_os = "windows"))]
#[allow(clippy::unwrap_used)]
mod no_follow_tests {
    use super::{
        label_aces_from_sacl, mandatory_label_aces_of_file, open_directory_holding,
        open_directory_no_follow_read, owner_dacl_sddl, owner_dacl_sddl_of_file,
        read_mandatory_label_ace, try_set_mandatory_label, MandatoryLabelAce, ACL,
        SYSTEM_MANDATORY_LABEL_NO_WRITE_UP,
    };
    use crate::error::NonoError;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use tempfile::tempdir;

    fn system32_exe(name: &str) -> PathBuf {
        let system_root = std::env::var_os("SystemRoot")
            .or_else(|| std::env::var_os("windir"))
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        system_root.join("System32").join(format!("{name}.exe"))
    }

    /// Creates a junction `link` -> `target`. Junctions need no privilege, so
    /// a failure here is a test failure (never a silent skip).
    fn make_junction(link: &Path, target: &Path) {
        let output = Command::new(system32_exe("cmd"))
            .args([
                "/c",
                "mklink",
                "/J",
                &link.to_string_lossy(),
                &target.to_string_lossy(),
            ])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "mklink /J failed: {}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn holding_open_plain_dir() {
        let root = tempdir().unwrap();
        let dir = root.path().join("plain");
        std::fs::create_dir(&dir).unwrap();
        let held = open_directory_holding(&dir).unwrap();
        assert_eq!(
            owner_dacl_sddl_of_file(&held, &dir).unwrap(),
            owner_dacl_sddl(&dir).unwrap()
        );
    }

    #[test]
    fn holding_open_blocks_rename_and_delete() {
        let root = tempdir().unwrap();
        let dir = root.path().join("held");
        let sibling = root.path().join("moved");
        std::fs::create_dir(&dir).unwrap();
        let held = open_directory_holding(&dir).unwrap();
        assert!(
            std::fs::rename(&dir, &sibling).is_err(),
            "rename of a held directory must fail"
        );
        assert!(
            std::fs::remove_dir(&dir).is_err(),
            "delete of a held (empty) directory must fail"
        );
        drop(held);
        std::fs::rename(&dir, &sibling).unwrap();
        std::fs::remove_dir(&sibling).unwrap();
    }

    #[test]
    fn read_only_open_does_not_block() {
        let root = tempdir().unwrap();
        let dir = root.path().join("read");
        let sibling = root.path().join("moved");
        std::fs::create_dir(&dir).unwrap();
        let handle = open_directory_no_follow_read(&dir).unwrap();
        std::fs::rename(&dir, &sibling).unwrap();
        drop(handle);
        assert!(sibling.is_dir());
    }

    #[test]
    fn both_opens_refuse_junction() {
        let root = tempdir().unwrap();
        let target = root.path().join("target");
        let link = root.path().join("link");
        std::fs::create_dir(&target).unwrap();
        make_junction(&link, &target);
        assert!(std::fs::metadata(&link).unwrap().is_dir(), "std follows it");
        for (name, result) in [
            ("holding", open_directory_holding(&link)),
            ("read-only", open_directory_no_follow_read(&link)),
        ] {
            let err = result
                .err()
                .unwrap_or_else(|| panic!("{name} open followed a junction"));
            assert!(err.to_string().contains("reparse point"), "{name}: {err}");
        }
        // Positive control: the target itself opens.
        open_directory_holding(&target).unwrap();
        open_directory_no_follow_read(&target).unwrap();
    }

    #[test]
    fn both_opens_refuse_file_and_missing() {
        let root = tempdir().unwrap();
        let file = root.path().join("file.txt");
        std::fs::write(&file, "x").unwrap();
        let missing = root.path().join("missing");
        for open in [open_directory_holding, open_directory_no_follow_read] {
            let err = open(&file).unwrap_err();
            assert!(err.to_string().contains("not a directory"), "{err}");
            match open(&missing).unwrap_err() {
                NonoError::Io(io) => assert_eq!(io.kind(), std::io::ErrorKind::NotFound),
                other => panic!("expected Io(NotFound), got {other:?}"),
            }
        }
    }

    #[test]
    fn mandatory_label_aces_all_aces() {
        let root = tempdir().unwrap();
        let dir = root.path().join("labelled");
        std::fs::create_dir(&dir).unwrap();
        {
            let held = open_directory_holding(&dir).unwrap();
            assert_eq!(mandatory_label_aces_of_file(&held, &dir).unwrap(), vec![]);
        }
        try_set_mandatory_label(&dir, SYSTEM_MANDATORY_LABEL_NO_WRITE_UP).unwrap();
        let held = open_directory_holding(&dir).unwrap();
        let aces = mandatory_label_aces_of_file(&held, &dir).unwrap();
        assert_eq!(aces.len(), 1, "{aces:?}");
        assert_eq!(aces[0].rid, 0x1000);
        assert_eq!(aces[0].mask, SYSTEM_MANDATORY_LABEL_NO_WRITE_UP);
        let by_path = read_mandatory_label_ace(&dir).unwrap();
        assert_eq!(by_path, Some((aces[0].rid, aces[0].mask, aces[0].flags)));
    }

    #[test]
    fn read_failure_is_not_apply() {
        let root = tempdir().unwrap();
        let missing = root.path().join("missing");
        let err = read_mandatory_label_ace(&missing).unwrap_err();
        let text = err.to_string();
        assert!(matches!(err, NonoError::Io(_)), "{err:?}");
        assert!(text.contains("reading"), "{text}");
        assert!(!text.to_ascii_lowercase().contains("apply"), "{text}");
    }

    /// A hand-built SACL: an 8-byte ACL header followed by one valid
    /// mandatory-label ACE (Low, mask 1) at offset 8, 20 bytes long. The
    /// buffer is 64 zeroed bytes, `u32`-aligned, so nothing is ever read
    /// outside it whatever the header claims.
    fn hand_built_sacl(ace_count: u16, acl_size: u16) -> [u32; 16] {
        let mut bytes = [0u8; 64];
        bytes[0] = 2; // ACL_REVISION
        bytes[2..4].copy_from_slice(&acl_size.to_le_bytes());
        bytes[4..6].copy_from_slice(&ace_count.to_le_bytes());
        // ACE header: type 0x11 (mandatory label), flags 0, size 20.
        bytes[8] = 0x11;
        bytes[10..12].copy_from_slice(&20u16.to_le_bytes());
        // Mask 1.
        bytes[12..16].copy_from_slice(&1u32.to_le_bytes());
        // SID S-1-16-4096: revision 1, 1 subauthority, authority 16.
        bytes[16] = 1;
        bytes[17] = 1;
        bytes[23] = 16;
        bytes[24..28].copy_from_slice(&0x1000u32.to_le_bytes());
        let mut words = [0u32; 16];
        for (index, word) in words.iter_mut().enumerate() {
            let at = index * 4;
            *word = u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]);
        }
        words
    }

    /// R5-B-IN-01: a second ACE that lies outside the ACL (AceCount 2, AclSize
    /// covering only the first) must fail the walk, never be skipped.
    #[test]
    fn mandatory_label_aces_truncated_second_ace_is_err() {
        let label = Path::new("hand-built");
        let good = hand_built_sacl(1, 28);
        // SAFETY: `good` is a live 64-byte, u32-aligned buffer and its ACL
        // header claims at most 28 bytes.
        let aces = unsafe { label_aces_from_sacl(good.as_ptr().cast::<ACL>(), label) }.unwrap();
        assert_eq!(
            aces,
            vec![MandatoryLabelAce {
                rid: 0x1000,
                mask: 1,
                flags: 0
            }]
        );
        let truncated = hand_built_sacl(2, 28);
        // SAFETY: as above.
        let result = unsafe { label_aces_from_sacl(truncated.as_ptr().cast::<ACL>(), label) };
        let err = result.unwrap_err();
        assert!(err.to_string().contains("malformed SACL"), "{err}");
        assert!(err.to_string().contains("reading"), "{err}");
    }
}

/// Phase 126.1 plan 72 Task 1: the level-parameterised mandatory-label
/// setter. Live, on `tempfile::tempdir()` directories under %TEMP% only.
#[cfg(all(test, target_os = "windows"))]
#[allow(clippy::unwrap_used)]
mod label_setter_tests {
    use super::{
        mandatory_label_aces_of_file, open_directory_holding, try_set_mandatory_label,
        try_set_mandatory_label_at, MandatoryLabelAce, MandatoryLevel,
        SYSTEM_MANDATORY_LABEL_NO_EXECUTE_UP, SYSTEM_MANDATORY_LABEL_NO_READ_UP,
        SYSTEM_MANDATORY_LABEL_NO_WRITE_UP,
    };
    use crate::error::NonoError;
    use std::path::Path;
    use tempfile::tempdir;

    fn label_aces(dir: &Path) -> Vec<MandatoryLabelAce> {
        let held = open_directory_holding(dir).unwrap();
        mandatory_label_aces_of_file(&held, dir).unwrap()
    }

    #[test]
    fn label_setter_medium_reads_back() {
        let root = tempdir().unwrap();
        let dir = root.path().join("medium");
        std::fs::create_dir(&dir).unwrap();
        try_set_mandatory_label_at(
            &dir,
            MandatoryLevel::Medium,
            SYSTEM_MANDATORY_LABEL_NO_WRITE_UP,
        )
        .unwrap();
        assert_eq!(
            label_aces(&dir),
            vec![MandatoryLabelAce {
                rid: 0x2000,
                mask: 0x1,
                flags: 0
            }]
        );
    }

    #[test]
    fn label_setter_replaces_low() {
        let root = tempdir().unwrap();
        let dir = root.path().join("low-then-medium");
        std::fs::create_dir(&dir).unwrap();
        try_set_mandatory_label(
            &dir,
            SYSTEM_MANDATORY_LABEL_NO_READ_UP | SYSTEM_MANDATORY_LABEL_NO_EXECUTE_UP,
        )
        .unwrap();
        assert_eq!(
            label_aces(&dir),
            vec![MandatoryLabelAce {
                rid: 0x1000,
                mask: 0x6,
                flags: 0
            }]
        );
        try_set_mandatory_label_at(
            &dir,
            MandatoryLevel::Medium,
            SYSTEM_MANDATORY_LABEL_NO_WRITE_UP,
        )
        .unwrap();
        // Exactly ONE ACE: the Low one is replaced, not kept beside it.
        assert_eq!(
            label_aces(&dir),
            vec![MandatoryLabelAce {
                rid: 0x2000,
                mask: 0x1,
                flags: 0
            }]
        );
    }

    #[test]
    fn label_setter_low_unchanged() {
        let root = tempdir().unwrap();
        for (name, mask) in [
            ("low-nwu", SYSTEM_MANDATORY_LABEL_NO_WRITE_UP),
            (
                "low-nru-nxu",
                SYSTEM_MANDATORY_LABEL_NO_READ_UP | SYSTEM_MANDATORY_LABEL_NO_EXECUTE_UP,
            ),
        ] {
            let dir = root.path().join(name);
            std::fs::create_dir(&dir).unwrap();
            try_set_mandatory_label(&dir, mask).unwrap();
            assert_eq!(
                label_aces(&dir),
                vec![MandatoryLabelAce {
                    rid: 0x1000,
                    mask,
                    flags: 0
                }],
                "{name}"
            );
        }
    }

    #[test]
    fn label_setter_error_variant() {
        let root = tempdir().unwrap();
        let missing = root.path().join("missing");
        let err = try_set_mandatory_label_at(
            &missing,
            MandatoryLevel::Medium,
            SYSTEM_MANDATORY_LABEL_NO_WRITE_UP,
        )
        .unwrap_err();
        match &err {
            NonoError::LabelApplyFailed { path, hint, .. } => {
                assert_eq!(path, &missing);
                assert!(hint.contains("level=Medium"), "{hint}");
            }
            other => panic!("expected LabelApplyFailed, got {other:?}"),
        }
        let low = try_set_mandatory_label(&missing, SYSTEM_MANDATORY_LABEL_NO_WRITE_UP)
            .unwrap_err()
            .to_string();
        assert!(low.contains("level=Low"), "{low}");
    }
}

/// Phase 126.1 plan 72 Task 2: the no-follow regular-file open. Live, on
/// `tempfile::tempdir()` trees under %TEMP% only.
#[cfg(all(test, target_os = "windows"))]
#[allow(clippy::unwrap_used)]
mod open_file_no_follow_tests {
    use super::{
        create_file_with_protected_dacl, current_user_sid_string, open_file_no_follow,
        ProtectedAce, OWNER_RIGHTS_SID, PROTECTED_ACE_FULL_CONTROL, PROTECTED_ACE_READ,
    };
    use std::io::{Read as _, Write as _};
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use tempfile::tempdir;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_APPEND_DATA, FILE_GENERIC_READ, FILE_SHARE_READ, FILE_SHARE_WRITE, SYNCHRONIZE,
    };

    /// `ERROR_PRIVILEGE_NOT_HELD`: the symlink right is missing.
    const ERROR_PRIVILEGE_NOT_HELD: i32 = 1314;
    /// `ERROR_SHARING_VIOLATION`.
    const ERROR_SHARING_VIOLATION: i32 = 32;
    /// The writing user's rights on a protected chain file (read + append).
    const CHAIN_FILE_USER_RIGHTS: u32 = 0x0012_008D;
    /// The append-only access a chain-file writer opens with.
    const APPEND_ONLY: u32 = FILE_APPEND_DATA | SYNCHRONIZE;

    fn system32_exe(name: &str) -> PathBuf {
        let system_root = std::env::var_os("SystemRoot")
            .or_else(|| std::env::var_os("windir"))
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        system_root.join("System32").join(format!("{name}.exe"))
    }

    /// Creates a junction `link` -> `target`. Junctions need no privilege, so
    /// a failure here is a test failure (never a silent skip).
    fn make_junction(link: &Path, target: &Path) {
        let output = Command::new(system32_exe("cmd"))
            .args([
                "/c",
                "mklink",
                "/J",
                &link.to_string_lossy(),
                &target.to_string_lossy(),
            ])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "mklink /J failed: {}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn open_file_no_follow_regular() {
        let root = tempdir().unwrap();
        let path = root.path().join("regular.txt");
        std::fs::write(&path, b"regular bytes").unwrap();
        let mut file = open_file_no_follow(&path, FILE_GENERIC_READ, FILE_SHARE_READ).unwrap();
        let mut contents = String::new();
        file.read_to_string(&mut contents).unwrap();
        assert_eq!(contents, "regular bytes");
    }

    #[test]
    fn open_file_no_follow_not_found() {
        let root = tempdir().unwrap();
        let err = open_file_no_follow(
            &root.path().join("missing.jsonl"),
            FILE_GENERIC_READ,
            FILE_SHARE_READ,
        )
        .unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::NotFound, "{err}");
    }

    #[test]
    fn open_file_no_follow_refuses_junction() {
        let root = tempdir().unwrap();
        let target = root.path().join("target");
        std::fs::create_dir(&target).unwrap();
        std::fs::write(target.join("inside.txt"), b"x").unwrap();
        let link = root.path().join("seg.jsonl");
        make_junction(&link, &target);
        assert!(std::fs::metadata(&link).unwrap().is_dir(), "std follows it");
        let err = open_file_no_follow(&link, FILE_GENERIC_READ, FILE_SHARE_READ)
            .err()
            .unwrap_or_else(|| panic!("open_file_no_follow returned Ok for a junction"));
        let text = err.to_string();
        assert!(text.contains("reparse point"), "{text}");
        assert!(text.contains(&link.display().to_string()), "{text}");
        assert!(!text.contains("is a directory"), "{text}");
    }

    #[test]
    fn open_file_no_follow_refuses_directory() {
        let root = tempdir().unwrap();
        let dir = root.path().join("seg.jsonl");
        std::fs::create_dir(&dir).unwrap();
        let err = open_file_no_follow(&dir, FILE_GENERIC_READ, FILE_SHARE_READ)
            .err()
            .unwrap_or_else(|| panic!("open_file_no_follow returned Ok for a directory"));
        let text = err.to_string();
        assert!(text.contains("is a directory"), "{text}");
        assert!(!text.contains("reparse point"), "{text}");
        assert!(text.contains(&dir.display().to_string()), "{text}");
    }

    #[test]
    fn open_file_no_follow_refuses_file_symlink() {
        let root = tempdir().unwrap();
        let target = root.path().join("victim.jsonl");
        std::fs::write(&target, b"victim bytes").unwrap();
        let link = root.path().join("seg.broker.jsonl");
        match std::os::windows::fs::symlink_file(&target, &link) {
            Ok(()) => {
                println!("symlink_privilege=true");
                assert_eq!(
                    std::fs::read(&link).unwrap(),
                    b"victim bytes",
                    "std follows it"
                );
                let result = open_file_no_follow(&link, FILE_GENERIC_READ, FILE_SHARE_READ);
                let err = match result {
                    Ok(mut file) => {
                        let mut bytes = Vec::new();
                        let _ = file.read_to_end(&mut bytes);
                        panic!(
                            "open_file_no_follow returned Ok for a file symlink (read {} bytes)",
                            bytes.len()
                        );
                    }
                    Err(err) => err,
                };
                let text = err.to_string();
                assert!(text.contains("reparse point"), "{text}");
                assert!(text.contains(&link.display().to_string()), "{text}");
            }
            Err(create_err) => {
                println!("symlink_privilege=false");
                assert_eq!(
                    create_err.raw_os_error(),
                    Some(ERROR_PRIVILEGE_NOT_HELD),
                    "symlink creation failed for a reason other than the privilege: {create_err}"
                );
            }
        }
    }

    #[test]
    fn open_file_no_follow_append_only_protected() {
        let root = tempdir().unwrap();
        let path = root.path().join("chain.jsonl");
        let user = current_user_sid_string().unwrap();
        let entries = [
            ProtectedAce {
                sid: "S-1-5-18".to_string(),
                mask: PROTECTED_ACE_FULL_CONTROL,
                inherit: false,
            },
            ProtectedAce {
                sid: "S-1-5-32-544".to_string(),
                mask: PROTECTED_ACE_FULL_CONTROL,
                inherit: false,
            },
            ProtectedAce {
                sid: user,
                mask: CHAIN_FILE_USER_RIGHTS,
                inherit: false,
            },
            ProtectedAce {
                sid: OWNER_RIGHTS_SID.to_string(),
                mask: PROTECTED_ACE_READ,
                inherit: false,
            },
        ];
        {
            let mut created =
                create_file_with_protected_dacl(&path, &entries, APPEND_ONLY).unwrap();
            created.write_all(b"first\n").unwrap();
        }
        let before = open_file_no_follow(&path, FILE_GENERIC_READ, FILE_SHARE_READ)
            .unwrap()
            .metadata()
            .unwrap()
            .len();
        let mut appender = open_file_no_follow(&path, APPEND_ONLY, FILE_SHARE_READ).unwrap();
        appender.write_all(b"abc").unwrap();
        let after = appender.metadata().unwrap().len();
        assert_eq!(after, before + 3, "before={before} after={after}");
    }

    #[test]
    fn open_file_no_follow_share_mode() {
        let root = tempdir().unwrap();
        let path = root.path().join("held.jsonl");
        std::fs::write(&path, b"held").unwrap();
        let held =
            open_file_no_follow(&path, FILE_GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE)
                .unwrap();
        let err = std::fs::remove_file(&path).unwrap_err();
        assert_eq!(err.raw_os_error(), Some(ERROR_SHARING_VIOLATION), "{err}");
        drop(held);
        // Control: once the handle is gone the delete succeeds.
        std::fs::remove_file(&path).unwrap();
    }
}

/// Phase 126.1 plan 54 Task 2: the final path by handle and the top-down,
/// no-follow ancestor walk.
#[cfg(all(test, target_os = "windows"))]
#[allow(clippy::unwrap_used)]
mod ancestor_walk_tests {
    use super::{
        final_path_of_handle, open_directory_no_follow_read, owner_dacl_sddl,
        same_path_by_component, strip_verbatim_prefix, walk_ancestors_no_follow,
    };
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::path::{Component, Path, PathBuf};
    use std::process::Command;
    use tempfile::TempDir;

    fn system32_exe(name: &str) -> PathBuf {
        let system_root = std::env::var_os("SystemRoot")
            .or_else(|| std::env::var_os("windir"))
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        system_root.join("System32").join(format!("{name}.exe"))
    }

    fn make_junction(link: &Path, target: &Path) {
        let output = Command::new(system32_exe("cmd"))
            .args([
                "/c",
                "mklink",
                "/J",
                &link.to_string_lossy(),
                &target.to_string_lossy(),
            ])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "mklink /J failed: {}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    /// A scratch root under %TEMP% and its LONG-FORM, non-verbatim path (the
    /// walk's documented input form).
    fn long_form_root() -> (TempDir, PathBuf) {
        let dir = tempfile::Builder::new()
            .prefix("walk-test-")
            .tempdir()
            .unwrap();
        let long = strip_verbatim_prefix(&std::fs::canonicalize(dir.path()).unwrap());
        (dir, long)
    }

    #[test]
    fn final_path_of_handle_matches() {
        let (_guard, root) = long_form_root();
        let dir = root.join("final");
        std::fs::create_dir(&dir).unwrap();
        let handle = open_directory_no_follow_read(&dir).unwrap();
        let final_path = final_path_of_handle(&handle).unwrap();
        let canonical = std::fs::canonicalize(&dir).unwrap();
        assert!(
            same_path_by_component(&final_path, &canonical),
            "{} vs {}",
            final_path.display(),
            canonical.display()
        );
        // Negative control: a sibling does not compare equal.
        assert!(!same_path_by_component(&final_path, &root.join("other")));
    }

    #[test]
    fn walk_top_down_order() {
        let (_guard, root) = long_form_root();
        let leaf = root.join("a").join("b").join("c");
        std::fs::create_dir_all(&leaf).unwrap();
        let walked = walk_ancestors_no_follow(&leaf).unwrap();
        let mut expected: Vec<PathBuf> = leaf.ancestors().skip(1).map(Path::to_path_buf).collect();
        expected.reverse();
        let got: Vec<PathBuf> = walked.iter().map(|(p, _)| p.clone()).collect();
        assert_eq!(got, expected);
        assert!(
            matches!(got[0].components().next_back(), Some(Component::RootDir)),
            "first entry is the volume root: {}",
            got[0].display()
        );
        assert_eq!(got.last().unwrap(), &root.join("a").join("b"));
        for (path, sddl) in &walked {
            assert!(
                sddl.starts_with("O:") && sddl.contains("D:"),
                "{}: {sddl}",
                path.display()
            );
        }
    }

    #[test]
    fn walk_refuses_intermediate_junction() {
        let (_guard, root) = long_form_root();
        let real = root.join("real");
        std::fs::create_dir_all(real.join("x")).unwrap();
        let junction = root.join("j");
        make_junction(&junction, &real);
        let through = junction.join("x").join("leaf");
        // The old by-path read follows the junction and succeeds.
        owner_dacl_sddl(&junction.join("x")).unwrap();
        let err = walk_ancestors_no_follow(&through).unwrap_err();
        let text = err.to_string();
        assert!(text.contains("reparse point"), "{text}");
        assert!(text.contains(&junction.display().to_string()), "{text}");
        // Positive control: the same tree through the real directory walks.
        walk_ancestors_no_follow(&real.join("x").join("leaf")).unwrap();
    }

    #[test]
    fn walk_refuses_relative_path() {
        assert!(walk_ancestors_no_follow(Path::new(r"a\b\c")).is_err());
    }

    /// Secondary structural guard: the walk compares every ancestor's final
    /// path (by handle) with the walked path, by component.
    #[test]
    fn walk_compares_final_path() {
        let source = include_str!("windows.rs");
        let start = source
            .find("pub fn walk_ancestors_no_follow(")
            .expect("walk present");
        let body = &source[start..];
        let end = body.find("\n\x7d\n").expect("walk body ends");
        let body = &body[..end];
        assert!(
            body.contains("open_directory_no_follow_read(ancestor)"),
            "{body}"
        );
        assert!(body.contains("final_path_of_handle(&handle)"), "{body}");
        assert!(
            body.contains("same_path_by_component(&final_path, ancestor)"),
            "{body}"
        );
        assert!(body.contains("owner_dacl_sddl_of_file(&handle"), "{body}");
        let compare = include_str!("windows.rs");
        let start = compare
            .find("fn same_path_by_component(")
            .expect("compare present");
        let compare = &compare[start..];
        let compare = &compare[..compare.find("\n\x7d\n").expect("compare ends")];
        assert!(compare.contains(".components()"), "{compare}");
        assert!(compare.contains("eq_ignore_ascii_case"), "{compare}");
    }

    /// The 8.3 short name of `long` (the last component only), or `None` when
    /// the volume has no short name for it.
    fn short_name_of(long: &Path) -> Option<std::ffi::OsString> {
        use windows_sys::Win32::Storage::FileSystem::GetShortPathNameW;
        let wide: Vec<u16> = long.as_os_str().encode_wide().chain(Some(0)).collect();
        let mut buf = vec![0u16; 1024];
        // SAFETY: `wide` is a nul-terminated UTF-16 buffer and `buf` is a
        // writable buffer of exactly 1024 u16s.
        let written = unsafe { GetShortPathNameW(wide.as_ptr(), buf.as_mut_ptr(), 1024) };
        let written = usize::try_from(written).unwrap();
        if written == 0 || written >= buf.len() {
            return None;
        }
        buf.truncate(written);
        let short = PathBuf::from(std::ffi::OsString::from_wide(&buf));
        let name = short.file_name()?.to_os_string();
        let long_name = long.file_name()?;
        if name.eq_ignore_ascii_case(long_name) {
            None
        } else {
            Some(name)
        }
    }

    #[test]
    fn walk_short_name_fails_closed() {
        let (_guard, root) = long_form_root();
        let long = root.join("longdirectoryname-walk-probe");
        std::fs::create_dir_all(long.join("x")).unwrap();
        let Some(short) = short_name_of(&long) else {
            let volume = root
                .components()
                .next()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .unwrap_or_default();
            println!("walk_short_name_fails_closed: SKIPPED (8.3 names disabled on {volume})");
            return;
        };
        println!("walk_short_name_fails_closed: RAN (short name {short:?})");
        let through_short = root.join(&short).join("x");
        let err = walk_ancestors_no_follow(&through_short).unwrap_err();
        assert!(err.to_string().contains("resolves elsewhere"), "{err}");
        // Positive control: the same tree under its long-form path walks.
        walk_ancestors_no_follow(&long.join("x")).unwrap();
    }

    /// `long_path_name` turns an 8.3 spelling into the long form the walk
    /// accepts, keeps a long path's components, and fails (never falls back)
    /// on a path that does not exist.
    #[test]
    fn long_path_name_restores_the_long_form() {
        let (_guard, root) = long_form_root();
        let long = root.join("longdirectoryname-long-probe");
        std::fs::create_dir_all(long.join("x")).unwrap();
        let same = super::long_path_name(&long.join("x")).unwrap();
        assert!(same_path_by_component(&same, &long.join("x")), "{same:?}");
        assert!(super::long_path_name(&root.join("does-not-exist")).is_err());
        let Some(short) = short_name_of(&long) else {
            println!("long_path_name_restores_the_long_form: 8.3 half SKIPPED (no short names)");
            return;
        };
        println!("long_path_name_restores_the_long_form: RAN (short name {short:?})");
        let through_short = root.join(&short).join("x");
        assert!(walk_ancestors_no_follow(&through_short).is_err());
        let restored = super::long_path_name(&through_short).unwrap();
        assert!(
            same_path_by_component(&restored, &long.join("x")),
            "{restored:?}"
        );
        walk_ancestors_no_follow(&restored).unwrap();
    }
}

/// Phase 126.1 plan 54 Task 3: live premise probes. `#[ignore]`d; run from a
/// NON-elevated shell with `--ignored --nocapture`. Each refuses to run
/// elevated, works only in a `premise-probe-*` scratch tree under
/// `temp_dir()` that it removes, and prints one `premise_probe <name> ...`
/// line.
#[cfg(all(test, target_os = "windows"))]
#[allow(clippy::unwrap_used)]
mod premise_probes {
    use super::{
        build_protected_acl, create_file_with_protected_dacl, current_user_sid_string,
        open_directory_holding, open_directory_no_follow_read, read_mandatory_label_ace,
        strip_verbatim_prefix, walk_ancestors_no_follow, ProtectedAce, HANDLE, OWNER_RIGHTS_SID,
        PROTECTED_ACE_FULL_CONTROL, PROTECTED_ACE_READ, SE_FILE_OBJECT,
    };
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use tempfile::TempDir;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_GENERIC_READ, FILE_SHARE_DELETE, FILE_SHARE_READ,
        FILE_SHARE_WRITE, FILE_TRAVERSE, READ_CONTROL, WRITE_DAC,
    };

    fn system32_exe(name: &str) -> PathBuf {
        let system_root = std::env::var_os("SystemRoot")
            .or_else(|| std::env::var_os("windir"))
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        system_root.join("System32").join(format!("{name}.exe"))
    }

    fn make_junction(link: &Path, target: &Path) {
        let output = Command::new(system32_exe("cmd"))
            .args([
                "/c",
                "mklink",
                "/J",
                &link.to_string_lossy(),
                &target.to_string_lossy(),
            ])
            .output()
            .unwrap();
        assert!(output.status.success(), "mklink /J failed");
    }

    /// Whether the current process token is elevated (`TokenElevation`).
    fn is_elevated() -> bool {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::Security::{
            GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY,
        };
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
        let mut token: HANDLE = std::ptr::null_mut();
        // SAFETY: GetCurrentProcess returns a pseudo-handle; `token` is a live
        // out-pointer.
        let ok = unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) };
        assert!(ok != 0, "OpenProcessToken failed");
        let mut elevation = TOKEN_ELEVATION { TokenIsElevated: 0 };
        let mut returned = 0u32;
        // SAFETY: `token` is a valid token handle; `elevation` is a live,
        // writable TOKEN_ELEVATION of the size passed.
        let ok = unsafe {
            GetTokenInformation(
                token,
                TokenElevation,
                (&mut elevation as *mut TOKEN_ELEVATION).cast(),
                std::mem::size_of::<TOKEN_ELEVATION>() as u32,
                &mut returned,
            )
        };
        // SAFETY: `token` is a valid handle owned here and closed once.
        unsafe { CloseHandle(token) };
        assert!(ok != 0, "GetTokenInformation(TokenElevation) failed");
        elevation.TokenIsElevated != 0
    }

    /// Refuses to run elevated and returns a `premise-probe-*` scratch tree
    /// and its long-form, non-verbatim path.
    fn scratch() -> (TempDir, PathBuf) {
        assert!(
            !is_elevated(),
            "premise probes refuse to run elevated: run them from a non-elevated shell"
        );
        let dir = tempfile::Builder::new()
            .prefix("premise-probe-")
            .tempdir()
            .unwrap();
        let long = strip_verbatim_prefix(&std::fs::canonicalize(dir.path()).unwrap());
        (dir, long)
    }

    #[test]
    #[ignore = "live premise probe; run non-elevated with --ignored --nocapture"]
    fn premise_probe_junction() {
        let (_guard, root) = scratch();
        let target = root.join("target");
        let link = root.join("link");
        std::fs::create_dir(&target).unwrap();
        make_junction(&link, &target);
        let std_metadata_is_dir = std::fs::metadata(&link)
            .map(|m| m.is_dir())
            .unwrap_or(false);
        let refused = |r: crate::Result<std::fs::File>| {
            r.err()
                .is_some_and(|e| e.to_string().contains("reparse point"))
        };
        let holding_refused = refused(open_directory_holding(&link));
        let read_only_refused = refused(open_directory_no_follow_read(&link));
        println!(
            "premise_probe junction std_metadata_is_dir={std_metadata_is_dir} \
             holding_refused={holding_refused} read_only_refused={read_only_refused}"
        );
        assert!(holding_refused && read_only_refused);
    }

    #[test]
    #[ignore = "live premise probe; run non-elevated with --ignored --nocapture"]
    fn premise_probe_held_dir() {
        let (_guard, root) = scratch();
        let parent = root.join("parent");
        let child = parent.join("child");
        let child_moved = parent.join("child-moved");
        let parent_moved = root.join("parent-moved");
        std::fs::create_dir_all(&child).unwrap();

        let held = open_directory_holding(&child).unwrap();
        let holding_child_rename_denied = match std::fs::rename(&child, &child_moved) {
            Ok(()) => {
                std::fs::rename(&child_moved, &child).unwrap();
                false
            }
            Err(_) => true,
        };
        let holding_child_delete_denied = match std::fs::remove_dir(&child) {
            Ok(()) => {
                std::fs::create_dir(&child).unwrap();
                false
            }
            Err(_) => true,
        };
        let holding_parent_rename_denied = match std::fs::rename(&parent, &parent_moved) {
            Ok(()) => {
                std::fs::rename(&parent_moved, &parent).unwrap();
                false
            }
            Err(_) => true,
        };
        drop(held);

        let read_only = open_directory_no_follow_read(&child).unwrap();
        let read_only_child_rename_denied = match std::fs::rename(&child, &child_moved) {
            Ok(()) => {
                std::fs::rename(&child_moved, &child).unwrap();
                false
            }
            Err(_) => true,
        };
        drop(read_only);

        println!(
            "premise_probe held_dir holding_child_rename_denied={holding_child_rename_denied} \
             holding_child_delete_denied={holding_child_delete_denied} \
             read_only_child_rename_denied={read_only_child_rename_denied} \
             holding_parent_rename_denied={holding_parent_rename_denied}"
        );
        assert!(holding_child_rename_denied);
        assert!(holding_child_delete_denied);
        assert!(
            !read_only_child_rename_denied,
            "the read-only open must not hold"
        );
    }

    /// Re-applies a protected DACL through an already-open handle.
    fn set_dacl_by_handle(file: &std::fs::File, dir: &Path, entries: &[ProtectedAce]) -> u32 {
        use windows_sys::Win32::Security::Authorization::SetSecurityInfo;
        use windows_sys::Win32::Security::{
            DACL_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION,
        };
        let acl = build_protected_acl(dir, entries, "premise_probe").unwrap();
        // SAFETY: `file` owns a valid handle for the call; the ACL is owned by
        // `acl`, alive across the call; owner, group and SACL are null.
        unsafe {
            SetSecurityInfo(
                file.as_raw_handle() as HANDLE,
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                acl.0,
                std::ptr::null(),
            )
        }
    }

    #[test]
    #[ignore = "live premise probe; run non-elevated with --ignored --nocapture"]
    fn premise_probe_retained_write_dac() {
        let (_guard, root) = scratch();
        let dir = root.join("dac");
        std::fs::create_dir(&dir).unwrap();
        let me = current_user_sid_string().unwrap();
        let open_write_dac = |access: u32| {
            std::fs::OpenOptions::new()
                .access_mode(access)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
                .open(&dir)
        };
        let retained = open_write_dac(WRITE_DAC | READ_CONTROL).unwrap();
        let locked = [
            ProtectedAce {
                sid: "S-1-5-18".to_string(),
                mask: PROTECTED_ACE_FULL_CONTROL,
                inherit: false,
            },
            ProtectedAce {
                sid: "S-1-5-32-544".to_string(),
                mask: PROTECTED_ACE_FULL_CONTROL,
                inherit: false,
            },
            ProtectedAce {
                sid: OWNER_RIGHTS_SID.to_string(),
                mask: PROTECTED_ACE_READ | FILE_TRAVERSE,
                inherit: false,
            },
        ];
        super::apply_protected_dacl(&dir, &locked).unwrap();
        let fresh_write_dac_denied = open_write_dac(WRITE_DAC).is_err();
        let restore = [ProtectedAce {
            sid: me,
            mask: PROTECTED_ACE_FULL_CONTROL,
            inherit: true,
        }];
        let retained_handle_reacl_succeeded = set_dacl_by_handle(&retained, &dir, &restore) == 0;
        drop(retained);
        println!(
            "premise_probe retained_write_dac fresh_write_dac_denied={fresh_write_dac_denied} \
             retained_handle_reacl_succeeded={retained_handle_reacl_succeeded}"
        );
        assert!(fresh_write_dac_denied);
        assert!(
            retained_handle_reacl_succeeded,
            "RESIDUE: {} keeps a locked DACL and may need an elevated delete",
            dir.display()
        );
        // The restore took: a fresh WRITE_DAC open works again.
        open_write_dac(WRITE_DAC).unwrap();
    }

    #[test]
    #[ignore = "live premise probe; run non-elevated with --ignored --nocapture"]
    fn premise_probe_inherited_low_label() {
        let (_guard, root) = scratch();
        let dir = root.join("low");
        std::fs::create_dir(&dir).unwrap();
        let output = Command::new(system32_exe("icacls"))
            .arg(&dir)
            .args(["/setintegritylevel", "(OI)(CI)L"])
            .output()
            .unwrap();
        assert!(output.status.success(), "icacls /setintegritylevel failed");
        let file = dir.join("protected.txt");
        let me = current_user_sid_string().unwrap();
        let entries = [ProtectedAce {
            sid: me,
            mask: PROTECTED_ACE_FULL_CONTROL,
            inherit: false,
        }];
        drop(create_file_with_protected_dacl(&file, &entries, FILE_GENERIC_READ).unwrap());
        let label = read_mandatory_label_ace(&file).unwrap();
        let file_label_inherited = label.is_some();
        let (rid, flags) = label.map_or((0, 0), |(rid, _, flags)| (rid, flags));
        println!(
            "premise_probe inherited_low_label file_label_inherited={file_label_inherited} \
             rid=0x{rid:X} flags=0x{flags:X}"
        );
    }

    #[test]
    #[ignore = "live premise probe; run non-elevated with --ignored --nocapture"]
    fn premise_probe_walk_junction() {
        let (_guard, root) = scratch();
        let real = root.join("real");
        std::fs::create_dir_all(real.join("x")).unwrap();
        let junction = root.join("j");
        make_junction(&junction, &real);
        let walk_intermediate_junction_refused =
            walk_ancestors_no_follow(&junction.join("x").join("leaf"))
                .err()
                .is_some_and(|e| e.to_string().contains("reparse point"));
        println!(
            "premise_probe walk_junction \
             walk_intermediate_junction_refused={walk_intermediate_junction_refused}"
        );
        assert!(walk_intermediate_junction_refused);
    }
}
