//! Linux seccomp-notify supervisor boundary.
//!
//! Threat model:
//! - The child process is sandboxed but untrusted.
//! - All seccomp notifications must be fail-closed on parse/validation errors.
//! - Path opens performed by the supervisor must re-validate policy boundaries.
//! - Security boundary: the supervisor's `open_path_for_access()` + `inject_fd()`
//!   is authoritative. `notif_id_valid()` only proves notification liveness.
//! - Instruction files undergo trust verification with TOCTOU protection via
//!   digest re-check at fd open time.

use super::*;
use crate::trust_intercept::TrustInterceptor;
use nono::{try_canonicalize, AccessMode, NonoRemediation, UnixSocketCapability, UnixSocketOp};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct InitialCapability {
    pub(super) path: std::path::PathBuf,
    pub(super) access: AccessMode,
    pub(super) is_file: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InitialCapabilityMatch<'a> {
    Sufficient(&'a InitialCapability),
    Insufficient(&'a InitialCapability),
    None,
}

/// Token-bucket rate limiter for supervisor expansion requests.
///
/// Prevents a compromised agent from flooding the terminal with approval prompts.
/// Defaults to 10 requests/second with a burst of 5. It must only gate
/// decisions that can reach an interactive prompt: applying it to fixed policy
/// decisions makes allowed operations fail under bursty load (#2047).
pub(super) struct RateLimiter {
    /// Maximum tokens (burst capacity)
    capacity: u32,
    /// Current available tokens
    tokens: u32,
    /// Tokens added per second
    rate: u32,
    /// Last token refill time
    last_refill: std::time::Instant,
}

impl RateLimiter {
    pub(super) fn new(rate: u32, burst: u32) -> Self {
        Self {
            capacity: burst,
            tokens: burst,
            rate,
            last_refill: std::time::Instant::now(),
        }
    }

    /// Try to consume one token. Returns true if allowed, false if rate limited.
    pub(super) fn try_acquire(&mut self) -> bool {
        let now = std::time::Instant::now();
        let elapsed = now.duration_since(self.last_refill);

        // Refill tokens based on elapsed time
        let new_tokens = (elapsed.as_millis() as u64)
            .saturating_mul(self.rate as u64)
            .saturating_div(1000);
        if new_tokens > 0 {
            self.tokens = self.capacity.min(
                self.tokens
                    .saturating_add(u32::try_from(new_tokens).unwrap_or(u32::MAX)),
            );
            self.last_refill = now;
        }

        if self.tokens > 0 {
            self.tokens -= 1;
            true
        } else {
            false
        }
    }
}

/// Bounds the bookkeeping a flood of policy-denied network syscalls can create.
///
/// This never influences enforcement: a denied syscall is always denied with
/// `EACCES`, and an allowed syscall never consumes budget. It only decides
/// whether a denial is recorded individually (audit event and AF_UNIX
/// diagnostics, both of which grow memory). Denials past the budget are
/// counted and reported as a single summary audit event, so suppression is
/// itself observable.
pub(super) struct NetworkDenialThrottle {
    limiter: RateLimiter,
    suppressed: u64,
}

impl NetworkDenialThrottle {
    pub(super) fn new(rate: u32, burst: u32) -> Self {
        Self {
            limiter: RateLimiter::new(rate, burst),
            suppressed: 0,
        }
    }

    /// Returns true if this denial should be recorded individually. Otherwise
    /// it is counted as suppressed.
    fn admit(&mut self) -> bool {
        if self.limiter.try_acquire() {
            true
        } else {
            self.suppressed = self.suppressed.saturating_add(1);
            false
        }
    }

    fn take_suppressed(&mut self) -> u64 {
        std::mem::take(&mut self.suppressed)
    }
}

/// Read the TGID (thread group ID / process ID) of a thread from /proc/<tid>/status.
///
/// `seccomp_data.pid` is the TID of the requesting thread, not the TGID. `/proc/self`
/// is a symlink to `/proc/<tgid>`, so for correct procfs self-resolution we need the TGID.
/// This matters when a grandchild process (e.g. nono→sh→bun) makes an openat syscall:
/// `notif.pid` is bun's TID, not sh's PID, so we must look up bun's TGID to resolve
/// `/proc/self/maps` to `/proc/<bun_tgid>/maps` instead of `/proc/<sh_pid>/maps`.
///
/// Runs in the unsandboxed supervisor context. Falls back to `tid` if the status file
/// cannot be read (process already exited; the subsequent TOCTOU check will reject it).
fn read_tgid(tid: u32) -> u32 {
    std::fs::read_to_string(format!("/proc/{}/status", tid))
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with("Tgid:\t"))
                .and_then(|l| l["Tgid:\t".len()..].trim().parse::<u32>().ok())
        })
        .unwrap_or(tid)
}

/// Returns true when `path` matches `/proc/<tgid>/task/<tid>/comm` and the
/// tgid component equals `expected_tgid`.
///
/// Phase 112 SEC-03 (adapted from upstream a3243907, #1284). NVIDIA driver
/// 570+ writes thread names through this exact procfs path; the Landlock
/// grant for `/proc/self/task` is read-only (see
/// `nono/src/sandbox/linux.rs::collect_linux_gpu_paths`), so a write here
/// only succeeds through this validated supervisor fast path.
fn is_proc_task_comm_for_tgid(path: &std::path::Path, expected_tgid: u32) -> bool {
    let mut it = path.components();
    let parse_u32 = |c: Option<std::path::Component<'_>>| -> Option<u32> {
        if let Some(std::path::Component::Normal(s)) = c {
            s.to_str()
                .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
                .and_then(|s| s.parse().ok())
        } else {
            None
        }
    };

    matches!(it.next(), Some(std::path::Component::RootDir))
        && matches!(it.next(), Some(std::path::Component::Normal(s)) if s == "proc")
        && parse_u32(it.next()) == Some(expected_tgid)
        && matches!(it.next(), Some(std::path::Component::Normal(s)) if s == "task")
        && parse_u32(it.next()).is_some()
        && matches!(it.next(), Some(std::path::Component::Normal(s)) if s == "comm")
        && it.next().is_none()
}

/// Phase 112 SEC-03: the proc-comm fast path only handles write-capable
/// opens (`Write`/`ReadWrite`, including `O_RDWR`). Read-only opens fall
/// through to the normal initial-capability-set fast path, which already
/// grants read access to `/proc/self/task`.
fn proc_comm_notify_allows_access(access: AccessMode) -> bool {
    matches!(access, AccessMode::Write | AccessMode::ReadWrite)
}

/// Open the validated `/proc/<tgid>/task/<tid>/comm` path for the requested
/// write-capable access mode, in the unsandboxed supervisor context.
fn open_proc_comm_for_access(
    path: &std::path::Path,
    access: AccessMode,
) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    match access {
        AccessMode::Write => {
            options.write(true);
        }
        AccessMode::ReadWrite => {
            options.read(true).write(true);
        }
        AccessMode::Read => {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "proc comm notify handles write-capable opens only",
            ));
        }
    }
    options.open(path)
}

/// Handle a seccomp notification on Linux.
///
/// Flow:
/// 1. Receive notification (blocking recv from kernel)
/// 2. Read path from child's /proc/PID/mem
/// 3. TOCTOU check: verify notification still valid
/// 4. Check protected nono state roots -> deny (BEFORE initial-set fast-path)
/// 5. Fast-path: if path is in initial set, open + inject fd immediately
/// 6. Rate limit check -> deny if exceeded
/// 7. Trust verification for instruction files (if trust_interceptor present)
/// 8. Delegate to approval backend
/// 9. Second TOCTOU check before inject/deny
/// 10. If approved: open path + inject fd (with TOCTOU digest re-check for
///     instruction files). If denied: deny notification.
///
/// TOCTOU boundary note:
/// - The child controls userspace pointers until syscall completion.
/// - We treat notification ID validation as a liveness guard only.
/// - Authorization is bound to the file descriptor opened by the supervisor.
/// - Instruction files undergo additional TOCTOU protection: the verified
///   digest is re-checked against the opened fd to detect races between
///   trust verification and file open.
///
/// The initial_caps parameter contains the static capabilities applied to the
/// sandbox, allowing the supervisor to distinguish "path not granted" from
/// "path granted, but only with a narrower access mode".
/// Per-notification mutable state for [`handle_seccomp_notification`], grouped
/// to keep the handler's arity within clippy limits (behaviour unchanged).
pub(super) struct SeccompNotificationState<'a> {
    pub(super) rate_limiter: &'a mut RateLimiter,
    pub(super) denials: &'a mut Vec<DenialRecord>,
    pub(super) trust_interceptor: Option<&'a mut TrustInterceptor>,
    pub(super) pty: Option<&'a mut crate::pty_proxy::PtyProxy>,
}

pub(super) fn handle_seccomp_notification(
    notify_fd: std::os::fd::RawFd,
    child: Pid,
    config: &SupervisorConfig<'_>,
    initial_caps: &[InitialCapability],
    state: SeccompNotificationState<'_>,
) -> Result<()> {
    let SeccompNotificationState {
        rate_limiter,
        denials,
        mut trust_interceptor,
        pty,
    } = state;
    use nono::sandbox::{
        classify_access_from_flags, continue_notif, deny_notif, inject_fd, notif_id_valid,
        read_notif_path, read_open_how, recv_notif, resolve_notif_path, respond_notif_errno,
        validate_openat2_size, SYS_OPENAT, SYS_OPENAT2,
    };

    // 1. Receive the notification
    let notif = recv_notif(notify_fd)?;

    // 2. Read the path from the child's memory (args[1] = pathname for openat/openat2)
    //    Then resolve dirfd-relative paths using /proc/PID/fd/DIRFD or /proc/PID/cwd.
    let path = match read_notif_path(notif.pid, notif.data.args[1]) {
        Ok(raw_path) => {
            // args[0] is dirfd for both openat and openat2
            match resolve_notif_path(notif.pid, notif.data.args[0], &raw_path) {
                Ok(resolved) => resolved,
                Err(e) => {
                    debug!(
                        "Failed to resolve dirfd-relative path '{}': {}",
                        raw_path.display(),
                        e
                    );
                    let _ = deny_notif(notify_fd, notif.id);
                    return Ok(());
                }
            }
        }
        Err(e) => {
            debug!("Failed to read path from seccomp notification: {}", e);
            let _ = deny_notif(notify_fd, notif.id);
            return Ok(());
        }
    };

    // 3. First TOCTOU check: verify notification still valid
    if !notif_id_valid(notify_fd, notif.id)? {
        debug!("Seccomp notification expired (first TOCTOU check)");
        return Ok(());
    }

    // Determine access mode from open flags. The two syscalls have different layouts:
    //   - openat(dirfd, pathname, flags, mode): args[2] is the flags integer
    //   - openat2(dirfd, pathname, how, size): args[2] is a pointer to struct open_how
    let access = match notif.data.nr {
        SYS_OPENAT => {
            // openat: args[2] is the flags integer directly
            classify_access_from_flags(notif.data.args[2] as i32)
        }
        SYS_OPENAT2 => {
            // openat2: args[2] is a pointer to struct open_how, args[3] is the size
            let how_size = notif.data.args[3] as usize;
            if !validate_openat2_size(how_size) {
                debug!(
                    "openat2 size {} outside accepted range, denying malformed request",
                    how_size
                );
                let _ = deny_notif(notify_fd, notif.id);
                return Ok(());
            }

            match read_open_how(notif.pid, notif.data.args[2]) {
                Ok(open_how) => classify_access_from_flags(open_how.flags as i32),
                Err(e) => {
                    // Fail closed: deny when flags cannot be determined
                    warn!("Failed to read open_how struct for openat2, denying: {}", e);
                    let _ = deny_notif(notify_fd, notif.id);
                    return Ok(());
                }
            }
        }
        other => {
            // Unexpected syscall (shouldn't happen with our BPF filter)
            warn!("Unexpected syscall {} in seccomp handler, denying", other);
            let _ = deny_notif(notify_fd, notif.id);
            return Ok(());
        }
    };

    // Use the requesting process's TGID (not TID) as process_pid so that /proc/self
    // resolves to /proc/<tgid>/... for grandchild processes (e.g. nono→sh→bun).
    // notif.pid is the TID; for single-threaded processes TID==TGID, but for
    // multithreaded or grandchild processes we need the actual process leader PID.
    let child_pid = child.as_raw() as u32;
    let notifying_tgid = if notif.pid == child_pid {
        child_pid
    } else {
        read_tgid(notif.pid)
    };
    let procfs_context = ProcfsAccessContext::new(notifying_tgid, Some(notif.pid));
    let resolved_path = match resolve_procfs_path_for_child(&path, Some(procfs_context)) {
        Ok(resolved) => resolved,
        Err(e) => {
            debug!("Failed to resolve procfs path '{}': {}", path.display(), e);
            let _ = deny_notif(notify_fd, notif.id);
            return Ok(());
        }
    };
    let canonicalized = try_canonicalize(&resolved_path);

    // For the initial capability match, map a grandchild's /proc/<tgid> path back to the
    // direct child's /proc/<child_pid>, because initial_caps are built from the direct
    // child's /proc/self remapping (remap_procfs_self_references uses child.as_raw()).
    // Any descendant process should benefit from the same proc-self read policy.
    //
    // Security note: this substitution only affects the policy LOOKUP KEY. The actual file
    // opened by open_path_for_access continues to use `procfs_context` with notifying_tgid,
    // so the correct /proc/<notifying_tgid>/... file is opened. validate_procfs_access also
    // uses notifying_tgid as allowed_pid, blocking cross-process procfs reads.
    let cap_check_path: std::borrow::Cow<std::path::Path> = if notifying_tgid != child_pid {
        let notifying_prefix = format!("/proc/{}", notifying_tgid);
        if let Ok(rel) = canonicalized.strip_prefix(&notifying_prefix) {
            let mut p = std::path::PathBuf::from(format!("/proc/{}", child_pid));
            p.push(rel);
            std::borrow::Cow::Owned(p)
        } else {
            std::borrow::Cow::Borrowed(canonicalized.as_path())
        }
    } else {
        std::borrow::Cow::Borrowed(canonicalized.as_path())
    };

    // 4. Check protected roots BEFORE initial-set fast-path.
    let protected_root = crate::protected_paths::overlapping_protected_root(
        &canonicalized,
        false,
        config.protected_roots,
    )
    .or_else(|| {
        crate::protected_paths::overlapping_protected_root(
            &resolved_path,
            false,
            config.protected_roots,
        )
    });
    if let Some(protected_root) = protected_root {
        debug!(
            "Seccomp: path {} blocked by protected root {}",
            canonicalized.display(),
            protected_root.display()
        );
        record_denial(
            denials,
            DenialRecord {
                path: canonicalized.clone(),
                access,
                reason: DenialReason::PolicyBlocked,
            },
        );
        let _ = deny_notif(notify_fd, notif.id);
        return Ok(());
    }

    // Phase 112 SEC-03 (adapted from upstream a3243907, #1284): NVIDIA
    // driver 570+ writes thread names through
    // /proc/<tgid>/task/<tid>/comm. Landlock keeps /proc/self/task
    // read-only (see `nono/src/sandbox/linux.rs::collect_linux_gpu_paths`);
    // when proc_comm_notify is active, the supervisor opens this one
    // validated procfs target (checked against the notifying child's own
    // tgid) and injects the writable fd.
    if config.proc_comm_notify
        && proc_comm_notify_allows_access(access)
        && is_proc_task_comm_for_tgid(&canonicalized, notifying_tgid)
    {
        match open_proc_comm_for_access(&canonicalized, access) {
            Ok(file) => {
                // Nested `if` (not an `if ... && let ...` let-chain) — let-chains
                // require Rust 2024 and this workspace is edition 2021.
                if notif_id_valid(notify_fd, notif.id)? {
                    if let Err(e) = inject_fd(notify_fd, notif.id, file.as_raw_fd()) {
                        debug!(
                            "inject_fd failed for proc comm path {}: {}",
                            canonicalized.display(),
                            e
                        );
                        let _ = deny_notif(notify_fd, notif.id);
                    }
                }
            }
            Err(e) => {
                debug!(
                    "Failed to open proc comm path {} for writing: {}",
                    canonicalized.display(),
                    e
                );
                let _ =
                    respond_notif_errno(notify_fd, notif.id, e.raw_os_error().unwrap_or(libc::EIO));
            }
        }
        return Ok(());
    }

    // 5. Fast-path: if the path is covered by the initial capability set and
    // the requested access mode is already granted, proceed immediately. If the
    // path matches but only with narrower access, record the denial here so the
    // footer can explain the near-miss precisely.
    match match_initial_capability(&cap_check_path, access, initial_caps) {
        InitialCapabilityMatch::Insufficient(cap) => {
            debug!(
                "Seccomp: path {} matched initial capability {} but {} access was requested",
                canonicalized.display(),
                cap.path.display(),
                access,
            );
            record_denial(
                denials,
                DenialRecord {
                    path: canonicalized.clone(),
                    access,
                    reason: DenialReason::InsufficientAccess,
                },
            );
            let _ = deny_notif(notify_fd, notif.id);
            return Ok(());
        }
        InitialCapabilityMatch::Sufficient(_) => {
            if canonicalized.starts_with("/proc") {
                match open_path_for_access(
                    &path,
                    &access,
                    config.protected_roots,
                    None,
                    Some(procfs_context),
                ) {
                    Ok(file) => {
                        if notif_id_valid(notify_fd, notif.id)? {
                            if let Err(e) = inject_fd(notify_fd, notif.id, file.as_raw_fd()) {
                                debug!(
                                    "inject_fd failed for initial-set proc path {}: {}",
                                    path.display(),
                                    e
                                );
                                let _ = deny_notif(notify_fd, notif.id);
                            }
                        }
                    }
                    Err(e) => {
                        debug!(
                            "Failed to open initial-set proc path {}: {}",
                            path.display(),
                            e
                        );
                        if e.is_policy_blocked() {
                            record_denial(
                                denials,
                                DenialRecord {
                                    path: canonicalized.clone(),
                                    access,
                                    reason: DenialReason::PolicyBlocked,
                                },
                            );
                            let _ = deny_notif(notify_fd, notif.id);
                        } else {
                            let _ = respond_notif_errno(notify_fd, notif.id, e.errno());
                        }
                    }
                }
            } else if notif_id_valid(notify_fd, notif.id)? {
                if let Err(e) = continue_notif(notify_fd, notif.id) {
                    debug!(
                        "continue_notif failed for initial-set path {}: {}",
                        path.display(),
                        e
                    );
                    let _ = deny_notif(notify_fd, notif.id);
                }
            }
            return Ok(());
        }
        InitialCapabilityMatch::None => {}
    }

    // Preserve native ENOENT/ENOTDIR behavior for nonexistent paths. Runtimes
    // frequently probe optional locations (e.g. Bun's /$bunfs assets) and
    // expect a normal "not found" result rather than a policy denial. This is
    // safe because Landlock will still block any path that appears after the
    // check but remains outside the initial allow-list.
    match std::fs::symlink_metadata(&path) {
        Ok(_) => {}
        Err(e)
            if e.kind() == std::io::ErrorKind::NotFound
                || e.raw_os_error() == Some(libc::ENOTDIR) =>
        {
            if notif_id_valid(notify_fd, notif.id)? {
                if let Err(send_err) = continue_notif(notify_fd, notif.id) {
                    debug!(
                        "continue_notif failed for missing path {}: {}",
                        path.display(),
                        send_err
                    );
                    let _ = deny_notif(notify_fd, notif.id);
                }
            }
            return Ok(());
        }
        Err(_) => {}
    }

    // 6. Rate limit check
    if !rate_limiter.try_acquire() {
        debug!("Rate limited seccomp notification for {}", path.display());
        record_denial(
            denials,
            DenialRecord {
                path: canonicalized.clone(),
                access,
                reason: DenialReason::RateLimited,
            },
        );
        let _ = deny_notif(notify_fd, notif.id);
        return Ok(());
    }

    // 7. Trust verification for instruction files (TOCTOU protection)
    // If the path is an instruction file, verify it and stash the digest
    // for re-verification at open time. Failed verification results in early denial.
    let verified_digest: Option<String> = if let Some(trust_result) = trust_interceptor
        .as_mut()
        .and_then(|ti| ti.check_path(&path))
    {
        match trust_result {
            Ok(verified) => {
                debug!(
                    "Seccomp: instruction file {} verified (publisher: {})",
                    path.display(),
                    verified.publisher,
                );
                Some(verified.digest)
            }
            Err(reason) => {
                // Instruction file failed trust verification — auto-deny
                debug!(
                    "Seccomp: instruction file {} failed trust verification: {}",
                    path.display(),
                    reason
                );
                record_denial(
                    denials,
                    DenialRecord {
                        path: canonicalized.clone(),
                        access,
                        reason: DenialReason::PolicyBlocked,
                    },
                );
                let _ = deny_notif(notify_fd, notif.id);
                return Ok(());
            }
        }
    } else {
        None
    };

    // 8. Delegate to approval backend (for both instruction and non-instruction files).
    // Phase-11-shaped (file path) CapabilityRequest: path-based dispatch, no AIPC
    // handle target. `path` is the deprecated-but-required backward-compat field
    // (see CapabilityRequest docs); the narrow `allow(deprecated)` is the
    // API-sanctioned construction pattern, mirroring terminal_approval.rs.
    #[allow(deprecated)]
    let request = nono::CapabilityRequest {
        request_id: format!("seccomp-{}", unique_request_id()),
        path: path.clone(),
        access,
        reason: Some("Sandbox intercepted file operation (seccomp-notify)".to_string()),
        child_pid: child.as_raw() as u32,
        session_id: config.session_id.to_string(),
        session_token: String::new(),
        kind: nono::supervisor::types::HandleKind::File,
        target: None,
        access_mask: 0,
    };

    let decision =
        match super::request_approval_with_relay_paused(config.approval_backend, &request, pty) {
            Ok(d) => {
                if d.is_denied() {
                    record_denial(
                        denials,
                        DenialRecord {
                            path: canonicalized.clone(),
                            access,
                            reason: DenialReason::UserDenied,
                        },
                    );
                }
                d
            }
            Err(e) => {
                warn!("Approval backend error for seccomp notification: {}", e);
                record_denial(
                    denials,
                    DenialRecord {
                        path: canonicalized.clone(),
                        access,
                        reason: DenialReason::BackendError,
                    },
                );
                let _ = deny_notif(notify_fd, notif.id);
                return Ok(());
            }
        };

    // 9. Second TOCTOU check before acting on the decision
    if !notif_id_valid(notify_fd, notif.id)? {
        debug!("Seccomp notification expired (second TOCTOU check)");
        return Ok(());
    }

    // 10. Act on the decision
    // Pass verified_digest to enable TOCTOU re-verification for instruction files
    if decision.is_approved() {
        match open_path_for_access(
            &path,
            &access,
            config.protected_roots,
            verified_digest.as_deref(),
            Some(procfs_context),
        ) {
            Ok(file) => {
                if let Err(e) = inject_fd(notify_fd, notif.id, file.as_raw_fd()) {
                    debug!(
                        "inject_fd failed for approved path {}: {}",
                        canonicalized.display(),
                        e
                    );
                    let _ = deny_notif(notify_fd, notif.id);
                }
            }
            Err(e) => {
                warn!(
                    "Failed to open approved path {}: {}",
                    canonicalized.display(),
                    e
                );
                if e.is_policy_blocked() {
                    let _ = deny_notif(notify_fd, notif.id);
                } else {
                    let _ = respond_notif_errno(notify_fd, notif.id, e.errno());
                }
            }
        }
    } else {
        let _ = deny_notif(notify_fd, notif.id);
    }

    Ok(())
}

/// Decision produced by [`decide_network_notification`].
///
/// Split out as an explicit type so the (testable) policy logic is decoupled
/// from the (untestable) seccomp-notify response plumbing. Callers translate
/// `Allow` to `continue_notif(…)` and `Deny` to `respond_notif_errno(…, EACCES)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum NetworkDecision {
    /// Allow the operation.
    Allow,
    /// Fail the syscall with `EACCES`.
    Deny,
}

/// Pure policy function: given a trapped syscall and the sockaddr the child
/// passed in, decide whether the supervisor should allow or deny it.
///
/// Factored out of [`handle_network_notification`] so it can be unit-tested
/// without a live seccomp-notify fd.
///
/// Policy:
///
/// 1. **Pathname `AF_UNIX` is allowlist-mediated.** Filesystem-backed Unix
///    sockets like `/tmp/test.sock` are IPC bound to a real path, so the
///    supervisor canonicalizes that path and checks it against explicit
///    [`UnixSocketCapability`] grants.
///
///    **Abstract and unnamed `AF_UNIX` are denied.** The abstract namespace
///    (`sun_path[0] == '\0'`) lives outside the filesystem, so pathname
///    capabilities cannot mediate it. Unnamed sockets (addrlen == 2) have
///    no path to check.
///
/// 2. For `AF_INET`/`AF_INET6`:
///    - `connect()`/`sendto()`/`sendmsg()`/`sendmmsg()` are allowed only to a
///      loopback address, and only on `proxy_port` (the nono proxy), a port in
///      `proxy_connect_ports`, or inside a `proxy_connect_port_ranges` entry
///      (explicit localhost open ports; upstream #2042). `is_loopback` is a
///      mandatory conjunct: an open port never authorizes an external host.
///    - `bind()` is allowed only on ports in `proxy_bind_ports` or ranges in
///      `proxy_bind_port_ranges`.
///    - Everything else is denied.
pub(super) fn decide_network_notification(
    child_pid: u32,
    syscall: i32,
    sockaddr: &nono::sandbox::SockaddrInfo,
    config: &SupervisorConfig<'_>,
) -> NetworkDecision {
    use nono::sandbox::{
        UnixSocketKind, SYS_BIND, SYS_CONNECT, SYS_SENDMMSG, SYS_SENDMSG, SYS_SENDTO,
    };

    // AF_UNIX: allow only filesystem-backed (pathname) sockets that match an
    // explicit socket capability. Abstract/unnamed sockets bypass pathname
    // mediation, so deny them.
    if sockaddr.family == libc::AF_UNIX as u16 {
        match sockaddr.unix_kind {
            Some(UnixSocketKind::Pathname) => {
                return decide_af_unix_pathname(child_pid, syscall, sockaddr, config);
            }
            Some(UnixSocketKind::Abstract) => {
                debug!(
                    "Proxy seccomp: denying AF_UNIX abstract-namespace syscall (nr={}); \
                     not mediated by pathname socket capabilities",
                    syscall
                );
                return NetworkDecision::Deny;
            }
            Some(UnixSocketKind::Unnamed) | None => {
                debug!(
                    "Proxy seccomp: denying AF_UNIX unnamed/unclassified syscall (nr={})",
                    syscall
                );
                return NetworkDecision::Deny;
            }
        }
    }

    if matches!(
        config.linux_network_notify_mode,
        LinuxNetworkNotifyMode::AfUnixOnly
    ) {
        debug!(
            "AF_UNIX-only seccomp mediation: allowing non-AF_UNIX syscall family={} nr={}",
            sockaddr.family, syscall
        );
        return NetworkDecision::Allow;
    }

    match syscall {
        SYS_CONNECT | SYS_SENDTO | SYS_SENDMSG | SYS_SENDMMSG => {
            // Allow connect/sendto/sendmsg/sendmmsg only to loopback + proxy port
            // or an explicit localhost open port / range (is_loopback mandatory).
            // sendto/sendmsg/sendmmsg with a destination address is semantically
            // equivalent to connect for network reach-out (issue #1089).
            let port = sockaddr.port;
            let connect_allowed = port == config.proxy_port
                || config.proxy_connect_ports.contains(&port)
                || config
                    .proxy_connect_port_ranges
                    .iter()
                    .any(|&(s, e)| port >= s && port <= e);
            if sockaddr.is_loopback && connect_allowed {
                debug!(
                    "Proxy seccomp: allowing network syscall nr={} to loopback:{}",
                    syscall, sockaddr.port
                );
                NetworkDecision::Allow
            } else {
                debug!(
                    "Proxy seccomp: denying network syscall nr={} to family={} port={} loopback={} (proxy port {}, allowed connect ports {:?}, ranges {:?})",
                    syscall,
                    sockaddr.family,
                    sockaddr.port,
                    sockaddr.is_loopback,
                    config.proxy_port,
                    config.proxy_connect_ports,
                    config.proxy_connect_port_ranges
                );
                NetworkDecision::Deny
            }
        }
        SYS_BIND => {
            // Allow bind on configured bind ports OR inside a configured bind
            // port range (union semantics: either source grants the bind).
            let port = sockaddr.port;
            let allowed = config.proxy_bind_ports.contains(&port)
                || config
                    .proxy_bind_port_ranges
                    .iter()
                    .any(|&(s, e)| port >= s && port <= e);
            if allowed {
                debug!("Proxy seccomp: allowing bind on port {}", port);
                NetworkDecision::Allow
            } else {
                debug!(
                    "Proxy seccomp: denying bind on port {} (allowed ports: {:?}, allowed ranges: {:?})",
                    port, config.proxy_bind_ports, config.proxy_bind_port_ranges
                );
                NetworkDecision::Deny
            }
        }
        other => {
            warn!(
                "Unexpected syscall {} in proxy seccomp handler, denying",
                other
            );
            NetworkDecision::Deny
        }
    }
}

fn decide_af_unix_pathname(
    child_pid: u32,
    syscall: i32,
    sockaddr: &nono::sandbox::SockaddrInfo,
    config: &SupervisorConfig<'_>,
) -> NetworkDecision {
    let Some(path) = sockaddr.unix_path.as_deref() else {
        debug!(
            "Proxy seccomp: denying AF_UNIX pathname syscall (nr={}) without parsed path",
            syscall
        );
        return NetworkDecision::Deny;
    };

    let Some(op) = unix_socket_op_for_syscall(syscall) else {
        warn!(
            "Unexpected AF_UNIX syscall {} in proxy seccomp handler, denying",
            syscall
        );
        return NetworkDecision::Deny;
    };

    let resolved_path = match resolve_af_unix_sockaddr_path(child_pid, path) {
        Ok(path) => path,
        Err(err) => {
            debug!(
                "Proxy seccomp: denying AF_UNIX {} on {}: child-relative resolution failed: {}",
                op,
                path.display(),
                err
            );
            return NetworkDecision::Deny;
        }
    };

    let canonical = match op {
        UnixSocketOp::Connect | UnixSocketOp::Send => match resolved_path.canonicalize() {
            Ok(path) => path,
            Err(err) => {
                debug!(
                    "Proxy seccomp: denying AF_UNIX {} on {}: canonicalize failed: {}",
                    op,
                    resolved_path.display(),
                    err
                );
                return NetworkDecision::Deny;
            }
        },
        UnixSocketOp::Bind => match canonicalize_unix_socket_bind_path(&resolved_path) {
            Ok(path) => path,
            Err(err) => {
                debug!(
                    "Proxy seccomp: denying AF_UNIX bind to {}: canonicalize failed: {}",
                    resolved_path.display(),
                    err
                );
                return NetworkDecision::Deny;
            }
        },
    };

    if unix_socket_allowlist_allows(config.unix_socket_allowlist, canonical.as_path(), op) {
        debug!(
            "Proxy seccomp: allowing AF_UNIX {} on {}",
            op,
            canonical.display()
        );
        NetworkDecision::Allow
    } else {
        debug!(
            "Proxy seccomp: denying AF_UNIX {} on {}: no matching capability",
            op,
            canonical.display()
        );
        NetworkDecision::Deny
    }
}

fn resolve_af_unix_sockaddr_path(
    child_pid: u32,
    path: &std::path::Path,
) -> nono::Result<std::path::PathBuf> {
    use nono::sandbox::resolve_notif_path;

    let at_fdcwd = libc::AT_FDCWD as i64 as u64;
    resolve_notif_path(child_pid, at_fdcwd, path)
}

fn unix_socket_op_for_syscall(syscall: i32) -> Option<UnixSocketOp> {
    use nono::sandbox::{SYS_BIND, SYS_CONNECT, SYS_SENDMMSG, SYS_SENDMSG, SYS_SENDTO};

    match syscall {
        SYS_CONNECT => Some(UnixSocketOp::Connect),
        SYS_BIND => Some(UnixSocketOp::Bind),
        SYS_SENDTO | SYS_SENDMSG | SYS_SENDMMSG => Some(UnixSocketOp::Send),
        _ => None,
    }
}

fn unix_socket_allowlist_allows(
    allowlist: &[UnixSocketCapability],
    path: &std::path::Path,
    op: UnixSocketOp,
) -> bool {
    allowlist.iter().any(|cap| {
        cap.covers(path)
            && match op {
                UnixSocketOp::Connect | UnixSocketOp::Send => true,
                UnixSocketOp::Bind => cap.mode.permits_bind(),
            }
    })
}

fn canonicalize_unix_socket_bind_path(
    path: &std::path::Path,
) -> std::io::Result<std::path::PathBuf> {
    match path.canonicalize() {
        Ok(path) => Ok(path),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            let parent = path.parent().ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "socket path has no parent directory",
                )
            })?;
            let file_name = path.file_name().ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "socket path has no final component",
                )
            })?;
            let resolved_parent = parent.canonicalize()?;
            if !resolved_parent.is_dir() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "socket parent is not a directory",
                ));
            }
            Ok(resolved_parent.join(file_name))
        }
        Err(err) => Err(err),
    }
}

/// Handle a seccomp notification for connect() or bind() syscalls.
///
/// This is the proxy-only fallback for kernels without Landlock AccessNet.
/// The BPF filter routes connect/bind to USER_NOTIF; this function reads
/// the sockaddr from the child's memory and delegates the allow/deny
/// decision to [`decide_network_notification`].
///
/// Denials return `EACCES` directly. Approvals currently use
/// `SECCOMP_USER_NOTIF_FLAG_CONTINUE`, which preserves platform compatibility
/// but carries the documented userspace-pointer TOCTOU limitation described
/// by `read_notif_sockaddr`.
pub(super) fn handle_network_notification(
    notify_fd: std::os::fd::RawFd,
    config: &SupervisorConfig<'_>,
    network_throttle: &mut NetworkDenialThrottle,
    denials: &mut Vec<DenialRecord>,
    ipc_denials: &mut Vec<nono::diagnostic::IpcDenialRecord>,
) -> nono::error::Result<()> {
    use nono::sandbox::{
        continue_notif, deny_notif, notif_id_valid, read_mmsghdr_dests, read_msghdr_dest,
        read_notif_sockaddr, recv_notif, respond_notif_errno, SYS_BIND, SYS_CONNECT, SYS_SENDMMSG,
        SYS_SENDMSG, SYS_SENDTO,
    };

    let notif = recv_notif(notify_fd)?;

    // Read sockaddr from child's memory. The location depends on the syscall:
    //   connect(fd, sockaddr*, addrlen):   args[1] = sockaddr*, args[2] = addrlen
    //   bind(fd, sockaddr*, addrlen):       args[1] = sockaddr*, args[2] = addrlen
    //   sendto(fd, buf, len, flags, sockaddr*, addrlen):
    //       args[4] = sockaddr*, args[5] = addrlen
    //   sendmsg(fd, msghdr*, flags):        args[1] = msghdr*;
    //       sockaddr lives inside msghdr.msg_name / msg_namelen
    //   sendmmsg(fd, mmsghdr*, vlen, flags): args[1] = mmsghdr*;
    //       each mmsghdr starts with an msghdr that may carry a destination
    let sockaddrs = match notif.data.nr {
        SYS_CONNECT | SYS_BIND => {
            match read_notif_sockaddr(notif.pid, notif.data.args[1], notif.data.args[2]) {
                Ok(info) => vec![info],
                Err(e) => {
                    debug!(
                        "Failed to read sockaddr from seccomp notification (nr={}): {}",
                        notif.data.nr, e
                    );
                    let _ = deny_notif(notify_fd, notif.id);
                    return Ok(());
                }
            }
        }
        SYS_SENDTO => {
            // args[4] = dest_addr pointer, args[5] = addrlen
            if notif.data.args[4] == 0 {
                // Full-width NULL check happens here rather than in BPF.
                // No per-call destination is present.
                if let Err(e) = continue_notif(notify_fd, notif.id) {
                    debug!("continue_notif failed for sendto NULL dest_addr: {}", e);
                    return deny_notif(notify_fd, notif.id);
                }
                return Ok(());
            }
            match read_notif_sockaddr(notif.pid, notif.data.args[4], notif.data.args[5]) {
                Ok(info) => vec![info],
                Err(e) => {
                    debug!(
                        "Failed to read sendto sockaddr from seccomp notification: {}",
                        e
                    );
                    let _ = deny_notif(notify_fd, notif.id);
                    return Ok(());
                }
            }
        }
        SYS_SENDMSG => {
            // args[1] = msghdr*. Read the msghdr to find msg_name / msg_namelen,
            // then read the sockaddr from msg_name.
            match read_msghdr_dest(notif.pid, notif.data.args[1]) {
                Ok(Some((addr_ptr, addrlen))) => {
                    match read_notif_sockaddr(notif.pid, addr_ptr, addrlen) {
                        Ok(info) => vec![info],
                        Err(e) => {
                            debug!(
                                "Failed to read sendmsg sockaddr from seccomp notification: {}",
                                e
                            );
                            let _ = deny_notif(notify_fd, notif.id);
                            return Ok(());
                        }
                    }
                }
                Ok(None) => {
                    // msg_name is NULL: no per-message destination to
                    // mediate. Allow immediately.
                    if let Err(e) = continue_notif(notify_fd, notif.id) {
                        debug!("continue_notif failed for sendmsg NULL msg_name: {}", e);
                        return deny_notif(notify_fd, notif.id);
                    }
                    return Ok(());
                }
                Err(e) => {
                    debug!(
                        "Failed to read msghdr from sendmsg seccomp notification: {}",
                        e
                    );
                    let _ = deny_notif(notify_fd, notif.id);
                    return Ok(());
                }
            }
        }
        SYS_SENDMMSG => {
            let dests = match read_mmsghdr_dests(notif.pid, notif.data.args[1], notif.data.args[2])
            {
                Ok(dests) => dests,
                Err(e) => {
                    debug!(
                        "Failed to read sendmmsg message vector from seccomp notification: {}",
                        e
                    );
                    let _ = deny_notif(notify_fd, notif.id);
                    return Ok(());
                }
            };

            let mut sockaddrs = Vec::new();
            for (idx, dest) in dests.into_iter().enumerate() {
                let Some((addr_ptr, addrlen)) = dest else {
                    continue;
                };
                match read_notif_sockaddr(notif.pid, addr_ptr, addrlen) {
                    Ok(info) => sockaddrs.push(info),
                    Err(e) => {
                        debug!("Failed to read sendmmsg sockaddr at message {}: {}", idx, e);
                        let _ = deny_notif(notify_fd, notif.id);
                        return Ok(());
                    }
                }
            }

            if sockaddrs.is_empty() {
                if let Err(e) = continue_notif(notify_fd, notif.id) {
                    debug!(
                        "continue_notif failed for sendmmsg without destinations: {}",
                        e
                    );
                    return deny_notif(notify_fd, notif.id);
                }
                return Ok(());
            }

            sockaddrs
        }
        other => {
            warn!(
                "Unexpected syscall {} in network seccomp handler, denying",
                other
            );
            let _ = deny_notif(notify_fd, notif.id);
            return Ok(());
        }
    };

    // In AfUnixOnly mode the BPF filter traps by syscall number and cannot
    // distinguish address families, so TCP/UDP calls arrive here too. They
    // carry no policy decision — pass them through without consuming a
    // rate-limiter token, which would otherwise starve legitimate network
    // traffic once the burst is exhausted.
    if matches!(
        config.linux_network_notify_mode,
        LinuxNetworkNotifyMode::AfUnixOnly
    ) && sockaddrs.iter().all(|s| s.family != libc::AF_UNIX as u16)
    {
        if let Err(e) = continue_notif(notify_fd, notif.id) {
            debug!(
                "continue_notif failed for non-AF_UNIX pass-through (AfUnixOnly): {}",
                e
            );
            return deny_notif(notify_fd, notif.id);
        }
        return Ok(());
    }

    // TOCTOU check
    if !notif_id_valid(notify_fd, notif.id)? {
        debug!("Network seccomp notification expired (TOCTOU check)");
        return Ok(());
    }

    if evaluate_network_sockaddrs(
        notif.pid,
        notif.data.nr,
        &sockaddrs,
        config,
        network_throttle,
        denials,
        ipc_denials,
    ) == NetworkOutcome::DenyEacces
    {
        respond_notif_errno(notify_fd, notif.id, libc::EACCES)?;
        return Ok(());
    }

    if let Err(e) = continue_notif(notify_fd, notif.id) {
        debug!("continue_notif failed for network notification: {}", e);
        // Must respond to avoid leaving the child blocked. Propagate if
        // deny also fails -- the notification is orphaned.
        return deny_notif(notify_fd, notif.id);
    }

    Ok(())
}

/// Final action for one network seccomp notification after policy evaluation.
#[derive(Debug, PartialEq, Eq)]
enum NetworkOutcome {
    /// Every destination is allowed: let the syscall proceed.
    Continue,
    /// A destination is denied: respond `EACCES`.
    DenyEacces,
}

/// Evaluate every destination of one notification against policy.
fn evaluate_network_sockaddrs(
    child_pid: u32,
    syscall: i32,
    sockaddrs: &[nono::sandbox::SockaddrInfo],
    config: &SupervisorConfig<'_>,
    throttle: &mut NetworkDenialThrottle,
    denials: &mut Vec<DenialRecord>,
    ipc_denials: &mut Vec<nono::diagnostic::IpcDenialRecord>,
) -> NetworkOutcome {
    for sockaddr in sockaddrs {
        match decide_network_notification(child_pid, syscall, sockaddr, config) {
            NetworkDecision::Allow => {}
            NetworkDecision::Deny => {
                // Enforcement is unconditional: the throttle only bounds how
                // much bookkeeping this denial may create. A throttled denial
                // is still a denial (D-02).
                if throttle.admit() {
                    flush_suppressed_network_denials(config, throttle);
                    record_af_unix_ipc_denial(sockaddr, child_pid, syscall, denials, ipc_denials);
                    if let Err(err) = record_network_audit_denial(config, sockaddr, syscall) {
                        warn!("Failed to record network denial audit event: {}", err);
                    }
                }
                return NetworkOutcome::DenyEacces;
            }
        }
    }
    NetworkOutcome::Continue
}

/// Emit one summary event for denials that were enforced but not recorded
/// individually, then reset the counter. Failures are logged, never fatal.
pub(super) fn flush_suppressed_network_denials(
    config: &SupervisorConfig<'_>,
    throttle: &mut NetworkDenialThrottle,
) {
    let count = throttle.take_suppressed();
    if count == 0 {
        return;
    }
    let event = network_denial_event(
        "network syscalls (suppressed)".to_string(),
        None,
        format!(
            "{count} network syscall denials were enforced but not individually recorded \
             (audit rate limit exceeded)"
        ),
    );
    if let Err(err) = push_network_audit_event(config, event) {
        warn!(
            "Failed to record suppressed network denial summary: {}",
            err
        );
    }
}

fn record_af_unix_ipc_denial(
    sockaddr: &nono::sandbox::SockaddrInfo,
    child_pid: u32,
    syscall: i32,
    denials: &mut Vec<DenialRecord>,
    ipc_denials: &mut Vec<nono::diagnostic::IpcDenialRecord>,
) {
    if sockaddr.family != libc::AF_UNIX as u16 {
        return;
    }

    let op = unix_socket_op_for_syscall(syscall);
    let operation = op
        .map(|op| op.to_string())
        .unwrap_or_else(|| format!("syscall {syscall}"));
    let (target, reason, remediation, path_record) = ipc_denial_details(sockaddr, child_pid, op);

    ipc_denials.push(nono::diagnostic::IpcDenialRecord::new(
        target,
        operation,
        reason,
        remediation,
    ));

    let Some((display_path, op)) = path_record else {
        return;
    };
    let access = match op {
        UnixSocketOp::Connect | UnixSocketOp::Send => AccessMode::Read,
        UnixSocketOp::Bind => AccessMode::ReadWrite,
    };

    record_denial(
        denials,
        DenialRecord {
            path: display_path,
            access,
            reason: DenialReason::UnixSocketDenied,
        },
    );
}

type PathIpcDenial = Option<(std::path::PathBuf, UnixSocketOp)>;

fn ipc_denial_details(
    sockaddr: &nono::sandbox::SockaddrInfo,
    child_pid: u32,
    op: Option<UnixSocketOp>,
) -> (String, String, Option<NonoRemediation>, PathIpcDenial) {
    match sockaddr.unix_kind {
        Some(nono::sandbox::UnixSocketKind::Pathname) => {
            let Some(path) = sockaddr.unix_path.as_deref() else {
                return (
                    "unix:<unparsed-pathname>".to_string(),
                    "pathname not parsed".to_string(),
                    None,
                    None,
                );
            };
            let Some(op) = op else {
                return (
                    path.display().to_string(),
                    "unexpected syscall".to_string(),
                    None,
                    None,
                );
            };
            let resolved = resolve_af_unix_sockaddr_path(child_pid, path)
                .unwrap_or_else(|_| path.to_path_buf());
            let canonical = match op {
                UnixSocketOp::Connect | UnixSocketOp::Send => resolved.canonicalize(),
                UnixSocketOp::Bind => canonicalize_unix_socket_bind_path(&resolved),
            };
            let Ok(display_path) = canonical else {
                return (
                    resolved.display().to_string(),
                    "no matching unix_socket capability; target could not be canonicalized"
                        .to_string(),
                    None,
                    None,
                );
            };
            let bind = matches!(op, UnixSocketOp::Bind);
            (
                display_path.display().to_string(),
                "no matching unix_socket capability".to_string(),
                Some(NonoRemediation::GrantUnixSocket {
                    path: display_path.clone(),
                    bind,
                }),
                Some((display_path, op)),
            )
        }
        Some(nono::sandbox::UnixSocketKind::Abstract) => (
            "unix:<abstract>".to_string(),
            "abstract namespace is not covered by pathname capabilities".to_string(),
            None,
            None,
        ),
        Some(nono::sandbox::UnixSocketKind::Unnamed) | None => (
            "unix:<unnamed>".to_string(),
            "no pathname to authorize".to_string(),
            None,
            None,
        ),
    }
}

fn record_network_audit_denial(
    config: &SupervisorConfig<'_>,
    sockaddr: &nono::sandbox::SockaddrInfo,
    syscall: i32,
) -> nono::Result<()> {
    let target = network_audit_target(sockaddr);
    let reason = network_audit_denial_reason(sockaddr, syscall);
    let port = if sockaddr.port == 0 {
        None
    } else {
        Some(sockaddr.port)
    };
    push_network_audit_event(config, network_denial_event(target, port, reason))
}

fn network_denial_event(
    target: String,
    port: Option<u16>,
    reason: String,
) -> nono::undo::NetworkAuditEvent {
    nono::undo::NetworkAuditEvent {
        timestamp_unix_ms: current_unix_millis(),
        mode: nono::undo::NetworkAuditMode::Connect,
        decision: nono::undo::NetworkAuditDecision::Deny,
        route_id: None,
        auth_mechanism: None,
        auth_outcome: None,
        managed_credential_active: None,
        injection_mode: None,
        denial_category: Some(nono::undo::NetworkAuditDenialCategory::HostDenied),
        spiffe_context: None,
        capture_context: None,
        target,
        port,
        method: None,
        path: None,
        status: None,
        reason: Some(reason),
    }
}

fn push_network_audit_event(
    config: &SupervisorConfig<'_>,
    event: nono::undo::NetworkAuditEvent,
) -> nono::Result<()> {
    if let Some(events_mutex) = config.network_audit_events {
        let mut events = events_mutex
            .lock()
            .map_err(|_| NonoError::Snapshot("Network audit event lock poisoned".to_string()))?;
        events.push(event.clone());
    }

    if let Some(recorder_mutex) = config.audit_recorder.as_ref() {
        let mut recorder = recorder_mutex
            .lock()
            .map_err(|_| NonoError::Snapshot("Audit recorder lock poisoned".to_string()))?;
        recorder.record_network_event(event)?;
    }

    Ok(())
}

fn network_audit_target(sockaddr: &nono::sandbox::SockaddrInfo) -> String {
    if sockaddr.family == libc::AF_UNIX as u16 {
        return match sockaddr.unix_kind {
            Some(nono::sandbox::UnixSocketKind::Pathname) => sockaddr
                .unix_path
                .as_ref()
                .map(|path| format!("unix:{}", path.display()))
                .unwrap_or_else(|| "unix:<unparsed>".to_string()),
            Some(nono::sandbox::UnixSocketKind::Abstract) => "unix:<abstract>".to_string(),
            Some(nono::sandbox::UnixSocketKind::Unnamed) | None => "unix:<unnamed>".to_string(),
        };
    }

    format!(
        "family={} loopback={}",
        sockaddr.family, sockaddr.is_loopback
    )
}

fn network_audit_denial_reason(sockaddr: &nono::sandbox::SockaddrInfo, syscall: i32) -> String {
    if sockaddr.family == libc::AF_UNIX as u16 {
        let op = unix_socket_op_for_syscall(syscall)
            .map(|op| op.to_string())
            .unwrap_or_else(|| format!("syscall {syscall}"));
        return match sockaddr.unix_kind {
            Some(nono::sandbox::UnixSocketKind::Pathname) => {
                format!("pathname AF_UNIX {op} denied: no matching unix_socket capability")
            }
            Some(nono::sandbox::UnixSocketKind::Abstract) => {
                format!("abstract AF_UNIX {op} denied: not covered by pathname capabilities")
            }
            Some(nono::sandbox::UnixSocketKind::Unnamed) | None => {
                format!("unnamed AF_UNIX {op} denied: no pathname to authorize")
            }
        };
    }

    format!(
        "network syscall {syscall} denied for family={} port={}",
        sockaddr.family, sockaddr.port
    )
}

fn current_unix_millis() -> u64 {
    static LAST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

    let wall_clock = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| u64::try_from(duration.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0);

    let mut previous = LAST.load(std::sync::atomic::Ordering::Relaxed);
    loop {
        let next = wall_clock.max(previous.saturating_add(1));
        match LAST.compare_exchange_weak(
            previous,
            next,
            std::sync::atomic::Ordering::Relaxed,
            std::sync::atomic::Ordering::Relaxed,
        ) {
            Ok(_) => return next,
            Err(observed) => previous = observed,
        }
    }
}

/// Check if a path matches any capability in the initial set.
///
/// Prefers the most specific capability. If the path is covered but the
/// requested access mode is not granted, returns
/// `InitialCapabilityMatch::Insufficient`.
fn match_initial_capability<'a>(
    path: &std::path::Path,
    requested: AccessMode,
    initial_caps: &'a [InitialCapability],
) -> InitialCapabilityMatch<'a> {
    let mut best_covering: Option<&'a InitialCapability> = None;
    let mut best_sufficient: Option<&'a InitialCapability> = None;
    let mut best_covering_score = 0usize;
    let mut best_sufficient_score = 0usize;

    for cap in initial_caps {
        let covers = if cap.is_file {
            path == cap.path
        } else {
            path.starts_with(&cap.path)
        };

        if !covers {
            continue;
        }

        let score = cap.path.as_os_str().len();
        if score >= best_covering_score {
            best_covering = Some(cap);
            best_covering_score = score;
        }

        if cap.access.contains(requested) && score >= best_sufficient_score {
            best_sufficient = Some(cap);
            best_sufficient_score = score;
        }
    }

    if let Some(cap) = best_sufficient {
        InitialCapabilityMatch::Sufficient(cap)
    } else if let Some(cap) = best_covering {
        InitialCapabilityMatch::Insufficient(cap)
    } else {
        InitialCapabilityMatch::None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn test_rate_limiter_allows_burst() {
        let mut limiter = RateLimiter::new(10, 5);
        for _ in 0..5 {
            assert!(limiter.try_acquire());
        }
        assert!(!limiter.try_acquire());
    }

    #[test]
    fn test_rate_limiter_refills_over_time() {
        let mut limiter = RateLimiter::new(10, 3);
        for _ in 0..3 {
            assert!(limiter.try_acquire());
        }
        assert!(!limiter.try_acquire());
        limiter.last_refill -= std::time::Duration::from_millis(500);
        assert!(limiter.try_acquire());
    }

    #[test]
    fn test_file_capability_exact_match_only() {
        let caps = vec![InitialCapability {
            path: PathBuf::from("/home/user/config.json"),
            access: AccessMode::Read,
            is_file: true,
        }];

        assert!(matches!(
            match_initial_capability(
                &PathBuf::from("/home/user/config.json"),
                AccessMode::Read,
                &caps
            ),
            InitialCapabilityMatch::Sufficient(_)
        ));

        assert!(matches!(
            match_initial_capability(
                &PathBuf::from("/home/user/config.json/subpath"),
                AccessMode::Read,
                &caps
            ),
            InitialCapabilityMatch::None
        ));

        assert!(matches!(
            match_initial_capability(
                &PathBuf::from("/home/user/other.json"),
                AccessMode::Read,
                &caps
            ),
            InitialCapabilityMatch::None
        ));
    }

    #[test]
    fn test_directory_capability_allows_subpaths() {
        let caps = vec![InitialCapability {
            path: PathBuf::from("/home/user/project"),
            access: AccessMode::Read,
            is_file: false,
        }];

        assert!(matches!(
            match_initial_capability(
                &PathBuf::from("/home/user/project"),
                AccessMode::Read,
                &caps
            ),
            InitialCapabilityMatch::Sufficient(_)
        ));

        assert!(matches!(
            match_initial_capability(
                &PathBuf::from("/home/user/project/src/main.rs"),
                AccessMode::Read,
                &caps
            ),
            InitialCapabilityMatch::Sufficient(_)
        ));

        assert!(matches!(
            match_initial_capability(&PathBuf::from("/home/user/other"), AccessMode::Read, &caps),
            InitialCapabilityMatch::None
        ));
    }

    #[test]
    fn test_file_capability_does_not_authorize_fake_subpath() {
        let caps = vec![InitialCapability {
            path: PathBuf::from("/foo/bar"),
            access: AccessMode::Read,
            is_file: true,
        }];

        assert!(matches!(
            match_initial_capability(&PathBuf::from("/foo/bar"), AccessMode::Read, &caps),
            InitialCapabilityMatch::Sufficient(_)
        ));
        assert!(matches!(
            match_initial_capability(&PathBuf::from("/foo/bar/subpath"), AccessMode::Read, &caps),
            InitialCapabilityMatch::None
        ));
        assert!(matches!(
            match_initial_capability(
                &PathBuf::from("/foo/bar/deep/nested/path"),
                AccessMode::Read,
                &caps
            ),
            InitialCapabilityMatch::None
        ));
    }

    #[test]
    fn test_mixed_file_and_directory_capabilities() {
        let caps = vec![
            InitialCapability {
                path: PathBuf::from("/etc/passwd"),
                access: AccessMode::Read,
                is_file: true,
            },
            InitialCapability {
                path: PathBuf::from("/home/user/project"),
                access: AccessMode::Read,
                is_file: false,
            },
        ];

        assert!(matches!(
            match_initial_capability(&PathBuf::from("/etc/passwd"), AccessMode::Read, &caps),
            InitialCapabilityMatch::Sufficient(_)
        ));
        assert!(matches!(
            match_initial_capability(&PathBuf::from("/etc/passwd/fake"), AccessMode::Read, &caps),
            InitialCapabilityMatch::None
        ));

        assert!(matches!(
            match_initial_capability(
                &PathBuf::from("/home/user/project"),
                AccessMode::Read,
                &caps
            ),
            InitialCapabilityMatch::Sufficient(_)
        ));
        assert!(matches!(
            match_initial_capability(
                &PathBuf::from("/home/user/project/src/lib.rs"),
                AccessMode::Read,
                &caps
            ),
            InitialCapabilityMatch::Sufficient(_)
        ));
    }

    #[test]
    fn test_directory_capability_reports_insufficient_access() {
        let caps = vec![InitialCapability {
            path: PathBuf::from("/home/user/project"),
            access: AccessMode::Read,
            is_file: false,
        }];

        assert!(matches!(
            match_initial_capability(
                &PathBuf::from("/home/user/project/output.txt"),
                AccessMode::Write,
                &caps
            ),
            InitialCapabilityMatch::Insufficient(_)
        ));
    }

    // --- decide_network_notification tests (issue #685) ---------------------
    //
    // These exercise the proxy-only seccomp fallback path that runs on
    // Landlock < V4 kernels. The key invariant: pathname `AF_UNIX` must be
    // checked against the explicit Unix-socket allowlist instead of being
    // decided by TCP proxy ports.

    mod network_decision {
        use super::super::{
            decide_network_notification, LinuxNetworkNotifyMode, NetworkDecision, SupervisorConfig,
        };
        use nix::libc;
        use nono::sandbox::{
            SockaddrInfo, UnixSocketKind, SYS_BIND, SYS_CONNECT, SYS_SENDMMSG, SYS_SENDMSG,
            SYS_SENDTO,
        };
        use nono::supervisor::{ApprovalDecision, CapabilityRequest};
        use nono::{ApprovalBackend, UnixSocketCapability, UnixSocketMode};
        use std::os::unix::net::UnixListener;
        use std::path::{Path, PathBuf};

        pub(super) struct DenyAllBackend;
        impl ApprovalBackend for DenyAllBackend {
            fn request_capability(
                &self,
                _req: &CapabilityRequest,
            ) -> nono::Result<ApprovalDecision> {
                Ok(ApprovalDecision::Denied {
                    reason: "test".to_string(),
                })
            }
            fn backend_name(&self) -> &str {
                "deny-all-test"
            }
        }

        pub(super) fn make_config<'a>(
            backend: &'a DenyAllBackend,
            proxy_port: u16,
            proxy_bind_ports: Vec<u16>,
            unix_socket_allowlist: &'a [UnixSocketCapability],
        ) -> SupervisorConfig<'a> {
            static REDACTION_POLICY: std::sync::LazyLock<nono::ScrubPolicy> =
                std::sync::LazyLock::new(nono::ScrubPolicy::secure_default);
            SupervisorConfig {
                protected_roots: &[],
                approval_backend: backend,
                session_id: "test-net-decision",
                attach_initial_client: false,
                detach_sequence: None,
                open_url_origins: &[],
                open_url_allow_localhost: false,
                audit_recorder: None,
                network_audit_events: None,
                redaction_policy: &REDACTION_POLICY,
                allow_launch_services_active: false,
                proxy_port,
                proxy_bind_ports,
                proxy_bind_port_ranges: Vec::new(),
                proxy_connect_ports: Vec::new(),
                proxy_connect_port_ranges: Vec::new(),
                unix_socket_allowlist,
                linux_network_notify_mode: LinuxNetworkNotifyMode::ProxyOnly,
                proc_comm_notify: false,
            }
        }

        /// Like [`make_config`], but also accepts `proxy_bind_port_ranges` for
        /// range-based bind-allowance tests.
        fn make_config_with_ranges<'a>(
            backend: &'a DenyAllBackend,
            proxy_port: u16,
            proxy_bind_ports: Vec<u16>,
            proxy_bind_port_ranges: Vec<(u16, u16)>,
            unix_socket_allowlist: &'a [UnixSocketCapability],
        ) -> SupervisorConfig<'a> {
            let mut config =
                make_config(backend, proxy_port, proxy_bind_ports, unix_socket_allowlist);
            config.proxy_bind_port_ranges = proxy_bind_port_ranges;
            config
        }

        fn unix_pathname(path: &Path) -> SockaddrInfo {
            // Matches what read_notif_sockaddr() produces for a
            // filesystem-backed AF_UNIX socket (e.g. /tmp/test.sock).
            SockaddrInfo {
                family: libc::AF_UNIX as u16,
                port: 0,
                is_loopback: true,
                unix_kind: Some(UnixSocketKind::Pathname),
                unix_path: Some(path.to_path_buf()),
            }
        }

        fn unix_abstract() -> SockaddrInfo {
            SockaddrInfo {
                family: libc::AF_UNIX as u16,
                port: 0,
                is_loopback: true,
                unix_kind: Some(UnixSocketKind::Abstract),
                unix_path: None,
            }
        }

        fn unix_unnamed() -> SockaddrInfo {
            SockaddrInfo {
                family: libc::AF_UNIX as u16,
                port: 0,
                is_loopback: true,
                unix_kind: Some(UnixSocketKind::Unnamed),
                unix_path: None,
            }
        }

        pub(super) fn inet_loopback(port: u16) -> SockaddrInfo {
            SockaddrInfo {
                family: libc::AF_INET as u16,
                port,
                is_loopback: true,
                unix_kind: None,
                unix_path: None,
            }
        }

        pub(super) fn inet_external(port: u16) -> SockaddrInfo {
            SockaddrInfo {
                family: libc::AF_INET as u16,
                port,
                is_loopback: false,
                unix_kind: None,
                unix_path: None,
            }
        }

        fn socket_path(dir: &tempfile::TempDir, name: &str) -> PathBuf {
            dir.path().join(name)
        }

        pub(super) fn test_pid() -> u32 {
            std::process::id()
        }

        fn make_af_unix_only_config<'a>(
            backend: &'a DenyAllBackend,
            unix_socket_allowlist: &'a [UnixSocketCapability],
        ) -> SupervisorConfig<'a> {
            let mut config = make_config(backend, 0, Vec::new(), unix_socket_allowlist);
            config.linux_network_notify_mode = LinuxNetworkNotifyMode::AfUnixOnly;
            config
        }

        /// Pathname `bind(AF_UNIX, "/tmp/…")` is mediated by explicit
        /// Unix-socket grants, not TCP bind ports.
        #[test]
        fn af_unix_pathname_bind_is_allowed_by_connect_bind_grant() {
            let backend = DenyAllBackend;
            let dir = tempfile::tempdir().expect("tempdir");
            let path = socket_path(&dir, "test.sock");
            let allowlist =
                vec![
                    UnixSocketCapability::new_file(&path, UnixSocketMode::ConnectBind)
                        .expect("socket grant"),
                ];
            let config = make_config(&backend, 0, Vec::new(), &allowlist);
            assert_eq!(
                decide_network_notification(test_pid(), SYS_BIND, &unix_pathname(&path), &config),
                NetworkDecision::Allow,
                "pathname AF_UNIX bind must be allowed when a connect+bind grant covers it"
            );
        }

        /// Pathname `connect(AF_UNIX, "/tmp/…")` is allowed only when the
        /// canonical socket path matches the explicit allowlist.
        #[test]
        fn af_unix_pathname_connect_is_allowed_by_grant() {
            let backend = DenyAllBackend;
            let dir = tempfile::tempdir().expect("tempdir");
            let path = socket_path(&dir, "test.sock");
            let _listener = UnixListener::bind(&path).expect("bind unix listener");
            let allowlist = vec![
                UnixSocketCapability::new_file(&path, UnixSocketMode::Connect)
                    .expect("socket grant"),
            ];
            let config = make_config(&backend, 8080, Vec::new(), &allowlist);
            assert_eq!(
                decide_network_notification(
                    test_pid(),
                    SYS_CONNECT,
                    &unix_pathname(&path),
                    &config,
                ),
                NetworkDecision::Allow,
                "pathname AF_UNIX connect must be allowed when a connect grant covers it"
            );
        }

        #[test]
        fn af_unix_pathname_connect_without_grant_is_denied() {
            let backend = DenyAllBackend;
            let dir = tempfile::tempdir().expect("tempdir");
            let path = socket_path(&dir, "test.sock");
            let _listener = UnixListener::bind(&path).expect("bind unix listener");
            let config = make_config(&backend, 8080, Vec::new(), &[]);
            assert_eq!(
                decide_network_notification(
                    test_pid(),
                    SYS_CONNECT,
                    &unix_pathname(&path),
                    &config,
                ),
                NetworkDecision::Deny
            );
        }

        #[test]
        fn af_unix_pathname_bind_requires_connect_bind_grant() {
            let backend = DenyAllBackend;
            let dir = tempfile::tempdir().expect("tempdir");
            let path = socket_path(&dir, "test.sock");
            let _listener = UnixListener::bind(&path).expect("bind unix listener");
            let allowlist = vec![
                UnixSocketCapability::new_file(&path, UnixSocketMode::Connect)
                    .expect("socket grant"),
            ];
            let config = make_config(&backend, 0, Vec::new(), &allowlist);
            assert_eq!(
                decide_network_notification(test_pid(), SYS_BIND, &unix_pathname(&path), &config),
                NetworkDecision::Deny
            );
        }

        #[test]
        fn af_unix_dir_children_does_not_allow_nested_path() {
            let backend = DenyAllBackend;
            let dir = tempfile::tempdir().expect("tempdir");
            let nested = dir.path().join("nested");
            std::fs::create_dir(&nested).expect("create nested dir");
            let direct_path = socket_path(&dir, "direct.sock");
            let nested_path = nested.join("nested.sock");
            let allowlist =
                vec![
                    UnixSocketCapability::new_dir(dir.path(), UnixSocketMode::ConnectBind)
                        .expect("socket dir grant"),
                ];
            let config = make_config(&backend, 0, Vec::new(), &allowlist);
            assert_eq!(
                decide_network_notification(
                    test_pid(),
                    SYS_BIND,
                    &unix_pathname(&direct_path),
                    &config,
                ),
                NetworkDecision::Allow
            );
            assert_eq!(
                decide_network_notification(
                    test_pid(),
                    SYS_BIND,
                    &unix_pathname(&nested_path),
                    &config,
                ),
                NetworkDecision::Deny
            );
        }

        #[test]
        fn af_unix_dir_subtree_allows_nested_path() {
            let backend = DenyAllBackend;
            let dir = tempfile::tempdir().expect("tempdir");
            let nested = dir.path().join("nested");
            std::fs::create_dir(&nested).expect("create nested dir");
            let nested_path = nested.join("nested.sock");
            let allowlist = vec![UnixSocketCapability::new_dir_subtree(
                dir.path(),
                UnixSocketMode::ConnectBind,
            )
            .expect("socket subtree grant")];
            let config = make_config(&backend, 0, Vec::new(), &allowlist);
            assert_eq!(
                decide_network_notification(
                    test_pid(),
                    SYS_BIND,
                    &unix_pathname(&nested_path),
                    &config,
                ),
                NetworkDecision::Allow
            );
        }

        /// Scope-limit test: abstract-namespace AF_UNIX (`sun_path[0] == 0`)
        /// is not covered by pathname socket capabilities, so it stays
        /// denied.
        #[test]
        fn af_unix_abstract_is_denied() {
            let backend = DenyAllBackend;
            let config = make_config(&backend, 0, Vec::new(), &[]);
            assert_eq!(
                decide_network_notification(test_pid(), SYS_BIND, &unix_abstract(), &config),
                NetworkDecision::Deny,
                "abstract AF_UNIX must be denied because pathname grants do not cover it"
            );
            assert_eq!(
                decide_network_notification(test_pid(), SYS_CONNECT, &unix_abstract(), &config),
                NetworkDecision::Deny,
            );
        }

        /// Unnamed AF_UNIX (`addrlen == 2`) has no path to check, so fail
        /// closed — consistent with abstract handling.
        #[test]
        fn af_unix_unnamed_is_denied() {
            let backend = DenyAllBackend;
            let config = make_config(&backend, 0, Vec::new(), &[]);
            assert_eq!(
                decide_network_notification(test_pid(), SYS_BIND, &unix_unnamed(), &config),
                NetworkDecision::Deny
            );
        }

        /// Security-critical: the `AF_UNIX → Allow` short-circuit must not
        /// leak into AF_INET. A child connecting to an external host on
        /// `proxy_port` must still be denied — otherwise the proxy could be
        /// bypassed.
        #[test]
        fn af_inet_connect_to_external_host_denied() {
            let backend = DenyAllBackend;
            let config = make_config(&backend, 8080, Vec::new(), &[]);
            assert_eq!(
                decide_network_notification(test_pid(), SYS_CONNECT, &inet_external(8080), &config),
                NetworkDecision::Deny
            );
        }

        /// Proves the refactor didn't collapse AF_INET bind to unconditional
        /// Allow. A port not in `proxy_bind_ports` must still fail.
        #[test]
        fn af_inet_bind_on_disallowed_port_denied() {
            let backend = DenyAllBackend;
            let config = make_config(&backend, 0, vec![3000], &[]);
            assert_eq!(
                decide_network_notification(test_pid(), SYS_BIND, &inet_loopback(4000), &config),
                NetworkDecision::Deny
            );
        }

        /// A port strictly inside a configured `proxy_bind_port_ranges` entry
        /// must be allowed, even with an empty discrete `proxy_bind_ports`.
        #[test]
        fn bind_within_port_range_is_allowed() {
            let backend = DenyAllBackend;
            let config = make_config_with_ranges(&backend, 0, Vec::new(), vec![(3000, 3010)], &[]);
            assert_eq!(
                decide_network_notification(test_pid(), SYS_BIND, &inet_loopback(3005), &config),
                NetworkDecision::Allow
            );
        }

        /// A port one below the range start, and one above the range end,
        /// must both stay denied.
        #[test]
        fn bind_outside_port_range_is_denied() {
            let backend = DenyAllBackend;
            let config = make_config_with_ranges(&backend, 0, Vec::new(), vec![(3000, 3010)], &[]);
            assert_eq!(
                decide_network_notification(test_pid(), SYS_BIND, &inet_loopback(2999), &config),
                NetworkDecision::Deny
            );
            assert_eq!(
                decide_network_notification(test_pid(), SYS_BIND, &inet_loopback(3011), &config),
                NetworkDecision::Deny
            );
        }

        /// Union semantics: a port allowed via EITHER the discrete list OR a
        /// range must be allowed.
        #[test]
        fn bind_allowed_by_individual_port_or_range() {
            let backend = DenyAllBackend;
            let config = make_config_with_ranges(&backend, 0, vec![9090], vec![(3000, 3010)], &[]);
            // Allowed via the discrete list.
            assert_eq!(
                decide_network_notification(test_pid(), SYS_BIND, &inet_loopback(9090), &config),
                NetworkDecision::Allow
            );
            // Allowed via the range.
            assert_eq!(
                decide_network_notification(test_pid(), SYS_BIND, &inet_loopback(3007), &config),
                NetworkDecision::Allow
            );
            // Neither list nor range covers this port.
            assert_eq!(
                decide_network_notification(test_pid(), SYS_BIND, &inet_loopback(4000), &config),
                NetworkDecision::Deny
            );
        }

        // --- ProxyOnly explicit localhost connect ports (UNIXP-03, #2042) ----

        fn make_connect_config<'a>(
            backend: &'a DenyAllBackend,
            proxy_port: u16,
            bind_ports: Vec<u16>,
            connect_ports: Vec<u16>,
            connect_ranges: Vec<(u16, u16)>,
        ) -> SupervisorConfig<'a> {
            let mut config = make_config(backend, proxy_port, bind_ports, &[]);
            config.proxy_connect_ports = connect_ports;
            config.proxy_connect_port_ranges = connect_ranges;
            config
        }

        #[test]
        fn proxy_only_allows_explicit_localhost_connect_port() {
            let backend = DenyAllBackend;
            let config = make_connect_config(&backend, 8080, Vec::new(), vec![5432], Vec::new());
            for syscall in [SYS_CONNECT, SYS_SENDTO, SYS_SENDMSG, SYS_SENDMMSG] {
                assert_eq!(
                    decide_network_notification(test_pid(), syscall, &inet_loopback(5432), &config),
                    NetworkDecision::Allow,
                    "syscall {syscall}"
                );
            }
            assert_eq!(
                decide_network_notification(test_pid(), SYS_CONNECT, &inet_loopback(5433), &config),
                NetworkDecision::Deny
            );
        }

        #[test]
        fn proxy_only_allows_explicit_localhost_connect_range() {
            let backend = DenyAllBackend;
            let config =
                make_connect_config(&backend, 8080, Vec::new(), Vec::new(), vec![(3000, 3010)]);
            for port in [3000, 3005, 3010] {
                assert_eq!(
                    decide_network_notification(
                        test_pid(),
                        SYS_CONNECT,
                        &inet_loopback(port),
                        &config
                    ),
                    NetworkDecision::Allow,
                    "port {port}"
                );
            }
            for port in [2999, 3011] {
                assert_eq!(
                    decide_network_notification(
                        test_pid(),
                        SYS_CONNECT,
                        &inet_loopback(port),
                        &config
                    ),
                    NetworkDecision::Deny,
                    "port {port}"
                );
            }
        }

        /// The `is_loopback` conjunct: an open port or range never authorizes
        /// an external destination.
        #[test]
        fn proxy_only_denies_external_destination_for_open_port() {
            let backend = DenyAllBackend;
            let config =
                make_connect_config(&backend, 8080, Vec::new(), vec![5432], vec![(3000, 3010)]);
            for port in [5432, 3005, 8080] {
                assert_eq!(
                    decide_network_notification(
                        test_pid(),
                        SYS_CONNECT,
                        &inet_external(port),
                        &config
                    ),
                    NetworkDecision::Deny,
                    "external port {port}"
                );
            }
        }

        #[test]
        fn proxy_only_keeps_proxy_port_allowed() {
            let backend = DenyAllBackend;
            let config = make_connect_config(&backend, 8080, Vec::new(), vec![5432], Vec::new());
            assert_eq!(
                decide_network_notification(test_pid(), SYS_CONNECT, &inet_loopback(8080), &config),
                NetworkDecision::Allow
            );
        }

        #[test]
        fn proxy_only_allows_bind_on_discrete_localhost_port() {
            let backend = DenyAllBackend;
            let config = make_connect_config(&backend, 8080, vec![5432], vec![5432], Vec::new());
            assert_eq!(
                decide_network_notification(test_pid(), SYS_BIND, &inet_loopback(5432), &config),
                NetworkDecision::Allow
            );
            assert_eq!(
                decide_network_notification(test_pid(), SYS_BIND, &inet_loopback(5433), &config),
                NetworkDecision::Deny
            );
        }

        #[test]
        fn af_unix_only_mode_allows_non_af_unix_to_continue() {
            let backend = DenyAllBackend;
            let config = make_af_unix_only_config(&backend, &[]);
            assert_eq!(
                decide_network_notification(test_pid(), SYS_CONNECT, &inet_external(8080), &config),
                NetworkDecision::Allow
            );
            assert_eq!(
                decide_network_notification(test_pid(), SYS_BIND, &inet_loopback(4000), &config),
                NetworkDecision::Allow
            );
        }

        // --- sendto/sendmsg/sendmmsg tests (issue #1089) -------------------
        //
        // Datagram AF_UNIX sockets use sendto/sendmsg/sendmmsg instead of
        // connect. These must be mediated against the same pathname allowlist.

        /// Pathname `sendto(AF_UNIX, "/tmp/...")` is allowed when a connect
        /// grant covers the path. Connect grants cover both connect and send.
        #[test]
        fn af_unix_pathname_sendto_is_allowed_by_connect_grant() {
            let backend = DenyAllBackend;
            let dir = tempfile::tempdir().expect("tempdir");
            let path = socket_path(&dir, "dgram.sock");
            let _listener = UnixListener::bind(&path).expect("bind unix listener");
            let allowlist = vec![
                UnixSocketCapability::new_file(&path, UnixSocketMode::Connect)
                    .expect("socket grant"),
            ];
            let config = make_config(&backend, 8080, Vec::new(), &allowlist);
            assert_eq!(
                decide_network_notification(test_pid(), SYS_SENDTO, &unix_pathname(&path), &config,),
                NetworkDecision::Allow,
                "pathname AF_UNIX sendto must be allowed when a connect grant covers it"
            );
        }

        /// Pathname `sendmsg(AF_UNIX, "/tmp/...")` is allowed when a connect
        /// grant covers the path. Same as sendto.
        #[test]
        fn af_unix_pathname_sendmsg_is_allowed_by_connect_grant() {
            let backend = DenyAllBackend;
            let dir = tempfile::tempdir().expect("tempdir");
            let path = socket_path(&dir, "dgram.sock");
            let _listener = UnixListener::bind(&path).expect("bind unix listener");
            let allowlist = vec![
                UnixSocketCapability::new_file(&path, UnixSocketMode::Connect)
                    .expect("socket grant"),
            ];
            let config = make_config(&backend, 8080, Vec::new(), &allowlist);
            assert_eq!(
                decide_network_notification(
                    test_pid(),
                    SYS_SENDMSG,
                    &unix_pathname(&path),
                    &config,
                ),
                NetworkDecision::Allow,
                "pathname AF_UNIX sendmsg must be allowed when a connect grant covers it"
            );
        }

        /// Pathname `sendmmsg(AF_UNIX, "/tmp/...")` is allowed when a connect
        /// grant covers the path. Same as sendmsg, but batched.
        #[test]
        fn af_unix_pathname_sendmmsg_is_allowed_by_connect_grant() {
            let backend = DenyAllBackend;
            let dir = tempfile::tempdir().expect("tempdir");
            let path = socket_path(&dir, "dgram.sock");
            let _listener = UnixListener::bind(&path).expect("bind unix listener");
            let allowlist = vec![
                UnixSocketCapability::new_file(&path, UnixSocketMode::Connect)
                    .expect("socket grant"),
            ];
            let config = make_config(&backend, 8080, Vec::new(), &allowlist);
            assert_eq!(
                decide_network_notification(
                    test_pid(),
                    SYS_SENDMMSG,
                    &unix_pathname(&path),
                    &config,
                ),
                NetworkDecision::Allow,
                "pathname AF_UNIX sendmmsg must be allowed when a connect grant covers it"
            );
        }

        /// `sendto(AF_UNIX)` without a matching grant is denied.
        #[test]
        fn af_unix_pathname_sendto_without_grant_is_denied() {
            let backend = DenyAllBackend;
            let dir = tempfile::tempdir().expect("tempdir");
            let path = socket_path(&dir, "dgram.sock");
            let _listener = UnixListener::bind(&path).expect("bind unix listener");
            let config = make_config(&backend, 8080, Vec::new(), &[]);
            assert_eq!(
                decide_network_notification(test_pid(), SYS_SENDTO, &unix_pathname(&path), &config,),
                NetworkDecision::Deny,
                "pathname AF_UNIX sendto without grant must be denied"
            );
        }

        /// `sendmsg(AF_UNIX)` without a matching grant is denied.
        #[test]
        fn af_unix_pathname_sendmsg_without_grant_is_denied() {
            let backend = DenyAllBackend;
            let dir = tempfile::tempdir().expect("tempdir");
            let path = socket_path(&dir, "dgram.sock");
            let _listener = UnixListener::bind(&path).expect("bind unix listener");
            let config = make_config(&backend, 8080, Vec::new(), &[]);
            assert_eq!(
                decide_network_notification(
                    test_pid(),
                    SYS_SENDMSG,
                    &unix_pathname(&path),
                    &config,
                ),
                NetworkDecision::Deny,
                "pathname AF_UNIX sendmsg without grant must be denied"
            );
        }

        /// `sendmmsg(AF_UNIX)` without a matching grant is denied.
        #[test]
        fn af_unix_pathname_sendmmsg_without_grant_is_denied() {
            let backend = DenyAllBackend;
            let dir = tempfile::tempdir().expect("tempdir");
            let path = socket_path(&dir, "dgram.sock");
            let _listener = UnixListener::bind(&path).expect("bind unix listener");
            let config = make_config(&backend, 8080, Vec::new(), &[]);
            assert_eq!(
                decide_network_notification(
                    test_pid(),
                    SYS_SENDMMSG,
                    &unix_pathname(&path),
                    &config,
                ),
                NetworkDecision::Deny,
                "pathname AF_UNIX sendmmsg without grant must be denied"
            );
        }

        /// Abstract AF_UNIX `sendto` is denied (same as connect).
        #[test]
        fn af_unix_abstract_sendto_is_denied() {
            let backend = DenyAllBackend;
            let config = make_config(&backend, 0, Vec::new(), &[]);
            assert_eq!(
                decide_network_notification(test_pid(), SYS_SENDTO, &unix_abstract(), &config),
                NetworkDecision::Deny,
                "abstract AF_UNIX sendto must be denied"
            );
        }

        /// AF_INET `sendto` to an external host is denied (same as connect).
        #[test]
        fn af_inet_sendto_to_external_host_denied() {
            let backend = DenyAllBackend;
            let config = make_config(&backend, 8080, Vec::new(), &[]);
            assert_eq!(
                decide_network_notification(test_pid(), SYS_SENDTO, &inet_external(8080), &config),
                NetworkDecision::Deny,
                "AF_INET sendto to external host must be denied"
            );
        }

        /// AF_INET `sendto` to loopback proxy port is allowed (same as connect).
        #[test]
        fn af_inet_sendto_to_proxy_port_allowed() {
            let backend = DenyAllBackend;
            let config = make_config(&backend, 8080, Vec::new(), &[]);
            assert_eq!(
                decide_network_notification(test_pid(), SYS_SENDTO, &inet_loopback(8080), &config),
                NetworkDecision::Allow,
                "AF_INET sendto to loopback proxy port must be allowed"
            );
        }

        /// AF_INET `sendmsg` to an external host is denied (same as connect).
        #[test]
        fn af_inet_sendmsg_to_external_host_denied() {
            let backend = DenyAllBackend;
            let config = make_config(&backend, 8080, Vec::new(), &[]);
            assert_eq!(
                decide_network_notification(test_pid(), SYS_SENDMSG, &inet_external(8080), &config),
                NetworkDecision::Deny,
                "AF_INET sendmsg to external host must be denied"
            );
        }

        /// AF_INET `sendmmsg` to an external host is denied (same as connect).
        #[test]
        fn af_inet_sendmmsg_to_external_host_denied() {
            let backend = DenyAllBackend;
            let config = make_config(&backend, 8080, Vec::new(), &[]);
            assert_eq!(
                decide_network_notification(
                    test_pid(),
                    SYS_SENDMMSG,
                    &inet_external(8080),
                    &config,
                ),
                NetworkDecision::Deny,
                "AF_INET sendmmsg to external host must be denied"
            );
        }

        /// In AF_UNIX-only mode, non-AF_UNIX sendto is allowed (Landlock
        /// handles TCP).
        #[test]
        fn af_unix_only_mode_allows_non_af_unix_sendto() {
            let backend = DenyAllBackend;
            let config = make_af_unix_only_config(&backend, &[]);
            assert_eq!(
                decide_network_notification(test_pid(), SYS_SENDTO, &inet_external(8080), &config),
                NetworkDecision::Allow,
                "AF_UNIX-only mode must allow non-AF_UNIX sendto"
            );
        }
    }

    // --- network denial throttle (upstream #2047, Linux slice) ---------------
    //
    // The throttle may bound denial bookkeeping, never the enforcement
    // decision: a denied syscall stays denied, an allowed one is never denied
    // because the audit budget ran out.
    mod network_denial_throttle {
        use super::super::{
            evaluate_network_sockaddrs, flush_suppressed_network_denials, NetworkDenialThrottle,
            NetworkOutcome,
        };
        use super::network_decision::{
            inet_external, inet_loopback, make_config, test_pid, DenyAllBackend,
        };
        use nono::sandbox::SYS_CONNECT;

        fn exhausted(rate: u32, burst: u32) -> NetworkDenialThrottle {
            let mut throttle = NetworkDenialThrottle::new(rate, burst);
            while throttle.admit() {}
            // The final failed admit() counted one suppressed denial.
            let _ = throttle.take_suppressed();
            throttle
        }

        #[test]
        fn allowed_network_call_never_denied_under_load() {
            let backend = DenyAllBackend;
            let config = make_config(&backend, 8080, Vec::new(), &[]);
            let mut throttle = exhausted(1, 1);
            let mut denials = Vec::new();
            let mut ipc_denials = Vec::new();
            for _ in 0..20 {
                let outcome = evaluate_network_sockaddrs(
                    test_pid(),
                    SYS_CONNECT,
                    &[inet_loopback(8080)],
                    &config,
                    &mut throttle,
                    &mut denials,
                    &mut ipc_denials,
                );
                assert_eq!(outcome, NetworkOutcome::Continue);
            }
            assert_eq!(
                throttle.take_suppressed(),
                0,
                "allowed calls must not consume or count against the denial budget"
            );
        }

        #[test]
        fn denial_audit_is_throttled_not_the_denial() {
            let backend = DenyAllBackend;
            let events = std::sync::Mutex::new(Vec::new());
            let mut config = make_config(&backend, 8080, Vec::new(), &[]);
            config.network_audit_events = Some(&events);
            // A refill rate of 1/s cannot add a token during this burst.
            let mut throttle = NetworkDenialThrottle::new(1, 5);
            let mut denials = Vec::new();
            let mut ipc_denials = Vec::new();
            for _ in 0..8 {
                let outcome = evaluate_network_sockaddrs(
                    test_pid(),
                    SYS_CONNECT,
                    &[inet_external(443)],
                    &config,
                    &mut throttle,
                    &mut denials,
                    &mut ipc_denials,
                );
                assert_eq!(
                    outcome,
                    NetworkOutcome::DenyEacces,
                    "every denial stays a denial"
                );
            }
            assert_eq!(
                events.lock().expect("lock").len(),
                5,
                "only admitted denials recorded"
            );
            assert_eq!(throttle.take_suppressed(), 3);
        }

        #[test]
        fn suppressed_summary_flushed_at_exit() {
            let backend = DenyAllBackend;
            let events = std::sync::Mutex::new(Vec::new());
            let mut config = make_config(&backend, 8080, Vec::new(), &[]);
            config.network_audit_events = Some(&events);
            let mut throttle = NetworkDenialThrottle::new(1, 2);
            let mut denials = Vec::new();
            let mut ipc_denials = Vec::new();
            for _ in 0..6 {
                let _ = evaluate_network_sockaddrs(
                    test_pid(),
                    SYS_CONNECT,
                    &[inet_external(443)],
                    &config,
                    &mut throttle,
                    &mut denials,
                    &mut ipc_denials,
                );
            }
            assert_eq!(events.lock().expect("lock").len(), 2);

            flush_suppressed_network_denials(&config, &mut throttle);
            {
                let recorded = events.lock().expect("lock");
                assert_eq!(recorded.len(), 3, "exactly one summary event");
                let reason = recorded[2].reason.clone().unwrap_or_default();
                assert!(reason.contains("4 network syscall denials"), "{reason}");
            }

            flush_suppressed_network_denials(&config, &mut throttle);
            assert_eq!(
                events.lock().expect("lock").len(),
                3,
                "flush resets the counter; a second flush emits nothing"
            );
        }
    }
}

pub(super) mod cgroup {
    use crate::launch_runtime::ResourceLimits;
    use nono::{NonoError, Result, CGROUP_V2_HINT};
    use std::io;
    use std::path::PathBuf;
    use tracing::warn;

    /// RAII guard for a cgroup v2 session.
    ///
    /// Creates and manages a cgroup for a sandboxed process tree. On drop, removes
    /// the cgroup directory unconditionally (panic-safe cleanup).
    ///
    /// # RAII Guarantee
    ///
    /// The cgroup directory is removed when this struct is dropped, regardless of
    /// whether the session completed successfully or panicked. This prevents leftover
    /// cgroup directories that would waste kernel resources.
    pub(crate) struct CgroupSession {
        /// Absolute path to the nono-<session-id> cgroup directory.
        pub(crate) path: PathBuf,
        /// Resource limits to apply (stored for `apply_limits`).
        pub(crate) limits: ResourceLimits,
    }

    impl CgroupSession {
        /// Parse a `/proc/self/cgroup` contents string and extract the delegated cgroup path.
        ///
        /// # cgroup v2 format
        ///
        /// A pure cgroup v2 system produces exactly ONE line:
        /// ```text
        /// 0::/user.slice/user-1000.slice/user@1000.service/app.slice/app-foo.scope
        /// ```
        ///
        /// A cgroup v1 or hybrid system produces multiple lines (one per hierarchy) or
        /// lines with a non-zero hierarchy ID. Both cases cause a fail-fast error.
        ///
        /// # Errors
        ///
        /// Returns `Err(NonoError::UnsupportedKernelFeature { .. })` (with the
        /// LOCKED `cgroup_no_v1=all` boot-flag hint per Phase 37 D-07) when:
        /// - The contents are empty
        /// - There are multiple lines (cgroup v1 or hybrid mode)
        /// - The single line does not start with `0::` (not pure cgroup v2)
        ///
        /// Returns `Err(NonoError::UnsupportedPlatform(...))` only for the
        /// path-traversal guard below (kernel is fine; /proc content is
        /// malformed/malicious — the boot-flag hint would mislead the user).
        pub(crate) fn detect_from_str(contents: &str) -> Result<PathBuf> {
            let trimmed = contents.trim();
            if trimmed.is_empty() {
                // Phase 37 D-05 / D-07 site 1: empty /proc/self/cgroup is a
                // kernel-misconfig signal (cgroup-v1 host or no delegation).
                return Err(NonoError::UnsupportedKernelFeature {
                    feature: "cgroup_v2".into(),
                    hint: CGROUP_V2_HINT.into(),
                });
            }
            let mut lines = trimmed.lines();
            let first = lines.next().unwrap_or("");
            if lines.next().is_some() {
                // Phase 37 D-05 / D-07 site 2: multi-line content = cgroup v1
                // or hybrid mode; pure v2 emits exactly one line.
                return Err(NonoError::UnsupportedKernelFeature {
                    feature: "cgroup_v2".into(),
                    hint: CGROUP_V2_HINT.into(),
                });
            }
            // Pure cgroup v2 has exactly one line starting with "0::"
            let cgroup_rel = first.strip_prefix("0::").ok_or_else(|| {
                // Phase 37 D-05 / D-07 site 3: missing `0::` prefix = cgroup v1
                // or hybrid mode (still a kernel-misconfig signal).
                NonoError::UnsupportedKernelFeature {
                    feature: "cgroup_v2".into(),
                    hint: CGROUP_V2_HINT.into(),
                }
            })?;
            let abs_path = PathBuf::from("/sys/fs/cgroup")
                .join(cgroup_rel.trim_start_matches('/').trim_end_matches('/'));
            // WR-03: Validate the constructed path stays within /sys/fs/cgroup.
            //
            // We perform two complementary component-level checks (NOT string
            // operations) per CLAUDE.md § Path Handling:
            //
            //   1. `Path::starts_with("/sys/fs/cgroup")` rejects entries that, after
            //      `trim_start_matches('/')`, somehow produce a path that does not
            //      have `/sys/fs/cgroup` as a component prefix. Note that this check
            //      alone is NOT sufficient to catch `..` traversal because
            //      `Path::starts_with` does not normalize parent-dir references —
            //      `/sys/fs/cgroup/../../etc` has the components `[/, sys, fs,
            //      cgroup, .., .., etc]` and DOES start with `/sys/fs/cgroup`.
            //
            //   2. We additionally reject any path containing a `Component::ParentDir`
            //      (`..`). A well-formed cgroup-v2 delegated path from
            //      `/proc/self/cgroup` never contains `..`; its presence indicates a
            //      malicious or compromised /proc entry attempting to redirect path
            //      construction outside `/sys/fs/cgroup` (e.g., `0::/../../etc`).
            //
            // Both checks fail closed with `NonoError::UnsupportedPlatform`
            // (Phase 37 D-07: KEEP — this site is /proc-tampering, not kernel misconfig).
            use std::path::Component;
            if !abs_path.starts_with("/sys/fs/cgroup")
                || abs_path
                    .components()
                    .any(|c| matches!(c, Component::ParentDir))
            {
                // Phase 37 D-07: KEEP as UnsupportedPlatform — /proc tampering, not kernel misconfig.
                // The cgroup_no_v1=all boot-flag hint would mislead the user here because the
                // kernel is fine — /proc/self/cgroup content is malformed/malicious. This is the
                // 1-of-5 detection site intentionally NOT swapped to UnsupportedKernelFeature.
                return Err(NonoError::UnsupportedPlatform(format!(
                    "cgroup_v2: constructed cgroup path {abs_path:?} escapes /sys/fs/cgroup \
                     (path traversal detected in /proc/self/cgroup content)"
                )));
            }
            Ok(abs_path)
        }

        /// Detect the systemd-delegated cgroup v2 path for the current process.
        ///
        /// Reads `/proc/self/cgroup`, validates it is pure cgroup v2, and returns
        /// the absolute path to the delegated cgroup directory under `/sys/fs/cgroup`.
        ///
        /// # Fail-fast guarantee
        ///
        /// If the system is not running pure cgroup v2 with systemd delegation,
        /// returns `Err(NonoError::UnsupportedKernelFeature { feature: "cgroup_v2", hint })`
        /// (Phase 37 D-05) BEFORE any child is spawned. This is the enforcement point
        /// for REQ-RESL-NIX-01 acceptance criterion 5. The path-traversal guard inside
        /// `detect_from_str` is the one exception that still returns
        /// `NonoError::UnsupportedPlatform(...)` (Phase 37 D-07).
        ///
        /// # Errors
        ///
        /// Returns `Err` if:
        /// - `/proc/self/cgroup` cannot be read
        /// - The contents indicate cgroup v1 or hybrid mode
        /// - The resolved path does not exist as a directory
        pub(crate) fn detect() -> Result<PathBuf> {
            // Phase 37 D-05 / D-07 site 5a: failure to read /proc/self/cgroup is
            // treated as a kernel-misconfig signal (no /proc, no procfs mount,
            // or v1 host without cgroup-v2 controller).
            let contents = std::fs::read_to_string("/proc/self/cgroup").map_err(|_e| {
                NonoError::UnsupportedKernelFeature {
                    feature: "cgroup_v2".into(),
                    hint: CGROUP_V2_HINT.into(),
                }
            })?;
            let delegated = Self::detect_from_str(&contents)?;
            // Verify the resolved path is an accessible directory.
            // Phase 37 D-05 / D-07 sites 5b + 5c: missing/non-directory delegated
            // cgroup path is treated as kernel-misconfig (v2 unified hierarchy
            // not mounted or delegation not granted by systemd).
            match std::fs::metadata(&delegated) {
                Ok(m) if m.is_dir() => Ok(delegated),
                Ok(_) => Err(NonoError::UnsupportedKernelFeature {
                    feature: "cgroup_v2".into(),
                    hint: CGROUP_V2_HINT.into(),
                }),
                Err(_e) => Err(NonoError::UnsupportedKernelFeature {
                    feature: "cgroup_v2".into(),
                    hint: CGROUP_V2_HINT.into(),
                }),
            }
        }

        /// Create a new cgroup session for the given session ID and resource limits.
        ///
        /// # Steps
        ///
        /// 1. Calls `detect()` to locate the delegated cgroup.
        /// 2. Enables `+memory +cpu +pids` in the parent's `cgroup.subtree_control`
        ///    (read-modify-write to avoid clobbering existing controllers).
        /// 3. Creates `<delegated>/nono-<session-id>/` — fails fast on `EEXIST`
        ///    (duplicate session ID is a bug, not a retry target).
        /// 4. Stores the path and limits for later use.
        ///
        /// # Errors
        ///
        /// - `UnsupportedKernelFeature { feature: "cgroup_v2", .. }`: cgroup v2
        ///   not available (see `detect()`; Phase 37 D-05). The path-traversal
        ///   guard inside `detect_from_str` still surfaces `UnsupportedPlatform`
        ///   per Phase 37 D-07.
        /// - `SandboxInit`: controller enablement or directory creation failed.
        pub(crate) fn new(session_id: &str, limits: &ResourceLimits) -> Result<Self> {
            let delegated = Self::detect()?;
            // Enable required controllers in the PARENT's cgroup.subtree_control.
            // Per cgroup v2 docs: controllers must be enabled in the parent cgroup
            // before child cgroups can use them.
            let subtree_control = delegated.join("cgroup.subtree_control");
            // Read existing controllers; if the file is unreadable treat as empty
            // (some delegated cgroups may not have subtree_control initially).
            let current_controllers = std::fs::read_to_string(&subtree_control).unwrap_or_default();
            // Build the write string: only add controllers not already present.
            let mut additions = String::new();
            for controller in &["memory", "cpu", "pids"] {
                if !current_controllers.contains(controller) {
                    if !additions.is_empty() {
                        additions.push(' ');
                    }
                    additions.push('+');
                    additions.push_str(controller);
                }
            }
            if !additions.is_empty() {
                std::fs::write(&subtree_control, &additions).map_err(|e| {
                    let cgroup_contents =
                        std::fs::read_to_string("/proc/self/cgroup").unwrap_or_default();
                    NonoError::SandboxInit(format!(
                        "cgroup_v2: failed to enable controllers ({additions}) in \
                         {subtree_control:?}: {e}\n\
                         /proc/self/cgroup: {cgroup_contents}"
                    ))
                })?;
            }
            // Construct the child cgroup path: <delegated>/nono-<session-id>/
            let child_name = format!("nono-{session_id}");
            let child_path = delegated.join(&child_name);
            // Fail fast on EEXIST: reusing leftover state is a security bug.
            if let Err(e) = std::fs::create_dir(&child_path) {
                if e.kind() == io::ErrorKind::AlreadyExists {
                    return Err(NonoError::SandboxInit(format!(
                        "cgroup_v2: cgroup directory {child_path:?} already exists \
                         (duplicate session ID '{session_id}' — leftover state from a \
                         previous crash?). Remove it manually: rmdir {child_path:?}"
                    )));
                }
                return Err(NonoError::SandboxInit(format!(
                    "cgroup_v2: failed to create cgroup directory {child_path:?}: {e}"
                )));
            }
            Ok(Self {
                path: child_path,
                limits: limits.clone(),
            })
        }

        /// Apply resource limits to the cgroup pseudo-files.
        ///
        /// # Limit-to-file mapping
        ///
        /// | ResourceLimits field | Kernel file   | Format                     |
        /// |----------------------|---------------|----------------------------|
        /// | `memory_bytes`       | `memory.max`  | decimal bytes + newline    |
        /// | `cpu_percent`        | `cpu.max`     | `<quota> <period>\n`       |
        /// | `max_processes`      | `pids.max`    | decimal count + newline    |
        /// | `timeout`            | (not here)    | Task 5 watchdog handles it |
        ///
        /// # cpu.max format
        ///
        /// `<quota> <period>` where period = 100000 µs (100ms) and quota = percent * period / 100.
        /// Example: `--cpu-percent 50` → `"50000 100000\n"`.
        ///
        /// # Errors
        ///
        /// Returns `Err(NonoError::SandboxInit(...))` naming the failing limit and the kernel error.
        pub(crate) fn apply_limits(&self) -> Result<()> {
            if let Some(bytes) = self.limits.memory_bytes {
                let content = format!("{bytes}\n");
                std::fs::write(self.path.join("memory.max"), &content).map_err(|e| {
                    NonoError::SandboxInit(format!(
                        "cgroup_v2: failed to write memory.max ({bytes} bytes) to {:?}: {e}",
                        self.path
                    ))
                })?;
            }
            if let Some(percent) = self.limits.cpu_percent {
                const PERIOD: u64 = 100_000; // 100ms in µs
                let quota = (percent as u64)
                    .checked_mul(PERIOD)
                    .map(|q| q / 100)
                    .ok_or_else(|| {
                        NonoError::SandboxInit(format!(
                            "cgroup_v2: cpu_percent {percent} * {PERIOD} overflows u64"
                        ))
                    })?;
                let content = format!("{quota} {PERIOD}\n");
                std::fs::write(self.path.join("cpu.max"), &content).map_err(|e| {
                    NonoError::SandboxInit(format!(
                        "cgroup_v2: failed to write cpu.max ({content:?}) to {:?}: {e}",
                        self.path
                    ))
                })?;
            }
            if let Some(n) = self.limits.max_processes {
                let content = format!("{n}\n");
                std::fs::write(self.path.join("pids.max"), &content).map_err(|e| {
                    NonoError::SandboxInit(format!(
                        "cgroup_v2: failed to write pids.max ({n}) to {:?}: {e}",
                        self.path
                    ))
                })?;
            }
            Ok(())
        }

        /// Install a `pre_exec` hook on `cmd` that places the child PID in this cgroup.
        ///
        /// The hook runs in the forked child, post-fork pre-exec (before `execve`),
        /// writing the child's own PID to `<self.path>/cgroup.procs`.
        ///
        /// # Race window
        ///
        /// Between `fork()` returning in the parent and this `pre_exec` hook running
        /// in the child, the child is a Rust runtime stub with NO user code running —
        /// kernel scheduler latency only. The parent has ALREADY called `apply_limits`
        /// BEFORE fork, so the cgroup is fully configured when the child enters it.
        ///
        /// # SAFETY
        ///
        /// The closure passed to `pre_exec` runs in the forked child in a
        /// async-signal-unsafe context (memory model: single-threaded, but
        /// allocator may be in an inconsistent state from the parent's state at
        /// fork time). Therefore:
        ///
        /// - Only raw libc syscalls are used: `libc::getpid`, `libc::open`,
        ///   `libc::write`, `libc::close`. These are all async-signal-safe.
        /// - PID is formatted into a stack-allocated `[u8; 20]` buffer (no
        ///   `format!` macro, no heap allocation).
        /// - The cgroup.procs path is pre-computed into a `Vec<u8>` in the parent
        ///   (before fork, where allocation is safe) and moved into the closure
        ///   as an owned value.
        pub(crate) fn install_pre_exec(&self, cmd: &mut std::process::Command) {
            use std::os::unix::process::CommandExt;
            // Build the cgroup.procs path as bytes in the parent (before fork, allocation OK).
            let procs_path = self.procs_path_nul();

            // SAFETY: This closure runs in the forked child, post-fork pre-exec.
            // `place_self_in_cgroup_raw` uses only async-signal-safe libc calls
            // (getpid, open, write, close). No Rust allocator, no Mutex.
            // The procs_path Vec is moved in by value (heap allocation happened
            // in the parent before fork).
            //
            // Race window: between fork() returning in the parent and this pre_exec
            // running in the child, the child is a Rust runtime stub with no user
            // code. The parent MUST call apply_limits() before fork so the cgroup
            // is fully configured.
            unsafe {
                cmd.pre_exec(move || -> std::io::Result<()> {
                    CgroupSession::place_self_in_cgroup_raw(&procs_path)
                });
            }
        }

        /// Place the calling process (child after fork, before execve) in this cgroup.
        ///
        /// This is the async-signal-safe equivalent of `install_pre_exec` for use in
        /// the supervised execution path where raw `fork()` + `execve()` is used
        /// instead of `std::process::Command`. Must be called in the forked child,
        /// after `fork()` returns but before `execve()`.
        ///
        /// # SAFETY
        ///
        /// Called in the forked child, post-fork pre-exec. Uses only raw libc calls
        /// (async-signal-safe). No Rust allocator, no Mutex.
        ///
        /// Returns `Ok(())` on success, `Err(io::Error)` on failure. The caller
        /// in the child branch should convert this to a libc write + `_exit(126)`.
        pub(crate) fn place_self_in_cgroup_raw(procs_path_nul: &[u8]) -> std::io::Result<()> {
            // SAFETY: we are in the forked child, post-fork pre-exec.
            // getpid, open, write, close are all async-signal-safe per POSIX.
            unsafe {
                use nix::libc;
                let pid = libc::getpid();
                // Format PID + '\n' into a stack buffer (no allocation).
                let mut buf = [0u8; 21];
                buf[20] = b'\n';
                let mut n = pid as u64;
                let mut idx = 20usize;
                if n == 0 {
                    idx -= 1;
                    buf[idx] = b'0';
                } else {
                    while n > 0 {
                        idx -= 1;
                        buf[idx] = b'0' + (n % 10) as u8;
                        n /= 10;
                    }
                }
                let pid_bytes = &buf[idx..];
                let fd = libc::open(
                    procs_path_nul.as_ptr().cast::<libc::c_char>(),
                    libc::O_WRONLY | libc::O_CLOEXEC,
                );
                if fd < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                let written = libc::write(
                    fd,
                    pid_bytes.as_ptr().cast::<libc::c_void>(),
                    pid_bytes.len(),
                );
                libc::close(fd);
                if written < 0 {
                    return Err(std::io::Error::last_os_error());
                }
            }
            Ok(())
        }

        /// Build the null-terminated cgroup.procs path bytes for use in `place_self_in_cgroup_raw`.
        ///
        /// Returns a `Vec<u8>` with a trailing `\0` byte, suitable for passing to
        /// `libc::open`. This must be pre-computed in the PARENT before fork (where
        /// Rust allocation is safe).
        pub(crate) fn procs_path_nul(&self) -> Vec<u8> {
            use std::os::unix::ffi::OsStrExt;
            let mut v: Vec<u8> = self.path.as_os_str().as_bytes().to_vec();
            v.extend_from_slice(b"/cgroup.procs\0");
            v
        }

        /// Atomically kill all processes in this cgroup tree by writing `1\n` to
        /// `<self.path>/cgroup.kill`.
        ///
        /// The kernel delivers SIGKILL to every process in the cgroup and all
        /// descendant cgroups simultaneously. This is the correct mechanism for
        /// timeout enforcement (REQ-RESL-NIX-02) because it avoids any race window
        /// between identifying child PIDs and sending signals.
        ///
        /// # Errors
        ///
        /// Returns `Err(NonoError::SandboxInit(...))` if the write fails. On a
        /// session that has already been cleaned up, this will fail with ENOENT —
        /// callers should treat that as a no-op (the cgroup is already gone).
        #[cfg(test)]
        pub(crate) fn kill_all(&self) -> Result<()> {
            let kill_path = self.path.join("cgroup.kill");
            std::fs::write(&kill_path, "1\n").map_err(|e| {
                NonoError::SandboxInit(format!("cgroup_v2: failed to write to {kill_path:?}: {e}"))
            })
        }
    }

    impl Drop for CgroupSession {
        fn drop(&mut self) {
            // Check for surviving processes (should be empty after cgroup.kill).
            let procs_path = self.path.join("cgroup.procs");
            if let Ok(contents) = std::fs::read_to_string(&procs_path) {
                let surviving = contents.trim();
                if !surviving.is_empty() {
                    warn!(
                        "cgroup_v2: Drop: {} still has processes: [{}] — \
                         supervisor bug (cgroup.kill should have cleared them)",
                        self.path.display(),
                        surviving.lines().collect::<Vec<_>>().join(", ")
                    );
                }
            }
            // Remove the cgroup directory. Errors are logged but not propagated
            // (Drop cannot return Result).
            if let Err(e) = std::fs::remove_dir(&self.path) {
                warn!(
                    "cgroup_v2: Drop: failed to remove cgroup directory {:?}: {e}",
                    self.path
                );
            }
        }
    }

    #[cfg(all(test, target_os = "linux"))]
    #[allow(clippy::unwrap_used)]
    mod tests {
        use super::*;

        // ── detect_from_str unit tests ───────────────────────────────────────────

        #[test]
        fn detect_from_str_valid_cgroup_v2() {
            let contents =
                "0::/user.slice/user-1000.slice/user@1000.service/app.slice/app-foo.scope\n";
            let path = CgroupSession::detect_from_str(contents).unwrap();
            assert_eq!(
                path,
                std::path::PathBuf::from(
                    "/sys/fs/cgroup/user.slice/user-1000.slice/\
                     user@1000.service/app.slice/app-foo.scope"
                )
            );
        }

        #[test]
        fn detect_from_str_cgroup_v1_rejected() {
            // Phase 37 D-05 / D-07: missing `0::` prefix on a v1 host now
            // returns the typed UnsupportedKernelFeature variant.
            let contents = "1:cpu:/foo\n";
            let err = CgroupSession::detect_from_str(contents).unwrap_err();
            assert!(
                matches!(err, NonoError::UnsupportedKernelFeature { .. }),
                "expected UnsupportedKernelFeature, got: {err:?}"
            );
        }

        #[test]
        fn detect_from_str_hybrid_rejected() {
            // Phase 37 D-05 / D-07: hybrid (multi-line) content now returns
            // the typed UnsupportedKernelFeature variant.
            let contents = "0::/user.slice/foo\n1:cpu:/foo\n";
            let err = CgroupSession::detect_from_str(contents).unwrap_err();
            assert!(
                matches!(err, NonoError::UnsupportedKernelFeature { .. }),
                "expected UnsupportedKernelFeature, got: {err:?}"
            );
        }

        #[test]
        fn detect_from_str_empty_rejected() {
            // Phase 37 D-05 / D-07: empty /proc/self/cgroup now returns the
            // typed UnsupportedKernelFeature variant.
            let err = CgroupSession::detect_from_str("").unwrap_err();
            assert!(
                matches!(err, NonoError::UnsupportedKernelFeature { .. }),
                "expected UnsupportedKernelFeature, got: {err:?}"
            );
        }

        // ── WR-03 traversal-guard regression tests ──────────────────────────────
        //
        // These tests defend the fix for code-review finding WR-03: a malicious
        // /proc/self/cgroup entry containing `..` components could redirect the
        // path-construction in `detect_from_str` outside `/sys/fs/cgroup`. The
        // production fix uses `Path::starts_with("/sys/fs/cgroup")` (component-
        // level comparison, NOT string `starts_with`) per CLAUDE.md § Path Handling.

        #[test]
        fn cgroup_path_rejects_parent_dir_traversal() {
            // Attacker-controlled /proc/self/cgroup with .. to escape /sys/fs/cgroup.
            let err = CgroupSession::detect_from_str("0::/../../etc")
                .expect_err("must reject path traversal");
            match err {
                NonoError::UnsupportedPlatform(msg) => {
                    assert!(
                        msg.contains("path traversal") || msg.contains("escapes"),
                        "error message must mention traversal, got: {msg}"
                    );
                }
                other => panic!("expected UnsupportedPlatform, got: {other:?}"),
            }
        }

        #[test]
        fn cgroup_path_rejects_encoded_traversal() {
            // Variant: leading ../ after trim_start_matches strips the slash.
            let err = CgroupSession::detect_from_str("0::/../../../proc/self")
                .expect_err("must reject path traversal with leading slash");
            assert!(matches!(err, NonoError::UnsupportedPlatform(_)));
        }

        #[test]
        fn cgroup_path_accepts_normal_path() {
            // Normal systemd-delegated cgroup path must still construct successfully.
            // detect_from_str does NOT check filesystem existence — that is detect()'s job.
            let path =
                CgroupSession::detect_from_str("0::/user.slice/user-1000.slice/session-1.scope")
                    .expect("normal cgroup path must be accepted");
            assert!(
                path.starts_with("/sys/fs/cgroup"),
                "path must be under /sys/fs/cgroup, got: {path:?}"
            );
        }

        /// Helper: attempt to create a real cgroup session. Returns None and
        /// prints a skip message if cgroup v2 delegation is not available.
        fn try_cgroup_session(session_id: &str) -> Option<CgroupSession> {
            let limits = ResourceLimits {
                memory_bytes: Some(256 * 1024 * 1024),
                cpu_percent: Some(50),
                max_processes: Some(10),
                timeout: None,
            };
            match CgroupSession::new(session_id, &limits) {
                Ok(s) => Some(s),
                Err(e) => {
                    eprintln!("skipping: no cgroup v2 delegation ({e})");
                    None
                }
            }
        }

        #[test]
        fn cgroup_session_lifecycle() {
            let Some(session) = try_cgroup_session("test-lifecycle-001") else {
                return;
            };
            let path = session.path.clone();
            assert!(path.is_dir(), "cgroup directory must exist after creation");
            drop(session);
            assert!(
                !path.exists(),
                "cgroup directory must be removed after Drop"
            );
        }

        #[test]
        fn cgroup_session_apply_limits() -> std::result::Result<(), Box<dyn std::error::Error>> {
            let Some(session) = try_cgroup_session("test-apply-001") else {
                return Ok(());
            };
            session.apply_limits()?;
            let memory_max = std::fs::read_to_string(session.path.join("memory.max"))?;
            assert_eq!(
                memory_max.trim(),
                "268435456",
                "memory.max should be 256*1024*1024 bytes"
            );
            let cpu_max = std::fs::read_to_string(session.path.join("cpu.max"))?;
            assert_eq!(
                cpu_max.trim(),
                "50000 100000",
                "cpu.max should be quota=50000 period=100000"
            );
            let pids_max = std::fs::read_to_string(session.path.join("pids.max"))?;
            assert_eq!(pids_max.trim(), "10", "pids.max should be 10");
            Ok(())
        }

        #[test]
        fn cgroup_session_pre_exec_places_pid(
        ) -> std::result::Result<(), Box<dyn std::error::Error>> {
            let Some(session) = try_cgroup_session("test-pre-exec-001") else {
                return Ok(());
            };
            session.apply_limits()?;
            let mut cmd = std::process::Command::new("sleep");
            cmd.arg("5");
            session.install_pre_exec(&mut cmd);
            let mut child = cmd.spawn()?;
            let child_pid = child.id();
            // Poll cgroup.procs for up to 500ms for the PID to appear.
            let procs_path = session.path.join("cgroup.procs");
            let found = (0..50).any(|_| {
                std::thread::sleep(std::time::Duration::from_millis(10));
                std::fs::read_to_string(&procs_path)
                    .map(|c| c.lines().any(|l| l.trim() == child_pid.to_string()))
                    .unwrap_or(false)
            });
            // Kill the child and reap regardless of assertion result —
            // closes clippy::zombie_processes by waiting on the Child handle.
            let _ = session.kill_all();
            let _ = child.kill();
            let _ = child.wait();
            assert!(
                found,
                "child PID {child_pid} should appear in cgroup.procs within 500ms"
            );
            Ok(())
        }

        #[test]
        fn cgroup_kill_terminates_grandchildren(
        ) -> std::result::Result<(), Box<dyn std::error::Error>> {
            let Some(session) = try_cgroup_session("test-kill-001") else {
                return Ok(());
            };
            session.apply_limits()?;
            let mut cmd = std::process::Command::new("bash");
            cmd.args(["-c", "for i in 1 2 3; do sleep 60 & done; wait"]);
            session.install_pre_exec(&mut cmd);
            let mut child = cmd.spawn()?;
            // Give bash time to fork the sleep children.
            std::thread::sleep(std::time::Duration::from_millis(200));
            session.kill_all()?;
            let result = child.wait()?;
            assert!(
                !result.success(),
                "bash should have been killed (non-zero exit)"
            );
            Ok(())
        }
    }

    /// Phase 37 D-05 / D-07 swap tests: 4-of-5 cgroup-v2 detection sites now
    /// emit `NonoError::UnsupportedKernelFeature` with the LOCKED
    /// `cgroup_no_v1=all` boot-flag hint. Site 4 (path-traversal guard)
    /// INTENTIONALLY remains `UnsupportedPlatform` per D-07 (kernel is fine;
    /// /proc content is malformed — boot flag would mislead the user).
    #[cfg(all(test, target_os = "linux"))]
    #[allow(clippy::unwrap_used)]
    mod unsupported_kernel_feature_swap_tests {
        use super::*;

        const LOCKED_HINT_SUBSTR: &str = "cgroup_no_v1=all";

        #[test]
        fn detect_from_str_empty_returns_unsupported_kernel_feature() {
            let err = CgroupSession::detect_from_str("").unwrap_err();
            match err {
                NonoError::UnsupportedKernelFeature { feature, hint } => {
                    assert_eq!(feature, "cgroup_v2");
                    assert!(
                        hint.contains(LOCKED_HINT_SUBSTR),
                        "hint must contain LOCKED substring; got: {hint}"
                    );
                }
                other => panic!("expected UnsupportedKernelFeature; got {other:?}"),
            }
        }

        #[test]
        fn detect_from_str_v1_multiline_returns_unsupported_kernel_feature() {
            let err = CgroupSession::detect_from_str("11:cpu:/\n10:memory:/\n").unwrap_err();
            assert!(matches!(err, NonoError::UnsupportedKernelFeature { .. }));
        }

        #[test]
        fn detect_from_str_missing_zero_prefix_returns_unsupported_kernel_feature() {
            let err = CgroupSession::detect_from_str("1::/some/path").unwrap_err();
            assert!(matches!(err, NonoError::UnsupportedKernelFeature { .. }));
        }

        #[test]
        fn detect_from_str_path_traversal_returns_unsupported_platform_not_kernel_feature() {
            // Phase 37 D-07: site 4 INTENTIONALLY kept as UnsupportedPlatform.
            // The kernel is fine; /proc/self/cgroup content is malformed
            // (or malicious), so the cgroup_no_v1=all hint would mislead.
            let err = CgroupSession::detect_from_str("0::/../../etc").unwrap_err();
            assert!(
                matches!(err, NonoError::UnsupportedPlatform(_)),
                "site 4 (path-traversal guard) must remain UnsupportedPlatform per D-07; got {err:?}"
            );
        }
    }
}
