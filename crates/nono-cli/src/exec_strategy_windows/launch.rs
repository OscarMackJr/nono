use super::*;
use std::os::windows::ffi::OsStringExt;

// Phase 17: Anonymous-pipe stdio for the Windows detached path.
// These imports are NOT in the parent module (mod.rs) by default — they live
// only in launch.rs because they are exclusively used by the new
// DetachedStdioPipes struct + spawn_windows_child wiring.
use windows_sys::Win32::Foundation::{
    LocalFree, SetHandleInformation, BOOL, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
use windows_sys::Win32::System::Pipes::CreatePipe;
use windows_sys::Win32::System::Threading::STARTF_USESTDHANDLES;
// Phase 118 Plan 07 (RCPT-01/D-05): pid is a bare integer identity field on
// `nono::EnforcementReceipt` — sourced from the SUPERVISOR's own already-open
// process handle via `GetProcessId`, never from anything read out of the
// child process's memory/argv/environment (D-19).
use windows_sys::Win32::System::Threading::GetProcessId;

// Phase 117 D-21 (CINT-02): the startup self-attestation gate this file
// wires in at `spawn_windows_child`'s suspended-child window (Plan 10).
use super::attestation;
use super::layer_registry;
use crate::agent_session_files::SessionDir;

// Phase 31 D-06: `OwnedHandle` and its `raw()` / `Drop` impls were lifted into
// the `nono` crate (`nono::OwnedHandle`); both `nono-cli` and
// `nono-shell-broker` consume the same RAII wrapper. The local impls were
// removed (orphan-rule incompatible after the lift); see the
// `pub(crate) use nono::OwnedHandle;` re-export in
// `crates/nono-cli/src/exec_strategy_windows/mod.rs`.

/// Upper bound on how long [`ProcessContainment`]'s `Drop` waits for a
/// terminated job to report zero active processes before it gives up and
/// keeps the record hold open until supervisor exit (fail closed: a job that
/// does not empty must never release the records).
pub(crate) const JOB_DRAIN_BOUND: Duration = Duration::from_secs(5);

/// Poll interval while draining a job.
const JOB_DRAIN_POLL: Duration = Duration::from_millis(10);

/// The three Job Object operations the drain needs, injectable so the order
/// (terminate, drain, close, release) is testable without a process.
pub(crate) trait JobOps {
    /// `TerminateJobObject`; `true` on success.
    fn terminate(&self, job: HANDLE) -> bool;
    /// `ActiveProcesses` of the job, `None` when it cannot be queried.
    fn active_processes(&self, job: HANDLE) -> Option<u32>;
    /// `CloseHandle(job)`.
    fn close(&self, job: HANDLE);
}

/// Production [`JobOps`] over the Win32 calls.
pub(crate) struct Win32JobOps;

impl JobOps for Win32JobOps {
    fn terminate(&self, job: HANDLE) -> bool {
        let ok = unsafe {
            // SAFETY: `job` is a live Job Object handle with
            // JOB_OBJECT_TERMINATE access, owned by the caller for this call.
            TerminateJobObject(job, 1)
        };
        ok != 0
    }

    fn active_processes(&self, job: HANDLE) -> Option<u32> {
        let mut info: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION = unsafe {
            // SAFETY: plain FFI struct of integers; all-zero is valid.
            std::mem::zeroed()
        };
        let ok = unsafe {
            // SAFETY: `info` is writable memory of exactly the struct type
            // `JobObjectBasicAccountingInformation` returns; `job` is a live
            // handle with JOB_OBJECT_QUERY access.
            QueryInformationJobObject(
                job,
                JobObjectBasicAccountingInformation,
                &mut info as *mut _ as *mut _,
                size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            None
        } else {
            Some(info.ActiveProcesses)
        }
    }

    fn close(&self, job: HANDLE) {
        unsafe {
            // SAFETY: `job` is a handle owned by the caller, closed exactly
            // once by it.
            CloseHandle(job);
        }
    }
}

/// Terminate the job and wait, up to `bound`, for it to report zero active
/// processes. `true` only when the job is observed empty (a failed query
/// counts as not empty: fail closed).
pub(crate) fn drain_job(job: HANDLE, bound: Duration, ops: &impl JobOps) -> bool {
    // A failed terminate is not an early exit: the processes may still be
    // gone by the poll, and an empty job is the only thing that matters.
    let _ = ops.terminate(job);
    let deadline = std::time::Instant::now() + bound;
    loop {
        if ops.active_processes(job) == Some(0) {
            return true;
        }
        if std::time::Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(JOB_DRAIN_POLL);
    }
}

/// Fixed `nono_security` text when a session job did not empty within
/// [`JOB_DRAIN_BOUND`] (plan 126.1-67: generalised from the agent-only text,
/// since a non-agent session holding its chain file drains too).
const JOB_DRAIN_TIMEOUT_WARNING: &str = "the session job did not empty within the drain bound; \
     held session files stay held until supervisor exit";

/// R2-B-CR-02 / R3-B-WR-03: terminate the job, wait for it to empty, close
/// our handle, and only then release the session-lifetime guards: `hold`
/// first, then `sink` (the receipt-sink DENY ACE revoke). When the job does
/// not empty within `bound` BOTH guards are deliberately leaked
/// (`mem::forget`) so the record handles and the sink DENY ACE stay in place
/// until the supervisor exits (fail closed), and a `nono_security` warning is
/// emitted.
///
/// The terminate issued first is what ends the processes. Closing `job` is
/// NOT guaranteed to be the last close of the job object: the revoke context
/// keeps a duplicate handle (`agent_session::attach_job`) so the console
/// handler can terminate and drain lock-free, so `KILL_ON_JOB_CLOSE` only
/// fires once both handles are closed. The duplicate is deliberately not
/// closed early: the console handler reads it without a lock, and an early
/// close would reopen the closed/reused-handle race that
/// `agent_hold_job_job_handle_owned` guards.
pub(crate) fn drain_job_then_release<H, G>(
    job: HANDLE,
    hold: Option<H>,
    sink: Option<G>,
    bound: Duration,
    ops: &impl JobOps,
) {
    let emptied = drain_job(job, bound, ops);
    ops.close(job);
    if emptied {
        // Order matters: the records are released before the sink ACE.
        drop(hold);
        drop(sink);
    } else {
        tracing::warn!(
            target: "nono_security",
            "{JOB_DRAIN_TIMEOUT_WARNING}"
        );
        std::mem::forget(hold);
        std::mem::forget(sink);
    }
}

impl ProcessContainment {
    /// Wrap a freshly created job handle (no record hold).
    pub(crate) fn new(job: HANDLE) -> Self {
        Self {
            job,
            record_hold: std::sync::Mutex::new(None),
            sink_sid_guard: std::sync::Mutex::new(None),
            chain_hold: std::sync::Mutex::new(None),
        }
    }

    /// Plan 126.1-52 addendum: hand the session's chain-file hold to the
    /// containment (called by `finish_spawned_child` after the gate wrote the
    /// chain record and before resume).
    pub(crate) fn attach_chain_hold(&self, hold: ChainFileHold) {
        *self
            .chain_hold
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(hold);
    }

    /// R3-B-WR-03: hand the receipt-sink `SinkSidGuard` to the containment so
    /// the sink DENY ACE for the session SID is revoked only after the job is
    /// empty (every process carrying the session token is gone), never when
    /// the main child alone is dropped.
    pub(crate) fn attach_sink_sid_guard(&self, guard: crate::receipt_sink::SinkSidGuard) {
        *self
            .sink_sid_guard
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(guard);
    }

    /// Hand the agent session's record hold to the containment. Called by
    /// `spawn_windows_child` BEFORE the child is resumed, so there is no
    /// instant at which a running job has no owner for the hold.
    pub(crate) fn attach_record_hold(&self, hold: crate::agent_session_files::RecordHold) {
        *self
            .record_hold
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(hold);
    }

    /// Take the hold back (the pre-resume refusal path releases it before the
    /// corrective reconcile deletes and rewrites the records).
    pub(crate) fn take_record_hold(&self) -> Option<crate::agent_session_files::RecordHold> {
        self.record_hold
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
    }
}

/// What `ProcessContainment::drop` does with the job and the guards: with
/// `drain`, terminate, drain (bounded), close, then release (hold, then the
/// sink tail), or leak both on a drain timeout; without it, exactly the
/// historical close-only behaviour followed by the sink tail drop.
///
/// Plan 126.1-67 (R5-C-IN-10, R5-B-IN-02) and plan 126.1-76 (R6-C-IN-01):
/// the caller ([`release_session_guards`]) drains whenever a record hold, a
/// chain-file hold OR a sink guard is present, so a session's held files and
/// its sink DENY ACE are released only once nothing in its job can still use
/// them (a grandchild alive after `KILL_ON_JOB_CLOSE` starts can no longer
/// delete the chain file, or write the sink after its DENY ACE is revoked,
/// in that window). A session with none of the three keeps the close-only
/// release.
pub(crate) fn release_containment<H, G>(
    job: HANDLE,
    hold: Option<H>,
    sink: Option<G>,
    drain: bool,
    bound: Duration,
    ops: &impl JobOps,
) {
    if drain {
        drain_job_then_release(job, hold, sink, bound, ops);
    } else {
        ops.close(job);
        drop(sink);
    }
}

impl Drop for ProcessContainment {
    fn drop(&mut self) {
        let hold = self
            .record_hold
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        let sink = self
            .sink_sid_guard
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        let chain = self
            .chain_hold
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if self.job.is_null() {
            // No job was ever created: nothing can still be running under it.
            drop(hold);
            drop(sink);
            drop(chain);
            return;
        }
        // `self.job` was returned by CreateJobObjectW and is owned by this
        // struct; `release_containment` closes it exactly once.
        release_session_guards(self.job, hold, sink, chain, JOB_DRAIN_BOUND, &Win32JobOps);
    }
}

/// The guard release of `ProcessContainment::drop`, generic over the guards
/// and the [`JobOps`] so the tests drive the decision with fakes.
///
/// Plan 126.1-52 addendum: the chain-file hold travels with the sink guard
/// (same release point, same leak on a drain timeout); the tuple drops the
/// sink guard first, then the chain hold. Plan 126.1-67 (R5-C-IN-10,
/// R5-B-IN-02): a chain hold drains the job first, as a record hold does,
/// for non-agent sessions too. Plan 126.1-76 (R6-C-IN-01): so does a sink
/// guard alone. The three cases that drain:
/// - a record hold (agent sessions);
/// - a chain hold (every session whose gate wrote and held its chain file);
/// - a sink guard (its revoke must not run while a job process is alive,
///   also when no chain record was written or held, a D-04 degrade).
pub(crate) fn release_session_guards<H, G, C>(
    job: HANDLE,
    hold: Option<H>,
    sink: Option<G>,
    chain: Option<C>,
    bound: Duration,
    ops: &impl JobOps,
) {
    let drain = hold.is_some() || chain.is_some() || sink.is_some();
    let tail = (sink.is_some() || chain.is_some()).then_some((sink, chain));
    release_containment(job, hold, tail, drain, bound, ops);
}

/// Phase 126.1 plan 29: give the agent session's revoke guard a duplicated
/// job handle so the console handler and the panic hook can terminate and
/// drain the job before they revoke. A no-op for non-agent sessions.
pub(super) fn register_agent_job(
    config: &ExecConfig<'_>,
    containment: &ProcessContainment,
) -> Result<()> {
    match config.agent_session.as_ref() {
        Some(ctx) => super::agent_session::attach_job(ctx.key_id, containment.job),
        None => Ok(()),
    }
}

/// RAII guard that calls `LocalFree` on the security descriptor returned by
/// `ConvertStringSecurityDescriptorToSecurityDescriptorW`. This mirrors the
/// `OwnedSecurityDescriptor` pattern in `crates/nono/src/sandbox/windows.rs`.
///
/// The guard must outlive every Win32 call that reads `lpSecurityDescriptor`
/// (i.e., it must be declared BEFORE the `SECURITY_ATTRIBUTES` that references
/// it and dropped AFTER `CreateJobObjectW` returns).
struct OwnedJobSD(PSECURITY_DESCRIPTOR);

impl Drop for OwnedJobSD {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                // SAFETY: `self.0` was returned by
                // `ConvertStringSecurityDescriptorToSecurityDescriptorW` which
                // allocates via `LocalAlloc`; `LocalFree` is the paired
                // deallocation function.
                LocalFree(self.0.cast());
            }
        }
    }
}

/// Build a `SECURITY_ATTRIBUTES` backed by an SDDL-specified DACL for use as
/// the security descriptor of a job object created by `CreateJobObjectW`.
///
/// DACL semantics (D-03):
/// - `D:P` — protected DACL, no inheritance from parent container.
/// - `(A;;0x1F001F;;;OW)` — ALLOW `JOB_OBJECT_ALL_ACCESS` to the Object Owner
///   (the launching process is the job owner).
/// - `(D;;0x1F001F;;;LW)` — DENY `JOB_OBJECT_ALL_ACCESS` to the Low Integrity
///   label (belt-and-suspenders on top of MIC's Low→Medium write-up block).
/// - Optional per-agent package-SID deny ACE: when `package_sid` is `Some`,
///   appends `(D;;0x1F001F;;;<package_sid>)` so the agent's own AppContainer
///   SID cannot open or modify its job object.
///
/// Returns `(OwnedJobSD, SECURITY_ATTRIBUTES)`. The caller MUST keep the
/// `OwnedJobSD` alive until after `CreateJobObjectW` returns so that
/// `lpSecurityDescriptor` remains valid. The `SECURITY_ATTRIBUTES` borrows
/// the descriptor by raw pointer — the lifetime contract is enforced
/// structurally by declaring both in the same scope in
/// `create_process_containment`.
fn build_job_security_attributes(
    package_sid: Option<&str>,
) -> Result<(OwnedJobSD, SECURITY_ATTRIBUTES)> {
    let sddl = match package_sid {
        None => "D:P(A;;0x1F001F;;;OW)(D;;0x1F001F;;;LW)".to_string(),
        Some(sid) => format!("D:P(A;;0x1F001F;;;OW)(D;;0x1F001F;;;LW)(D;;0x1F001F;;;{sid})"),
    };

    let wide_sddl: Vec<u16> = sddl.encode_utf16().chain(std::iter::once(0)).collect();

    let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
    let ok = unsafe {
        // SAFETY: `wide_sddl` is a valid nul-terminated UTF-16 string. The
        // output pointer `sd` is a valid out-parameter. `SDDL_REVISION_1` is
        // the only documented revision. `null_mut()` for the optional
        // `pnSecurityDescriptorSize` is explicitly permitted by the Win32 docs.
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            wide_sddl.as_ptr(),
            SDDL_REVISION_1,
            &mut sd,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        return Err(NonoError::SandboxInit(format!(
            "ConvertStringSecurityDescriptorToSecurityDescriptorW for job ACL failed (GLE={})",
            unsafe { GetLastError() }
        )));
    }

    let guard = OwnedJobSD(sd);
    let sa = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: sd,
        bInheritHandle: 0,
    };
    Ok((guard, sa))
}

/// Phase 17: Anonymous-pipe stdio for the Windows detached path (ATCH-01).
///
/// Holds three pairs of anonymous pipe handles (stdin, stdout, stderr).
/// At spawn time:
///   - The CHILD-end handles (`stdin_read`, `stdout_write`, `stderr_write`) are
///     bound to `STARTUPINFOW.hStd*` and inherited by the child via
///     `CreateProcessW(.., bInheritHandles=TRUE, ..)`.
///   - The PARENT-end handles (`stdout_read`, `stderr_read`, `stdin_write`) are
///     flipped non-inheritable via `SetHandleInformation(HANDLE_FLAG_INHERIT, 0)`
///     so the child does NOT receive duplicates of them.
///   - After `CreateProcessW` returns successfully, the supervisor calls
///     `close_child_ends()` to release its copy of the child-end handles. The
///     child still holds its own duplicates (inherited at spawn).
///
/// Lifetime: parent-end handles must outlive the bridge threads in
/// `start_logging` / `start_data_pipe_server`. Owned by `WindowsSupervisorRuntime`
/// for the duration of the child process. `Drop` closes every handle exactly once,
/// guarded by `INVALID_HANDLE_VALUE` / null checks so post-`close_child_ends`
/// fields are not double-closed.
///
/// See `.planning/phases/17-attach-streaming/17-RESEARCH.md` Code Example 1
/// and 17-PATTERNS.md § DetachedStdioPipes for the full mechanical contract.
#[derive(Debug)]
pub(super) struct DetachedStdioPipes {
    /// Parent end — supervisor reads child stdout from this.
    pub stdout_read: HANDLE,
    /// Parent end — supervisor reads child stderr from this.
    pub stderr_read: HANDLE,
    /// Parent end — supervisor writes child stdin to this.
    pub stdin_write: HANDLE,
    /// Child end — set in STARTUPINFOW.hStdInput; closed by supervisor after CreateProcess.
    pub stdin_read: HANDLE,
    /// Child end — set in STARTUPINFOW.hStdOutput; closed by supervisor after CreateProcess.
    pub stdout_write: HANDLE,
    /// Child end — set in STARTUPINFOW.hStdError; closed by supervisor after CreateProcess.
    pub stderr_write: HANDLE,
}

impl DetachedStdioPipes {
    pub fn create() -> Result<Self> {
        let sa = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: std::ptr::null_mut(),
            // Both ends inheritable initially; flip parent ends OFF below via
            // SetHandleInformation. This is the canonical Win32 idiom for
            // "child sees one end, parent sees the other" (RESEARCH.md A1).
            bInheritHandle: 1,
        };

        let (stdin_read, stdin_write) = create_one_pipe(&sa, "stdin")?;
        let (stdout_read, stdout_write) = create_one_pipe(&sa, "stdout").inspect_err(|_| {
            // SAFETY: stdin_read / stdin_write were returned by CreatePipe in the
            // same scope and not yet returned to caller; close on the error path
            // before propagating to avoid leaking on the failure cascade.
            unsafe {
                CloseHandle(stdin_read);
                CloseHandle(stdin_write);
            }
        })?;
        let (stderr_read, stderr_write) = create_one_pipe(&sa, "stderr").inspect_err(|_| {
            // SAFETY: same scope, same lifetime guarantees as the stdout-error
            // arm above; close all four prior handles before propagating.
            unsafe {
                CloseHandle(stdin_read);
                CloseHandle(stdin_write);
                CloseHandle(stdout_read);
                CloseHandle(stdout_write);
            }
        })?;

        // SAFETY: parent-end handles are owned by this thread and not yet
        // inherited by any child. Flipping HANDLE_FLAG_INHERIT off here ensures
        // the supervisor-side ends are NOT duplicated into the child during
        // CreateProcessW(.., bInheritHandles=TRUE, ..). Threat T-17-01.
        unsafe {
            SetHandleInformation(stdin_write, HANDLE_FLAG_INHERIT, 0);
            SetHandleInformation(stdout_read, HANDLE_FLAG_INHERIT, 0);
            SetHandleInformation(stderr_read, HANDLE_FLAG_INHERIT, 0);
        }

        Ok(Self {
            stdout_read,
            stderr_read,
            stdin_write,
            stdin_read,
            stdout_write,
            stderr_write,
        })
    }

    /// Close the child-end handles after `CreateProcess` inherits them.
    ///
    /// Must be called AFTER `CreateProcessW` returns successfully (so the child
    /// already holds its own duplicates) and BEFORE `ResumeThread` (so the child
    /// observes EOF on stdin only when the supervisor's parent-end write handle
    /// is closed later). After this call, the three child-end fields equal
    /// `INVALID_HANDLE_VALUE`; the call is idempotent.
    ///
    /// # Safety
    /// Caller must guarantee `CreateProcessW` has returned successfully and the
    /// child already holds its own duplicate of the inheritable handles.
    pub unsafe fn close_child_ends(&mut self) {
        if self.stdin_read != INVALID_HANDLE_VALUE {
            CloseHandle(self.stdin_read);
            self.stdin_read = INVALID_HANDLE_VALUE;
        }
        if self.stdout_write != INVALID_HANDLE_VALUE {
            CloseHandle(self.stdout_write);
            self.stdout_write = INVALID_HANDLE_VALUE;
        }
        if self.stderr_write != INVALID_HANDLE_VALUE {
            CloseHandle(self.stderr_write);
            self.stderr_write = INVALID_HANDLE_VALUE;
        }
    }
}

impl Drop for DetachedStdioPipes {
    fn drop(&mut self) {
        // SAFETY: every handle was returned by CreatePipe in `create()` and is
        // owned by Self. `close_child_ends` may have already zeroed three of
        // them — guarded by the INVALID / null check below. Each close happens
        // at most once across the struct's lifetime.
        unsafe {
            for h in [
                self.stdin_read,
                self.stdout_write,
                self.stderr_write,
                self.stdin_write,
                self.stdout_read,
                self.stderr_read,
            ] {
                if h != INVALID_HANDLE_VALUE && !h.is_null() {
                    CloseHandle(h);
                }
            }
        }
    }
}

fn create_one_pipe(sa: &SECURITY_ATTRIBUTES, label: &str) -> Result<(HANDLE, HANDLE)> {
    let mut read: HANDLE = INVALID_HANDLE_VALUE;
    let mut write: HANDLE = INVALID_HANDLE_VALUE;
    // SAFETY: CreatePipe writes into the two HANDLE locals (out-params) and
    // returns nonzero on success. `sa` is a valid SECURITY_ATTRIBUTES with
    // non-null nLength constructed by the caller.
    let ok = unsafe { CreatePipe(&mut read, &mut write, sa as *const _, 0) };
    if ok == 0 {
        return Err(NonoError::SandboxInit(format!(
            "CreatePipe({label}) failed: {}",
            std::io::Error::last_os_error()
        )));
    }
    Ok((read, write))
}

pub(crate) fn create_process_containment(
    session_id: Option<&str>,
    package_sid: Option<&str>,
) -> Result<ProcessContainment> {
    let name_u16 = session_id.map(|id| {
        let name = format!(r"Local\nono-session-{}", id);
        to_u16_null_terminated(&name)
    });

    // D-03: Build an explicit DACL security descriptor for the job object.
    // This grants only the launcher (object owner) all access and denies
    // the Low-IL label (+ optionally the agent's own package SID) any
    // job access. Both MIC and this explicit DACL are belt-and-suspenders:
    // MIC prevents Low-IL→Medium-IL write-up; the DACL prevents the agent
    // from even opening the job object handle to call TerminateJobObject.
    //
    // The `_sd_guard` must be declared BEFORE `sa` and must outlive the
    // `CreateJobObjectW` call. Rust drop order is reverse-of-declaration,
    // so declaring `_sd_guard` first means it lives until after `job` is set.
    let (_sd_guard, sa) = build_job_security_attributes(package_sid)?;

    let job = unsafe {
        // SAFETY: `sa` is a valid `SECURITY_ATTRIBUTES` whose
        // `lpSecurityDescriptor` points to memory owned by `_sd_guard`
        // (allocated by `ConvertStringSecurityDescriptorToSecurityDescriptorW`
        // via `LocalAlloc` and freed by `OwnedJobSD::drop` via `LocalFree`).
        // The guard is in scope until after `CreateJobObjectW` returns.
        // If session_id is provided, we create a named job object using the
        // Local\ namespace. If None, we create an unnamed job object.
        CreateJobObjectW(
            &sa,
            name_u16
                .as_ref()
                .map(|v| v.as_ptr())
                .unwrap_or(std::ptr::null()),
        )
    };
    if job.is_null() {
        return Err(NonoError::SandboxInit(format!(
            "Failed to create Windows process containment job object (name={:?}, error={})",
            session_id,
            unsafe { GetLastError() }
        )));
    }

    let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe {
        // SAFETY: JOBOBJECT_EXTENDED_LIMIT_INFORMATION is a plain Win32 FFI
        // struct. Zero-initialization is the standard baseline before setting
        // the specific fields we rely on below.
        std::mem::zeroed()
    };
    limits.BasicLimitInformation.LimitFlags =
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION;

    let ok = unsafe {
        // SAFETY: `limits` points to initialized memory of the exact struct
        // type required for JobObjectExtendedLimitInformation.
        SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            &limits as *const _ as *const _,
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
    };
    if ok == 0 {
        unsafe {
            // SAFETY: `job` is an owned handle created above.
            CloseHandle(job);
        }
        return Err(NonoError::SandboxInit(
            "Failed to configure Windows process containment job object".to_string(),
        ));
    }

    Ok(ProcessContainment::new(job))
}

/// Construct a human-readable error message for an `AssignProcessToJobObject`
/// failure, distinguishing the foreign-job collision (GLE 5 =
/// `ERROR_ACCESS_DENIED`) from generic assignment failures.
///
/// Extracted as a pure helper so it is directly unit-testable without a live
/// process handle.
pub(super) fn assign_failure_message(gle: u32) -> String {
    // ERROR_ACCESS_DENIED (5): the child is already a member of a Job Object
    // that nono did not create, and that job disallows breakaway.
    // Nested-job collision → nono cannot guarantee descendant capture / kill-group.
    if gle == 5 {
        format!(
            "Job Object assignment failed (GLE={gle}): the child is already a member of \
             a Job Object nono did not create (and that job disallows breakaway). \
             nono cannot guarantee descendant capture/kill-group for this launch and \
             refuses to continue (fail-secure)."
        )
    } else {
        format!(
            "Job Object assignment failed (GLE={gle}): AssignProcessToJobObject returned \
             a non-success code. The child process has been terminated (fail-secure)."
        )
    }
}

// D-29/D-30 (Phase 117-06): generalizes the shipped WFP force-unavailable
// seam (`exec_strategy_windows/mod.rs::WINDOWS_WFP_TEST_FORCE_READY`) to the
// Job Object containment layer for CINT-03's per-layer forced-unavailable
// tests. Compiled out of the default build entirely via
// `layer-fault-injection` — there is no runtime (env var or otherwise)
// toggle; a default release binary does not contain either the static or
// the setter symbol.
#[cfg(feature = "layer-fault-injection")]
static JOB_OBJECT_FORCE_UNAVAILABLE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Set the Job Object test-force-unavailable flag for the CINT-03 per-layer
/// forced-unavailable test harness. Only exists when built with
/// `--features layer-fault-injection`.
#[cfg(feature = "layer-fault-injection")]
pub(crate) fn force_job_object_unavailable(unavailable: bool) {
    JOB_OBJECT_FORCE_UNAVAILABLE.store(unavailable, std::sync::atomic::Ordering::Relaxed);
}

#[cfg(feature = "layer-fault-injection")]
fn job_object_force_unavailable() -> bool {
    JOB_OBJECT_FORCE_UNAVAILABLE.load(std::sync::atomic::Ordering::Relaxed)
}

pub(crate) fn apply_process_handle_to_containment(
    containment: &ProcessContainment,
    process: HANDLE,
) -> Result<()> {
    // D-30: the force-unavailable seam only exists when built with
    // `--features layer-fault-injection` — in a default build this branch
    // and the function it calls are not compiled in at all, so there is no
    // runtime toggle to read. Short-circuits before the real
    // `AssignProcessToJobObject` call — the existing
    // terminate_suspended_process + Err-propagation idiom at the call site
    // (launch.rs:2134) is unchanged; only what makes this function return
    // `Err` changes.
    #[cfg(feature = "layer-fault-injection")]
    if job_object_force_unavailable() {
        return Err(NonoError::LayerAttestationFailed {
            layer: "JobObjectContainment".into(),
            reason: "forced unavailable by test seam".into(),
        });
    }

    let ok = unsafe {
        // SAFETY: `containment.job` is a live job handle owned by the current
        // process, and `process` is a live process handle returned by
        // CreateProcessW/CreateProcessAsUserW.
        AssignProcessToJobObject(containment.job, process)
    };
    if ok == 0 {
        // SAFETY: GetLastError is a thread-local lookup with no side effects;
        // called immediately after the failed FFI call so no intervening Win32
        // API can overwrite the error code.
        let gle = unsafe { GetLastError() };
        return Err(NonoError::SandboxInit(assign_failure_message(gle)));
    }
    Ok(())
}

pub(super) fn terminate_suspended_process(process: HANDLE, reason: &str) {
    let _ = unsafe {
        // SAFETY: `process` is a live process handle that the caller owns for the
        // duration of this cleanup path. Best-effort termination preserves fail-closed behavior.
        TerminateProcess(process, 1)
    };
    tracing::debug!("terminated suspended Windows child after containment failure: {reason}");
}

/// Exit code embedded in the Job Object when the supervisor terminates the
/// tree for a `--timeout` wall-clock expiry. Equals `STATUS_TIMEOUT` /
/// `WAIT_TIMEOUT` (`0x00000102` = 258 decimal). Users see this as the
/// supervisor's exit code when the `--timeout` deadline fires.
pub(super) const STATUS_TIMEOUT_EXIT_CODE: u32 = 0x0000_0102;

/// Terminate every process in the given Job Object with the supplied exit code.
/// Used by the supervisor to honor `--timeout` (RESL-03) and potentially by any
/// future supervisor-initiated kill paths.
///
/// Returns `Err(NonoError::CommandExecution(...))` when the FFI call fails.
/// The Job Object's `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` flag (set by
/// `create_process_containment`) remains the safety-net if this FFI call
/// misfires — when `ProcessContainment` drops, the kernel still tears the
/// tree down. See `.planning/phases/16-resource-limits/16-CONTEXT.md`
/// § Failure Modes.
pub(crate) fn terminate_job_object(job: HANDLE, exit_code: u32) -> Result<()> {
    let ok = unsafe {
        // SAFETY: `job` is a live Job Object handle borrowed from
        // `ProcessContainment`. `TerminateJobObject` requires
        // JOB_OBJECT_TERMINATE access, which the handle returned by
        // `CreateJobObjectW` has by default.
        TerminateJobObject(job, exit_code)
    };
    if ok == 0 {
        return Err(NonoError::CommandExecution(std::io::Error::other(format!(
            "TerminateJobObject failed (exit_code={}, GetLastError={})",
            exit_code,
            unsafe { GetLastError() }
        ))));
    }
    Ok(())
}

pub(super) fn resume_contained_process(process: HANDLE, thread: HANDLE) -> Result<()> {
    let resume_result = unsafe {
        // SAFETY: `thread` is the live primary thread handle returned by
        // CreateProcessW/CreateProcessAsUserW. Resuming it starts execution only
        // after containment has already been attached.
        ResumeThread(thread)
    };
    if resume_result == u32::MAX {
        terminate_suspended_process(process, "ResumeThread failed");
        return Err(NonoError::SandboxInit(
            "Failed to resume Windows child process after attaching containment".to_string(),
        ));
    }
    Ok(())
}

/// Apply Phase-16 resource limits (CPU / memory / process-count) to the given
/// Job Object via `SetInformationJobObject`. Must be called AFTER
/// `apply_process_handle_to_containment` and BEFORE `resume_contained_process`
/// so the child never executes without the caps in effect.
///
/// * **CPU (RESL-01):** `JobObjectCpuRateControlInformation` with
///   `ControlFlags = JOB_OBJECT_CPU_RATE_CONTROL_ENABLE | HARD_CAP` and
///   `CpuRate = percent * 100`.
/// * **Memory (RESL-02) + max-processes (RESL-04):** Read-modify-write on
///   `JobObjectExtendedLimitInformation` so the OR-in of new flag bits
///   preserves `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE |
///   JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION` that
///   `create_process_containment` set.
///
/// RESL-03 (wall-clock timeout) is NOT applied here — it is enforced by a
/// supervisor-side timer in Plan 16-02 Task 1 via `TerminateJobObject`.
///
/// Fail-closed: any `SetInformationJobObject` or `QueryInformationJobObject`
/// failure returns `Err(NonoError::SandboxInit(...))` naming the failing limit
/// and the Win32 last-error; the caller is expected to run
/// `terminate_suspended_process` on the child.
pub(super) fn apply_resource_limits(
    containment: &ProcessContainment,
    limits: &crate::launch_runtime::ResourceLimits,
) -> Result<()> {
    if limits.is_empty() {
        return Ok(());
    }

    // CPU — separate info class from the extended-limit struct.
    if let Some(percent) = limits.cpu_percent {
        let mut info: JOBOBJECT_CPU_RATE_CONTROL_INFORMATION = unsafe {
            // SAFETY: FFI POD struct, zero-init is valid.
            std::mem::zeroed()
        };
        info.ControlFlags =
            JOB_OBJECT_CPU_RATE_CONTROL_ENABLE | JOB_OBJECT_CPU_RATE_CONTROL_HARD_CAP;
        // CpuRate field lives inside an anonymous union representing CpuRate xor MinRate/MaxRate.
        // 100% == 10000; percent * 100 is safe for u16 → u32 since 1..=100 * 100 <= 10000.
        info.Anonymous.CpuRate = u32::from(percent) * 100;
        let ok = unsafe {
            // SAFETY: `containment.job` is a live Job Object handle; `info` is a
            // fully-initialized FFI struct owned by this frame; size matches the info class.
            SetInformationJobObject(
                containment.job,
                JobObjectCpuRateControlInformation,
                std::ptr::addr_of!(info) as *const _,
                size_of::<JOBOBJECT_CPU_RATE_CONTROL_INFORMATION>() as u32,
            )
        };
        if ok == 0 {
            return Err(NonoError::SandboxInit(format!(
                "Failed to apply --cpu-percent={percent} to Windows Job Object (GetLastError={})",
                unsafe { GetLastError() }
            )));
        }
    }

    // Memory + max-processes share JobObjectExtendedLimitInformation.
    if limits.memory_bytes.is_some() || limits.max_processes.is_some() {
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe {
            // SAFETY: FFI POD struct, zero-init is valid prior to the readback.
            std::mem::zeroed()
        };
        let mut returned: u32 = 0;
        let ok = unsafe {
            // SAFETY: `containment.job` is live; `info` is writable for
            // size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() bytes; size matches info class.
            QueryInformationJobObject(
                containment.job,
                JobObjectExtendedLimitInformation,
                std::ptr::addr_of_mut!(info) as *mut _,
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                &mut returned,
            )
        };
        if ok == 0 {
            return Err(NonoError::SandboxInit(format!(
                "Failed to read current Windows Job Object extended limit info (GetLastError={})",
                unsafe { GetLastError() }
            )));
        }

        if let Some(mem) = limits.memory_bytes {
            info.BasicLimitInformation.LimitFlags |= JOB_OBJECT_LIMIT_JOB_MEMORY;
            info.JobMemoryLimit = mem as usize;
        }
        if let Some(procs) = limits.max_processes {
            info.BasicLimitInformation.LimitFlags |= JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
            info.BasicLimitInformation.ActiveProcessLimit = procs;
        }

        let ok = unsafe {
            // SAFETY: `info` was populated by Query above and mutated in place; size matches.
            SetInformationJobObject(
                containment.job,
                JobObjectExtendedLimitInformation,
                std::ptr::addr_of!(info) as *const _,
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        if ok == 0 {
            let which = match (
                limits.memory_bytes.is_some(),
                limits.max_processes.is_some(),
            ) {
                (true, true) => "--memory + --max-processes",
                (true, false) => "--memory",
                (false, true) => "--max-processes",
                (false, false) => "(none)",
            };
            return Err(NonoError::SandboxInit(format!(
                "Failed to apply {which} to Windows Job Object (GetLastError={})",
                unsafe { GetLastError() }
            )));
        }
    }

    Ok(())
}

pub(super) fn prepare_runtime_hardened_args(
    resolved_program: &Path,
    args: &[OsString],
    interactive: bool,
) -> Vec<OsString> {
    let program_name = resolved_program
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();

    match program_name.as_str() {
        "cmd.exe" | "cmd" => {
            if interactive
                || args
                    .first()
                    .is_some_and(|arg| arg.eq_ignore_ascii_case("/d"))
            {
                args.to_vec()
            } else {
                let mut hardened = Vec::with_capacity(args.len() + 1);
                hardened.push(OsString::from("/d"));
                hardened.extend_from_slice(args);
                hardened
            }
        }
        "powershell.exe" | "powershell" | "pwsh.exe" | "pwsh" => {
            let mut hardened = Vec::with_capacity(args.len() + 3);
            let mut has_no_logo = false;

            if !interactive {
                let mut has_no_profile = false;
                let mut has_non_interactive = false;

                for arg in args {
                    if arg.eq_ignore_ascii_case("-NoProfile") {
                        has_no_profile = true;
                    } else if arg.eq_ignore_ascii_case("-NonInteractive") {
                        has_non_interactive = true;
                    } else if arg.eq_ignore_ascii_case("-NoLogo") {
                        has_no_logo = true;
                    }
                }

                if !has_no_profile {
                    hardened.push(OsString::from("-NoProfile"));
                }
                if !has_non_interactive {
                    hardened.push(OsString::from("-NonInteractive"));
                }
            } else {
                for arg in args {
                    if arg.eq_ignore_ascii_case("-NoLogo") {
                        has_no_logo = true;
                    }
                }
            }

            if !has_no_logo {
                hardened.push(OsString::from("-NoLogo"));
            }
            hardened.extend_from_slice(args);
            hardened
        }
        "cscript.exe" | "cscript" => {
            if interactive {
                return args.to_vec();
            }
            let mut hardened = Vec::with_capacity(args.len() + 2);
            let mut has_no_logo = false;
            let mut has_batch = false;

            for arg in args {
                if arg.eq_ignore_ascii_case("//NoLogo") {
                    has_no_logo = true;
                } else if arg.eq_ignore_ascii_case("//B") {
                    has_batch = true;
                }
            }

            if !has_no_logo {
                hardened.push(OsString::from("//NoLogo"));
            }
            if !has_batch {
                hardened.push(OsString::from("//B"));
            }
            hardened.extend_from_slice(args);
            hardened
        }
        "wscript.exe" | "wscript" => {
            if interactive {
                return args.to_vec();
            }
            if args.iter().any(|arg| arg.eq_ignore_ascii_case("//NoLogo")) {
                args.to_vec()
            } else {
                let mut hardened = Vec::with_capacity(args.len() + 1);
                hardened.push(OsString::from("//NoLogo"));
                hardened.extend_from_slice(args);
                hardened
            }
        }
        _ => args.to_vec(),
    }
}

pub(super) fn build_child_env(config: &ExecConfig<'_>) -> Result<Vec<(String, String)>> {
    build_child_env_from(std::env::vars_os(), config)
}

/// Refusal text for the user-key environment rule (R2-B-CR-03, value half).
/// Names no variable and shows no value or hash.
const AGENT_ENV_USER_KEY_REFUSAL: &str = concat!(
    "agent session: a child environment variable carries the user key ",
    "or names its source; refusing to start (the value is not shown)"
);

/// The one check every pair of an agent child's environment passes.
///
/// For an agent session, refuse when the value's SHA-256 equals the user-key
/// digest (whatever the name, inherited or appended), or when `appended` and
/// the name is one the user key is read from (`denied_env`, ASCII
/// case-insensitive). The comparison is by digest of the whole value, made
/// supervisor-side before any process exists, so the child cannot observe its
/// timing. A non-agent config (`agent` is `None`) is never inspected.
///
/// # Errors
///
/// `NonoError::SandboxInit` with [`AGENT_ENV_USER_KEY_REFUSAL`].
fn check_agent_env_pair(
    agent: Option<&super::agent_session::AgentSessionContext>,
    name: &str,
    value: &str,
    appended: bool,
) -> Result<()> {
    let Some(agent) = agent else {
        return Ok(());
    };
    let named = appended
        && agent
            .denied_env
            .iter()
            .any(|d| d.eq_ignore_ascii_case(name));
    if named || agent.user_key_digest.matches(value) {
        return Err(NonoError::SandboxInit(
            AGENT_ENV_USER_KEY_REFUSAL.to_string(),
        ));
    }
    Ok(())
}

/// Value sweep over a COMPLETE environment vector, run at the last point
/// before an environment block is built. It covers every push regardless of
/// which function made it (runtime env, cwd finalisation, broker env), so a
/// new push site cannot bypass the value rule.
///
/// # Errors
///
/// The first refusal from [`check_agent_env_pair`].
fn check_agent_env_final(
    agent: Option<&super::agent_session::AgentSessionContext>,
    pairs: &[(String, String)],
) -> Result<()> {
    for (name, value) in pairs {
        check_agent_env_pair(agent, name, value, false)?;
    }
    Ok(())
}

/// Whether an inherited environment variable must be removed from an agent
/// session's child (Phase 126.1 plan 11, T-126.1-53/T-126.1-54).
///
/// A CLASS rule, not a fixed list: `NONO_RECEIPT_PATH`, `NONO_AGENT_RECORD_PATH`,
/// anything starting with `NONO_SERVICE_`, and every name the user key is read
/// from (`denied_env`). Matched ASCII case-insensitively because Windows
/// environment names are case-insensitive (`nono_service_foo_url` is the same
/// variable as `NONO_SERVICE_FOO_URL`).
fn is_agent_scrubbed_env_name(name: &str, denied_env: &[String]) -> bool {
    const SERVICE_PREFIX: &str = "NONO_SERVICE_";
    let upper = name.to_ascii_uppercase();
    upper == crate::agent_session_files::NONO_RECEIPT_PATH_ENV
        || upper == crate::agent_session_files::NONO_AGENT_RECORD_PATH_ENV
        || upper.starts_with(SERVICE_PREFIX)
        || denied_env.iter().any(|d| d.eq_ignore_ascii_case(name))
}

/// Convert one inherited `(OsString, OsString)` pair to `(String, String)`.
///
/// Fail closed (F-3): a pair whose key OR value is not valid Unicode is
/// dropped rather than panicking (`std::env::vars()` panics) or being lossily
/// rewritten.
fn unicode_env_pair(
    key: std::ffi::OsString,
    value: std::ffi::OsString,
) -> Option<(String, String)> {
    match (key.into_string(), value.into_string()) {
        (Ok(key), Ok(value)) => Some((key, value)),
        (Err(key), _) => {
            tracing::debug!("dropping inherited env var with non-Unicode name {:?}", key);
            None
        }
        (Ok(key), Err(_)) => {
            tracing::debug!("dropping inherited env var {key:?} with non-Unicode value");
            None
        }
    }
}

/// Builder core with an injectable inherited-environment source so the
/// `=X:` and non-Unicode cases are testable without mutating process env.
pub(super) fn build_child_env_from<I>(
    inherited: I,
    config: &ExecConfig<'_>,
) -> Result<Vec<(String, String)>>
where
    I: IntoIterator<Item = (std::ffi::OsString, std::ffi::OsString)>,
{
    let mut env_pairs = Vec::new();
    for (key, value) in inherited
        .into_iter()
        .filter_map(|(key, value)| unicode_env_pair(key, value))
    {
        // Phase 126.1 plan 11 (T-126.1-53/54): an agent session never
        // inherits a contract variable or the user-key variable. Applied to
        // the INHERITED set only; the values nono sets itself are appended
        // below from `config.env_vars`.
        if let Some(agent) = config.agent_session.as_ref() {
            if is_agent_scrubbed_env_name(&key, &agent.denied_env) {
                continue;
            }
        }
        if !should_skip_env_var(
            &key,
            &config.env_vars,
            &[
                "NONO_CAP_FILE",
                "PATH",
                "PATHEXT",
                "COMSPEC",
                "SystemRoot",
                "windir",
                "SystemDrive",
                "NoDefaultCurrentDirectoryInExePath",
                "TMP",
                "TEMP",
                "TMPDIR",
                "APPDATA",
                "LOCALAPPDATA",
                "HOME",
                "USERPROFILE",
                "HOMEDRIVE",
                "HOMEPATH",
                "XDG_CONFIG_HOME",
                "XDG_CACHE_HOME",
                "XDG_DATA_HOME",
                "XDG_STATE_HOME",
                "PROGRAMDATA",
                "ALLUSERSPROFILE",
                "PUBLIC",
                "ProgramFiles",
                "ProgramFiles(x86)",
                "ProgramW6432",
                "CommonProgramFiles",
                "CommonProgramFiles(x86)",
                "CommonProgramW6432",
                "OneDrive",
                "OneDriveConsumer",
                "OneDriveCommercial",
                "INETCACHE",
                "INETCOOKIES",
                "INETHISTORY",
                "PSModulePath",
                "PSModuleAnalysisCachePath",
                "CARGO_HOME",
                "RUSTUP_HOME",
                "DOTNET_CLI_HOME",
                "NUGET_PACKAGES",
                "NUGET_HTTP_CACHE_PATH",
                "NUGET_PLUGINS_CACHE_PATH",
                "ChocolateyInstall",
                "ChocolateyToolsLocation",
                "VCPKG_ROOT",
                "NPM_CONFIG_CACHE",
                "NPM_CONFIG_USERCONFIG",
                "YARN_CACHE_FOLDER",
                "PIP_CACHE_DIR",
                "PIP_CONFIG_FILE",
                "PIP_BUILD_TRACKER",
                "PYTHONPYCACHEPREFIX",
                "PYTHONUSERBASE",
                "GOCACHE",
                "GOMODCACHE",
                "GOPATH",
                "HISTFILE",
                "LESSHISTFILE",
                "NODE_REPL_HISTORY",
                "PYTHONHISTFILE",
                "SQLITE_HISTORY",
                "IPYTHONDIR",
                "GEM_HOME",
                "GEM_PATH",
                "BUNDLE_USER_HOME",
                "BUNDLE_USER_CACHE",
                "BUNDLE_USER_CONFIG",
                "BUNDLE_APP_CONFIG",
                "COMPOSER_HOME",
                "COMPOSER_CACHE_DIR",
                "GRADLE_USER_HOME",
                "MAVEN_USER_HOME",
                "RIPGREP_CONFIG_PATH",
                "AWS_SHARED_CREDENTIALS_FILE",
                "AWS_CONFIG_FILE",
                "AZURE_CONFIG_DIR",
                "KUBECONFIG",
                "DOCKER_CONFIG",
                "CLOUDSDK_CONFIG",
                "GIT_CONFIG_GLOBAL",
                "GNUPGHOME",
                "TF_CLI_CONFIG_FILE",
                "TF_DATA_DIR",
            ],
        ) {
            // Plan 35-01 (REQ-PORT-CLOSURE-01 / P34-DEFER-08a-1 closure):
            // mirror the Unix env-filter precedence from
            // exec_strategy.rs:443-456 (Plan 34-08a Wave 2 / D-20 replay
            // of upstream 1b412a7 + 3657c935). Deny-list checked BEFORE
            // allow-list; both bypassed by nono-injected credentials
            // (config.env_vars appended unconditionally below).
            if let Some(ref denied) = config.denied_env_vars {
                if is_env_var_denied(&key, denied, cfg!(windows)) {
                    continue;
                }
            }
            if let Some(ref allowed) = config.allowed_env_vars {
                if !is_env_var_allowed(&key, allowed, cfg!(windows)) {
                    continue;
                }
            }
            check_agent_env_pair(config.agent_session.as_ref(), &key, &value, false)?;
            env_pairs.push((key, value));
        }
    }

    if let Some(cap_file) = config.cap_file {
        let cap_file = cap_file.to_string_lossy().into_owned();
        check_agent_env_pair(
            config.agent_session.as_ref(),
            "NONO_CAP_FILE",
            &cap_file,
            true,
        )?;
        env_pairs.push(("NONO_CAP_FILE".to_string(), cap_file));
    }

    for (key, value) in &config.env_vars {
        check_agent_env_pair(config.agent_session.as_ref(), key, value, true)?;
        env_pairs.push(((*key).to_string(), (*value).to_string()));
    }

    append_windows_runtime_env(&mut env_pairs, config);

    // D-15 (#1564): PWD and the hidden `=X:` per-drive cwd variables must
    // describe the granted workdir, not the (possibly MSYS) parent's.
    crate::child_env::finalize_child_cwd_env(&mut env_pairs, config.current_dir);

    check_agent_env_final(config.agent_session.as_ref(), &env_pairs)?;
    Ok(env_pairs)
}

fn append_windows_runtime_env(env_pairs: &mut Vec<(String, String)>, config: &ExecConfig<'_>) {
    let system_root = std::env::var("SystemRoot")
        .or_else(|_| std::env::var("windir"))
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from(r"C:\Windows"));
    // `%SystemDrive%` is the DRIVE the system root lives on (`C:`), not a
    // directory under it. Derived from `system_root`'s path prefix so it stays
    // correct on a host whose Windows lives on a non-`C:` volume, with a `C:`
    // fallback matching the `system_root` fallback above.
    //
    // Bug `broker-appcontainer-spawn-203` E12 (PRE-EXISTING DEFECT, unrelated
    // to that bug's root cause): this used to be `system_root.join("System32")`,
    // which a live probe of the confined child's environment measured as
    // `SystemDrive=C:\Windows\System32`. Anything in the sandbox that composes
    // a path as `%SystemDrive%\...` therefore built it under System32. Present
    // in both the failing and the succeeding runs of that bug, so it is
    // provably independent of it.
    let system_drive = system_root
        .components()
        .next()
        .and_then(|component| match component {
            std::path::Component::Prefix(prefix) => {
                Some(prefix.as_os_str().to_string_lossy().into_owned())
            }
            _ => None,
        })
        .unwrap_or_else(|| r"C:".to_string());

    // Base curated PATH: deterministic system locations only. The inherited
    // user PATH is deliberately dropped by `build_child_env` (PATH is in its
    // skip-list) so the sandbox never picks up arbitrary, possibly-writable
    // PATH directories.
    let mut path_value = format!(
        r"{win}\System32;{win};{win}\System32\Wbem;{win}\System32\WindowsPowerShell\v1.0",
        win = system_root.display()
    );
    // P1 (debug nono-shell-claude-hang, Issue B): append capability-granted
    // READ-ONLY directories so explicitly-granted user tools (e.g.
    // `<home>\.local\bin\claude.exe`) resolve by bare name inside the sandbox.
    // Security: only read-only dirs are added — a non-writable PATH directory
    // cannot be used by the sandboxed agent to plant and then execute an
    // attacker-controlled binary; writable (r+w) grants and single-file grants
    // are intentionally excluded. Entries are APPENDED after System32 so they
    // never shadow system commands. The `\\?\` verbatim prefix that capability
    // canonicalization produces is stripped so the entry is usable by
    // PowerShell/cmd (mirrors `normalize_windows_launch_path`).
    let mut seen_path_dirs = HashSet::new();
    for cap in config.caps.fs_capabilities() {
        if cap.is_file || cap.access != nono::AccessMode::Read {
            continue;
        }
        let dir = normalize_windows_launch_path(&cap.resolved);
        let dir = dir.to_string_lossy().into_owned();
        if !dir.is_empty() && seen_path_dirs.insert(dir.to_ascii_lowercase()) {
            path_value.push(';');
            path_value.push_str(&dir);
        }
    }
    env_pairs.push(("PATH".to_string(), path_value));
    env_pairs.push((
        "PATHEXT".to_string(),
        ".COM;.EXE;.BAT;.CMD;.VBS;.JS;.WS;.MSC".to_string(),
    ));
    env_pairs.push((
        "COMSPEC".to_string(),
        format!(r"{win}\System32\cmd.exe", win = system_root.display()),
    ));
    env_pairs.push((
        "SystemRoot".to_string(),
        system_root.to_string_lossy().into_owned(),
    ));
    env_pairs.push((
        "windir".to_string(),
        system_root.to_string_lossy().into_owned(),
    ));
    env_pairs.push(("SystemDrive".to_string(), system_drive));
    env_pairs.push((
        "NoDefaultCurrentDirectoryInExePath".to_string(),
        "1".to_string(),
    ));

    let Some(runtime_root) = choose_windows_runtime_root(config) else {
        // No writable runtime root — this launch grants the child NO writable
        // storage (read-only or no-grant confinement, the STRICTEST posture).
        //
        // Everything below this point is a redirect INTO that runtime root, so
        // it is all correctly skipped. But one of those redirects,
        // `LOCALAPPDATA`, is load-bearing for a reason that has nothing to do
        // with storage: without a `LOCALAPPDATA` entry in the environment block
        // the child will receive, the broker's AppContainer `CreateProcessW`
        // fails `ERROR_ENVVAR_NOT_FOUND` (203) and NO CHILD IS EVER CREATED.
        // `build_child_env`'s skip-list already dropped the inherited copy, and
        // the broker spawns with `lpEnvironment = NULL`, so its environment IS
        // the confined child's — the name has to be defined here or nowhere.
        //
        // Debug session `broker-appcontainer-spawn-203`; operator ruling
        // 2026-09-08 selected the synthetic-sentinel option. Export the NAME
        // and nothing else: no real user path is restored or un-redirected
        // (anything added here reaches the sandbox), the value is deliberately
        // never passed to the `create_dir_all` loop below, and the child has
        // zero writable capability in this branch by construction, so the
        // enforcement layer denies the path regardless of what it names. See
        // `windows_no_storage_localappdata_sentinel` for why the value must be
        // unpredictable.
        if let Some(sentinel) = windows_no_storage_localappdata_sentinel(&system_root) {
            env_pairs.push(("LOCALAPPDATA".to_string(), sentinel));
        }
        return;
    };

    let runtime_dirs = [
        ("TMP", runtime_root.join("tmp")),
        ("TEMP", runtime_root.join("tmp")),
        ("TMPDIR", runtime_root.join("tmp")),
        ("APPDATA", runtime_root.join("roaming")),
        ("LOCALAPPDATA", runtime_root.join("local")),
        ("HOME", runtime_root.join("home")),
        ("USERPROFILE", runtime_root.join("home")),
        ("XDG_CONFIG_HOME", runtime_root.join("config")),
        ("XDG_CACHE_HOME", runtime_root.join("cache")),
        ("XDG_DATA_HOME", runtime_root.join("data")),
        ("XDG_STATE_HOME", runtime_root.join("state")),
        ("PROGRAMDATA", runtime_root.join("programdata")),
        ("ALLUSERSPROFILE", runtime_root.join("programdata")),
        ("PUBLIC", runtime_root.join("public")),
        ("ProgramFiles", runtime_root.join("programfiles")),
        ("ProgramFiles(x86)", runtime_root.join("programfiles-x86")),
        ("ProgramW6432", runtime_root.join("programfiles-w6432")),
        (
            "CommonProgramFiles",
            runtime_root.join("common-programfiles"),
        ),
        (
            "CommonProgramFiles(x86)",
            runtime_root.join("common-programfiles-x86"),
        ),
        (
            "CommonProgramW6432",
            runtime_root.join("common-programfiles-w6432"),
        ),
        ("OneDrive", runtime_root.join("onedrive")),
        ("OneDriveConsumer", runtime_root.join("onedrive-consumer")),
        (
            "OneDriveCommercial",
            runtime_root.join("onedrive-commercial"),
        ),
        ("INETCACHE", runtime_root.join("inetcache")),
        ("INETCOOKIES", runtime_root.join("inetcookies")),
        ("INETHISTORY", runtime_root.join("inethistory")),
        ("PSModulePath", runtime_root.join("psmodules")),
        (
            "PSModuleAnalysisCachePath",
            runtime_root
                .join("psmodule-cache")
                .join("ModuleAnalysisCache"),
        ),
        ("CARGO_HOME", runtime_root.join("cargo")),
        ("RUSTUP_HOME", runtime_root.join("rustup")),
        ("DOTNET_CLI_HOME", runtime_root.join("dotnet")),
        (
            "NUGET_PACKAGES",
            runtime_root.join("nuget").join("packages"),
        ),
        (
            "NUGET_HTTP_CACHE_PATH",
            runtime_root.join("nuget").join("http-cache"),
        ),
        (
            "NUGET_PLUGINS_CACHE_PATH",
            runtime_root.join("nuget").join("plugins-cache"),
        ),
        (
            "ChocolateyInstall",
            runtime_root.join("chocolatey").join("install"),
        ),
        (
            "ChocolateyToolsLocation",
            runtime_root.join("chocolatey").join("tools"),
        ),
        ("VCPKG_ROOT", runtime_root.join("vcpkg")),
        ("NPM_CONFIG_CACHE", runtime_root.join("npm").join("cache")),
        (
            "NPM_CONFIG_USERCONFIG",
            runtime_root.join("npm").join("config").join("npmrc"),
        ),
        ("YARN_CACHE_FOLDER", runtime_root.join("yarn").join("cache")),
        ("PIP_CACHE_DIR", runtime_root.join("pip").join("cache")),
        (
            "PIP_CONFIG_FILE",
            runtime_root.join("pip").join("config").join("pip.ini"),
        ),
        (
            "PIP_BUILD_TRACKER",
            runtime_root.join("pip").join("build-tracker"),
        ),
        (
            "PYTHONPYCACHEPREFIX",
            runtime_root.join("python").join("pycache"),
        ),
        (
            "PYTHONUSERBASE",
            runtime_root.join("python").join("userbase"),
        ),
        ("GOCACHE", runtime_root.join("go").join("cache")),
        ("GOMODCACHE", runtime_root.join("go").join("modcache")),
        ("GOPATH", runtime_root.join("go").join("path")),
        ("HISTFILE", runtime_root.join("history").join("shell")),
        ("LESSHISTFILE", runtime_root.join("history").join("less")),
        (
            "NODE_REPL_HISTORY",
            runtime_root.join("history").join("node-repl"),
        ),
        (
            "PYTHONHISTFILE",
            runtime_root.join("history").join("python"),
        ),
        (
            "SQLITE_HISTORY",
            runtime_root.join("history").join("sqlite"),
        ),
        ("IPYTHONDIR", runtime_root.join("ipython")),
        ("GEM_HOME", runtime_root.join("ruby").join("gems")),
        ("GEM_PATH", runtime_root.join("ruby").join("gems-path")),
        ("BUNDLE_USER_HOME", runtime_root.join("bundle").join("home")),
        (
            "BUNDLE_USER_CACHE",
            runtime_root.join("bundle").join("cache"),
        ),
        (
            "BUNDLE_USER_CONFIG",
            runtime_root.join("bundle").join("config"),
        ),
        (
            "BUNDLE_APP_CONFIG",
            runtime_root.join("bundle").join("app-config"),
        ),
        ("COMPOSER_HOME", runtime_root.join("composer").join("home")),
        (
            "COMPOSER_CACHE_DIR",
            runtime_root.join("composer").join("cache"),
        ),
        ("GRADLE_USER_HOME", runtime_root.join("gradle")),
        ("MAVEN_USER_HOME", runtime_root.join("maven")),
        (
            "RIPGREP_CONFIG_PATH",
            runtime_root.join("ripgrep").join("ripgreprc"),
        ),
        (
            "AWS_SHARED_CREDENTIALS_FILE",
            runtime_root.join("aws").join("credentials"),
        ),
        ("AWS_CONFIG_FILE", runtime_root.join("aws").join("config")),
        ("AZURE_CONFIG_DIR", runtime_root.join("azure")),
        ("KUBECONFIG", runtime_root.join("kube").join("config")),
        ("DOCKER_CONFIG", runtime_root.join("docker")),
        ("CLOUDSDK_CONFIG", runtime_root.join("gcloud")),
        ("GIT_CONFIG_GLOBAL", runtime_root.join("git").join("config")),
        ("GNUPGHOME", runtime_root.join("gnupg")),
        (
            "TF_CLI_CONFIG_FILE",
            runtime_root.join("terraform").join("terraform.rc"),
        ),
        ("TF_DATA_DIR", runtime_root.join("terraform").join("data")),
    ];

    let file_targets = ["NPM_CONFIG_USERCONFIG", "PIP_CONFIG_FILE"];
    for (key, path) in &runtime_dirs {
        let dir = if file_targets.contains(key) {
            path.parent().unwrap_or(path.as_path())
        } else {
            path.as_path()
        };
        let _ = std::fs::create_dir_all(dir);
    }

    for (key, path) in runtime_dirs {
        env_pairs.push((key.to_string(), path.to_string_lossy().into_owned()));
    }
}

/// Directory name of the synthetic `LOCALAPPDATA` sentinel root.
///
/// Deliberately self-describing: an operator who sees this substring in a
/// sandboxed tool's error message can tell at a glance that the sandbox was
/// launched with NO writable storage, rather than having to decode a random
/// path.
pub(super) const NO_WRITABLE_STORAGE_SENTINEL_DIR: &str = "nono-sandbox-no-writable-storage";

/// Builds the per-launch synthetic `LOCALAPPDATA` value used when the launch
/// resolves NO writable runtime root (`choose_windows_runtime_root` → `None`).
///
/// # Why this exists at all
///
/// Debug session `broker-appcontainer-spawn-203`. `CreateProcessW` with
/// `PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES` (the AppContainer/lowbox
/// spawn the broker performs on the `BrokerLaunchNoPty` arm) fails
/// `ERROR_ENVVAR_NOT_FOUND` (Win32 203) unless a `LOCALAPPDATA` entry is
/// PRESENT in the environment block **the child will receive**. Measured
/// facts from that session:
///
/// * E10 — Windows reads the variable from the CHILD's block, not from the
///   creating process's own environment. Giving the broker a valid
///   `LOCALAPPDATA` while withholding it from an explicit child block still
///   fails 203. There is therefore no way to keep the name out of the
///   sandbox's environment; the only question is what it points AT.
/// * E11 — the value is INERT at spawn time. A path that does not exist, an
///   existing empty directory, and even the bare non-path string
///   `not-a-path` all spawn successfully, and none of them causes Windows to
///   create, resolve or validate anything. `%LOCALAPPDATA%\Packages\<name>`
///   is materialised LATER by the running child, not by `CreateProcessW`.
///
/// So the fix only has to define the NAME. It does not have to hand the
/// confined child any real, reachable or writable storage — and in this
/// branch the child has no writable capability at all, so it must not.
///
/// # Unpredictability is a SECURITY property here, not a style preference
///
/// This is the single named residual of the sentinel design. The supervisor
/// (and any sibling on the box) runs at Medium IL, unrestricted. If the
/// sentinel were a predictable, shared, stable path, a Medium-IL process
/// could simply CREATE it. That would silently convert a sentinel that
/// "grants nothing" into a real directory that the confined child's
/// `%LOCALAPPDATA%` names — undoing the security property with no code change
/// and no visible failure. Two independent defences, both load-bearing:
///
/// 1. **Per-launch entropy.** The nonce is 128 bits from `getrandom`. Two
///    launches never share a sentinel, so it cannot be pre-created, and it
///    cannot be guessed.
/// 2. **A root that a Medium-IL sibling cannot write into.** The sentinel is
///    rooted under `%SystemRoot%`, which is not writable by a non-elevated
///    Medium-IL process. Even a leaked nonce cannot be squatted without
///    already holding administrator rights.
///
/// Additionally the caller MUST NOT pass this path to the `create_dir_all`
/// loop that materialises the granted-runtime-root tree. Nothing here is ever
/// created on disk.
///
/// # Fail-closed
///
/// If the RNG fails there is no unpredictable nonce to be had, so this returns
/// `None` and the caller exports NOTHING. That reinstates the 203 — which is
/// now a fully interpretable diagnostic (see
/// `nono::WINDOWS_APPCONTAINER_ENV_INCOMPLETE`) — rather than degrading to a
/// predictable, squattable path. Failing to launch is the secure outcome;
/// launching with a guessable sentinel is not.
fn windows_no_storage_localappdata_sentinel(system_root: &Path) -> Option<String> {
    let mut nonce_bytes = [0u8; 16];
    if let Err(e) = getrandom::fill(&mut nonce_bytes) {
        tracing::error!(
            "refusing to build a LOCALAPPDATA sentinel without RNG entropy: {e}. \
             The AppContainer spawn will fail ERROR_ENVVAR_NOT_FOUND (203); a \
             predictable sentinel would be squattable by a Medium-IL sibling and \
             is not an acceptable fallback."
        );
        return None;
    }

    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut nonce = String::with_capacity(nonce_bytes.len() * 2);
    for byte in nonce_bytes {
        nonce.push(char::from(HEX[usize::from(byte >> 4)]));
        nonce.push(char::from(HEX[usize::from(byte & 0x0f)]));
    }

    Some(
        system_root
            .join(NO_WRITABLE_STORAGE_SENTINEL_DIR)
            .join(nonce)
            .join("local")
            .to_string_lossy()
            .into_owned(),
    )
}

fn choose_windows_runtime_root(config: &ExecConfig<'_>) -> Option<std::path::PathBuf> {
    let policy = Sandbox::windows_filesystem_policy(config.caps);
    let preferred = policy.preferred_runtime_dir(config.current_dir)?;

    if Sandbox::windows_supports_direct_writable_dir(&preferred) {
        return Some(preferred.join(".nono-runtime"));
    }

    let managed = preferred.join(".nono-runtime-low");
    if prepare_low_integrity_runtime_root(&managed) {
        return Some(managed);
    }

    let low_root = std::env::var_os("LOCALAPPDATA")
        .map(std::path::PathBuf::from)
        .map(|local| local.join("Temp").join("Low"))?;
    let fallback = low_root
        .join("nono")
        .join(sanitize_windows_runtime_label(&preferred));
    if prepare_low_integrity_runtime_root(&fallback) {
        return Some(fallback);
    }

    None
}

fn sanitize_windows_runtime_label(path: &Path) -> String {
    path.to_string_lossy().replace(['\\', '/', ':'], "_")
}

fn prepare_low_integrity_runtime_root(path: &Path) -> bool {
    if std::fs::create_dir_all(path).is_err() {
        return false;
    }
    if Sandbox::windows_supports_direct_writable_dir(path) {
        return true;
    }

    let Ok(output) = Command::new(super::system32_exe("icacls"))
        .arg(path)
        .args(["/setintegritylevel", "(OI)(CI)L"])
        .output()
    else {
        return false;
    };

    output.status.success() && Sandbox::windows_supports_direct_writable_dir(path)
}

pub(super) fn build_windows_environment_block(env_pairs: &[(String, String)]) -> Vec<u16> {
    crate::child_env::encode_environment_block(env_pairs)
}

/// Legacy `&str` quoting algorithm. Retained ONLY as the differential-test
/// oracle for [`quote_windows_arg_wide`] (D-14); production code never converts
/// argv to `&str`.
#[cfg(test)]
pub(super) fn quote_windows_arg(arg: &str) -> String {
    if !arg.contains([' ', '\t', '"']) && !arg.is_empty() {
        return arg.to_string();
    }

    let mut quoted = String::from("\"");
    let mut backslashes = 0usize;
    for ch in arg.chars() {
        match ch {
            '\\' => backslashes += 1,
            '"' => {
                quoted.push_str(&"\\".repeat(backslashes * 2 + 1));
                quoted.push('"');
                backslashes = 0;
            }
            _ => {
                quoted.push_str(&"\\".repeat(backslashes));
                backslashes = 0;
                quoted.push(ch);
            }
        }
    }
    quoted.push_str(&"\\".repeat(backslashes * 2));
    quoted.push('"');
    quoted
}

/// Append the `CommandLineToArgvW`-compatible quoting of `arg` to `out`,
/// operating on raw UTF-16 code units so unpaired surrogates survive unchanged.
///
/// The backslash/quote algorithm is identical to the legacy `&str` version; only
/// ASCII code units (space, tab, quote, backslash) are inspected, so for any
/// valid-Unicode input the output is byte-identical (differential test).
fn push_quoted_wide(out: &mut Vec<u16>, arg: &OsStr) {
    const SPACE: u16 = 0x20;
    const TAB: u16 = 0x09;
    const QUOTE: u16 = 0x22;
    const BACKSLASH: u16 = 0x5C;

    let units: Vec<u16> = arg.encode_wide().collect();
    if !units.is_empty() && !units.iter().any(|u| matches!(*u, SPACE | TAB | QUOTE)) {
        out.extend_from_slice(&units);
        return;
    }

    out.push(QUOTE);
    let mut backslashes = 0usize;
    for unit in units {
        match unit {
            BACKSLASH => backslashes += 1,
            QUOTE => {
                out.extend(std::iter::repeat_n(BACKSLASH, backslashes * 2 + 1));
                out.push(QUOTE);
                backslashes = 0;
            }
            _ => {
                out.extend(std::iter::repeat_n(BACKSLASH, backslashes));
                backslashes = 0;
                out.push(unit);
            }
        }
    }
    out.extend(std::iter::repeat_n(BACKSLASH, backslashes * 2));
    out.push(QUOTE);
}

/// Lossless UTF-16 quoting of one command-line argument (D-14).
pub(super) fn quote_windows_arg_wide(arg: &OsStr) -> Vec<u16> {
    let mut out = Vec::new();
    push_quoted_wide(&mut out, arg);
    out
}

/// Strip the Windows NT verbatim prefix (`\\?\` / `\\?\UNC\`) that
/// `Path::canonicalize` produces, yielding a plain path that legacy consumers
/// (notably `cmd.exe`, which rejects a `\\?\` current directory with "UNC paths
/// are not supported" and silently falls back to the Windows directory) can use.
///
/// Mirrors the verbatim-strip in `rollback_commands::normalize_path_for_compare`
/// and `query_ext::strip_verbatim_prefix`. The verbatim form uses a DOUBLE leading
/// backslash (`\\?\C:\...`), so the patterns must too — an earlier single-backslash
/// form (`\?`) never matched a real canonicalized path, leaving the `\\?\` cwd to
/// reach the Low-IL shell's `cmd.exe` grandchildren.
fn normalize_windows_launch_path(path: &Path) -> std::path::PathBuf {
    // D-14: compare and strip on raw UTF-16 units so a path containing an
    // unpaired surrogate is never rewritten through a lossy UTF-8 view.
    let units: Vec<u16> = path.as_os_str().encode_wide().collect();
    let unc_prefix: Vec<u16> = r"\\?\UNC\".encode_utf16().collect();
    let verbatim_prefix: Vec<u16> = r"\\?\".encode_utf16().collect();

    if let Some(rest) = units.strip_prefix(unc_prefix.as_slice()) {
        let mut plain: Vec<u16> = vec![u16::from(b'\\'), u16::from(b'\\')];
        plain.extend_from_slice(rest);
        return std::path::PathBuf::from(std::ffi::OsString::from_wide(&plain));
    }
    if let Some(rest) = units.strip_prefix(verbatim_prefix.as_slice()) {
        return std::path::PathBuf::from(std::ffi::OsString::from_wide(rest));
    }

    path.to_path_buf()
}

pub(super) fn build_command_line(resolved_program: &Path, args: &[std::ffi::OsString]) -> Vec<u16> {
    let resolved_program = normalize_windows_launch_path(resolved_program);
    let mut command_line = quote_windows_arg_wide(resolved_program.as_os_str());
    for arg in args {
        command_line.push(u16::from(b' '));
        push_quoted_wide(&mut command_line, arg);
    }
    command_line.push(0);
    command_line
}

/// Append `--receipt-sink-base <validated %ProgramData%>` to a broker argv, so
/// `nono-shell-broker.exe` can write its half of the D-15 receipt pair into the
/// SAME machine-wide sink `nono.exe` uses.
///
/// # Phase 118 debug `broker-receipt-not-written` (RCPT-01)
///
/// The broker cannot read this from `%PROGRAMDATA%`. Both broker arms hand it a
/// clone of the CONFINED CHILD's sanitized environment (`broker_env_pairs =
/// env_pairs.clone()`), and [`append_windows_runtime_env`] has rewritten
/// `PROGRAMDATA` there to the sandbox-local redirect
/// `<runtime_root>\programdata`. That redirect is load-bearing — the broker
/// spawns its own child with `lpEnvironment = NULL`, so the broker's
/// environment IS the confined child's environment and the value must not be
/// restored. The result was that every broker receipt landed in
/// `<workdir>\.nono-runtime\programdata\nono\receipts`, where nothing looked
/// for it. argv is the correct channel: `nono.exe` is its only writer, and it
/// is not inherited by the confined child.
///
/// Non-fatal by design (D-04, matching the broker's own visible-degrade
/// posture): a base that fails validation is logged and the flag omitted,
/// which makes the broker refuse the receipt write with its own explicit
/// warning rather than aborting an otherwise-valid confined launch. Receipt
/// emission never gates enforcement.
fn push_broker_receipt_sink_base_arg(broker_args: &mut Vec<std::ffi::OsString>) {
    match crate::receipt_sink::resolve_sink_base() {
        Ok(base) => {
            broker_args.push(std::ffi::OsString::from("--receipt-sink-base"));
            broker_args.push(base.into_os_string());
        }
        Err(e) => {
            tracing::warn!(
                error = %e,
                "could not resolve a trustworthy receipt sink base for the broker; the broker \
                 will refuse to write its enforcement receipt (degrading visibly, D-04)"
            );
        }
    }
}

/// Build a Win32 command line for spawning `nono-shell-broker.exe` with flat
/// argv. Mirrors `build_command_line`'s quoting rules but accepts `OsString`
/// values so the broker's `--shell` payload (a `Path`) and the `--cwd` value
/// (also a `Path`) round-trip cleanly through OS-specific path encoding.
///
/// Quoting follows the existing `quote_windows_arg` rules: any argument
/// containing whitespace, quotes, or other special characters is double-quoted
/// with embedded quotes doubled. The broker's argv parser (Plan 31-02) treats
/// every value after a flag as an opaque string; it does NOT re-parse values
/// as flags (T-31-20 mitigation).
///
/// Phase 31 D-08 contract.
pub(super) fn build_broker_command_line(
    broker_exe: &Path,
    args: &[std::ffi::OsString],
) -> Vec<u16> {
    let broker_exe = normalize_windows_launch_path(broker_exe);
    let mut command_line = quote_windows_arg_wide(broker_exe.as_os_str());
    for a in args {
        command_line.push(u16::from(b' '));
        push_quoted_wide(&mut command_line, a);
    }
    command_line.push(0);
    command_line
}

/// NUL-terminated UTF-16 buffer for a path, with no UTF-8 round trip.
pub(super) fn path_to_u16_null_terminated(path: &Path) -> Vec<u16> {
    path.as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

pub(super) fn should_use_low_integrity_windows_launch(caps: &CapabilitySet) -> bool {
    let policy = Sandbox::windows_filesystem_policy(caps);
    policy.has_rules()
}

/// Discriminant identifying which token-construction arm of `spawn_windows_child`'s
/// cascade applies to a given (env, config, pty) triple. Pure-function output;
/// no FFI side effects.
///
/// Branch ordering matters and is enforced here:
///   1. Detached launch (NONO_DETACHED_LAUNCH=1) → Null token (Phase 15 waiver)
///   2. PTY allocated (`pty.is_some()`) → BrokerLaunch (Phase 31 D-15;
///      replaces Phase 30's direct LowIlPrimary spawn)
///   3. Per-session SID present → WRITE_RESTRICTED (existing non-PTY supervised)
///   4. Caps demand Low-IL (legacy Direct path) → LowIlPrimary (D-15 fallback)
///   5. Fallback → Null (caller's identity)
///
/// (2) precedes (3) because `config.session_sid` is unconditionally `Some(...)`
/// for Windows supervised launches (`execution_runtime.rs:334`); the new arm
/// is reached *because* it short-circuits before the WRITE_RESTRICTED arm.
///
/// Phase 117 Plan 08 (CINT-02) widened this from `pub(super)` to
/// `pub(crate)`: `attestation::AttestationInput.token_arm` is
/// `Option<WindowsTokenArm>` and `AttestationInput` itself must be
/// `pub(crate)` so gate-insertion sites outside `exec_strategy_windows`
/// (`agent_daemon/launch.rs`, the `EntryPath::Daemon` caller, Plan 10) can
/// construct it — a `pub(crate)` field may not name a less-visible type
/// (`private_interfaces` lint, `-D warnings`). `WindowsTokenArm` stays
/// crate-internal (never crosses the crate boundary).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WindowsTokenArm {
    /// Caller's identity (CreateProcessW with null token). Phase 15 detached
    /// path or final fallback.
    Null,
    /// WRITE_RESTRICTED + per-session restricting SID. Existing non-PTY
    /// supervised path. Triggers STATUS_DLL_INIT_FAILED (0xC0000142) under
    /// PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE — hence Phase 30 D-01 routes
    /// PTY-allocating launches to BrokerLaunch instead.
    WriteRestricted,
    /// Low-IL primary token. Phase 30 D-01 supervised+PTY path; mandatory
    /// label NO_WRITE_UP enforces write-deny via MIC pre-DACL kernel check.
    ///
    /// Phase 31 D-15: This arm is RETAINED as a structurally-unreachable
    /// fallback for the legacy Direct path (`config.session_sid.is_none()
    /// && caps_demand_low_il`) and as the carrier for the only direct
    /// runtime exercise of `nono::create_low_integrity_primary_token`
    /// (the `low_integrity_primary_token_tests` module). The PTY+supervised
    /// path now routes through `BrokerLaunch`.
    LowIlPrimary,
    /// Phase 31 D-01/D-15: spawn `nono-shell-broker.exe` (Medium IL) as the
    /// caller's identity; broker self-degrades to Low IL via
    /// `nono::create_low_integrity_primary_token` and spawns the actual
    /// shell child. Replaces the Phase 30 LowIlPrimary direct-Low-IL spawn
    /// for the PTY+supervised path because the direct path triggered
    /// STATUS_DLL_INIT_FAILED (0xC0000142) at CSRSS console-attach time
    /// (RESEARCH §1b — broker pattern is the validated path; PoC PASS
    /// 2026-05-08).
    BrokerLaunch,
    /// Phase 51 D-06: non-PTY supervised launch via `nono-shell-broker.exe`
    /// (Medium IL, same broker as BrokerLaunch) using anonymous-pipe stdio
    /// instead of ConPTY pipes. Distinct variant so:
    ///   1. PTY-path tests keep asserting BrokerLaunch (structural proof that
    ///      Phase 31 PTY path is untouched — T-51A-04 mitigation).
    ///   2. Downstream spawn wiring (Plan 51-03) dispatches on the variant to
    ///      select anonymous-pipe stdio instead of ConPTY pipes.
    ///
    /// Token construction is identical to BrokerLaunch: null h_token, broker
    /// self-degrades to Low IL via `nono::create_low_integrity_primary_token`
    /// internally. Mandatory-label NO_WRITE_UP write-deny is preserved via
    /// MIC pre-DACL kernel check on the Low-IL grandchild (REQ-WSRH-05).
    BrokerLaunchNoPty,
}

/// Pure decision function for the `spawn_windows_child` cascade. Returns the
/// token-construction arm that applies to the given inputs. No FFI calls; no
/// env reads other than the explicit `is_detached` parameter.
///
/// Cascade ordering (Phase 51 D-02 updated):
///   1. is_detached → Null (Phase 15 waiver)
///   2. has_pty → BrokerLaunch (Phase 31 D-15; PTY path unchanged)
///   3. prefers_low_il_broker && has_session_sid → BrokerLaunchNoPty (Phase 51 D-06)
///   4. has_session_sid → WriteRestricted (existing non-PTY supervised; REQ-WSRH-02)
///   5. caps_demand_low_il → LowIlPrimary (legacy Direct-path fallback)
///   6. else → Null
///
/// (3) is inserted AFTER (2) and BEFORE (4). WriteRestricted remains reachable
/// when prefers_low_il_broker=false, satisfying REQ-WSRH-02's non-removal
/// requirement. PTY tests assert BrokerLaunch (not BrokerLaunchNoPty), satisfying
/// T-51A-04's Phase 31 regression-proof requirement.
pub(super) fn select_windows_token_arm(
    is_detached: bool,
    has_pty: bool,
    has_session_sid: bool,
    caps_demand_low_il: bool,
    prefers_low_il_broker: bool,
) -> WindowsTokenArm {
    if is_detached {
        WindowsTokenArm::Null
    } else if has_pty {
        // Phase 31 D-15: was LowIlPrimary; PTY-allocating launches now route
        // through nono-shell-broker.exe (broker spawn at Medium IL → broker
        // self-degrades to Low IL via nono::create_low_integrity_primary_token
        // and spawns the actual sandboxed child). Rationale: the direct
        // CreateProcessAsUserW(low_il_token, ...) + PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE
        // shape from Phase 30 triggered STATUS_DLL_INIT_FAILED (0xC0000142)
        // at CSRSS console-attach time during KernelBase.dll DllMain on
        // freshly-attached consoles. The broker pattern was empirically
        // validated by the PoC at .planning/quick/260508-m99-... on 2026-05-08.
        WindowsTokenArm::BrokerLaunch
    } else if prefers_low_il_broker && has_session_sid {
        // Phase 51 D-06: non-PTY supervised launch with profile opt-in.
        // Broker self-degrades to Low IL (same as BrokerLaunch) but uses
        // anonymous-pipe stdio instead of ConPTY pipes. Inserted BEFORE
        // the WriteRestricted arm so the profile opt-in takes effect when
        // session_sid is present (which is always true on Windows supervised).
        // T-51A-01 mitigation: WriteRestricted arm below is NOT removed.
        WindowsTokenArm::BrokerLaunchNoPty
    } else if has_session_sid {
        // REQ-WSRH-02: WriteRestricted branch NOT removed — still reachable
        // when prefers_low_il_broker=false (non-claude-code profiles stay on
        // the existing non-PTY supervised path). D-02: profile-only opt-in.
        WindowsTokenArm::WriteRestricted
    } else if caps_demand_low_il {
        // Phase 31 D-15: kept as Direct-path fallback (structurally unreachable
        // today because Windows supervised launches have session_sid=Some(...)
        // unconditionally per execution_runtime.rs:334, but pinned by the
        // pty_none_caps_demand_low_il_selects_low_il test for future readers
        // and as the only direct runtime exercise of the lifted FFI primitive).
        WindowsTokenArm::LowIlPrimary
    } else {
        WindowsTokenArm::Null
    }
}

/// Phase 126.1 plan 18 (B-CR-01 backstop, B-WR-11): the token arms an agent
/// session may run on.
///
/// Only `WriteRestricted` is listed, because it is the only arm on which
/// 126.1-UAT.md measured the record-file protection (REQ-END-25 PASS: the
/// confined child cannot write `<sid>.receipt.json` / `<sid>.agent.json`).
/// `Null` runs the child on the caller's full token (owner of the records,
/// implicit WRITE_DAC). The broker arms produce a second receipt producer
/// whose `Refused` outcome is never reconciled with `.agent.json`.
///
/// Adding an arm here requires its own live measurement of the record-file
/// protection AND reconciliation of any second receipt producer (the
/// broker). [`arm_is_measured_for_agent`] must be updated in the same change,
/// and the `agent_arm_only_measured_arms_accepted` test enforces that the two
/// agree.
pub(super) const AGENT_SESSION_MEASURED_ARMS: &[WindowsTokenArm] =
    &[WindowsTokenArm::WriteRestricted];

/// Exhaustive classification of every [`WindowsTokenArm`] for agent sessions.
/// Written as a `match` with every variant and no wildcard, so a new variant
/// fails compilation here until someone classifies it. A variant is measured
/// only when it is in [`AGENT_SESSION_MEASURED_ARMS`]; the `match` exists so
/// the list cannot silently miss a new variant.
fn arm_is_measured_for_agent(arm: WindowsTokenArm) -> bool {
    let listed = AGENT_SESSION_MEASURED_ARMS.contains(&arm);
    match arm {
        WindowsTokenArm::WriteRestricted => listed,
        WindowsTokenArm::Null
        | WindowsTokenArm::LowIlPrimary
        | WindowsTokenArm::BrokerLaunch
        | WindowsTokenArm::BrokerLaunchNoPty => listed,
    }
}

/// The refusal returned when an agent session selected an unmeasured arm.
fn agent_arm_refusal(arm: WindowsTokenArm) -> NonoError {
    NonoError::LayerAttestationFailed {
        layer: "AgentKeyInjection".to_string(),
        reason: format!(
            "agent sessions run only on a measured token arm (WriteRestricted); \
             this launch selected {arm:?}"
        ),
    }
}

/// Plan 126.1-76 (operator decision W6, R6-B-CR-01): a launch whose child
/// runs a Low-IL token carrying the user's SIDs runs only beside a Hardened
/// receipt sink.
///
/// Such a child is an integrity-level subject only: on a Legacy sink the
/// guard's label is its sole barrier, and a sink that cannot be classified
/// gives no barrier the supervisor can state. So the arm is refused unless
/// the held verdict is [`SinkShape::Hardened`](crate::receipt_sink::SinkShape),
/// fail-closed and whatever `RequireReceipts` says: a Legacy verdict (any
/// reason), a sink that cannot be classified and a sink that cannot be
/// resolved all refuse. The refusal names the arm and the sink's state and,
/// when the sink path is known, ends with the sink setup block and
/// [`crate::receipt_sink::REMEDY_TERMINATOR`].
///
/// One exhaustive `match` over every [`WindowsTokenArm`] with no wildcard, so
/// a new arm fails to compile until it is classified. `resolve` and
/// `classify` are called only for the two Low-IL arms. The caller maps the
/// error to the Gate stage, before any receipt is written.
fn low_il_arm_requires_hardened_sink(
    arm: WindowsTokenArm,
    resolve: impl FnOnce() -> Result<PathBuf>,
    classify: impl FnOnce(&Path) -> Result<crate::receipt_sink::SinkVerdict>,
) -> Result<()> {
    match arm {
        // The PTY broker arm (the broker's child runs a plain Low-IL primary
        // token) and the direct Low-IL fallback: both are a Low-IL token with
        // the user's SIDs, so the sink must be Hardened.
        WindowsTokenArm::BrokerLaunch | WindowsTokenArm::LowIlPrimary => {}
        // The restricting SID's second access pass gates every write, and
        // the guard denies that SID on a Legacy sink (plan 75 probe: every
        // write attempt denied on the unguarded shape too).
        WindowsTokenArm::WriteRestricted => return Ok(()),
        // The broker's child is an AppContainer: the package SID is absent
        // from the sink's DACL, so it has no access to begin with (plan 75
        // probe: every attempt denied).
        WindowsTokenArm::BrokerLaunchNoPty => return Ok(()),
        // The caller's own token (the detached path or the final fallback):
        // no Low-IL child exists and the user owns the sink anyway.
        WindowsTokenArm::Null => return Ok(()),
    }
    let lead = format!(
        "this launch runs a Low-IL child with the user's SIDs ({arm:?}); it requires a Hardened \
         receipt sink"
    );
    let reason = match resolve() {
        Err(e) => format!(
            "{lead}, and the receipt sink could not be resolved ({e}) (fail-secure: not started)."
        ),
        Ok(dir) => {
            let state = match classify(&dir) {
                Ok(v) if v.shape == crate::receipt_sink::SinkShape::Hardened => return Ok(()),
                Ok(v) => format!("in the legacy shape ({})", v.reason),
                Err(e) => format!("not classifiable ({e})"),
            };
            format!(
                "{lead}, and the sink {} is {state} (fail-secure: not started).\n{}",
                dir.display(),
                low_il_arm_sink_remedy(&dir)
            )
        }
    };
    Err(NonoError::LayerAttestationFailed {
        layer: "EnforcementReceiptEmitter".to_string(),
        reason,
    })
}

/// The remedy the Low-IL refusal carries (plan 126.1-76): the sink pointer,
/// then the setup block's notes, header, commands for `sink` and
/// [`crate::receipt_sink::REMEDY_TERMINATOR`], rendered by the same
/// [`crate::receipt_sink::push_setup_block`] every sink hint uses, so the
/// refusal ends on prose.
fn low_il_arm_sink_remedy(sink: &Path) -> String {
    let mut text = crate::receipt_sink::SINK_HINT_POINTER
        .trim_start()
        .to_string();
    crate::receipt_sink::push_setup_block(&mut text, sink);
    text
}

/// The production classifier of [`low_il_arm_requires_hardened_sink`]: the
/// held verdict of `dir`, whose holds drop before the gate runs its own guard.
fn held_sink_verdict_of(dir: &Path) -> Result<crate::receipt_sink::SinkVerdict> {
    crate::receipt_sink::held_sink_verdict_unhinted(dir).map(|held| held.verdict.clone())
}

/// The single arm decision for `spawn_windows_child`, and the ONLY production
/// caller of [`select_windows_token_arm`].
///
/// For an agent session the selected arm must be a measured one
/// ([`AGENT_SESSION_MEASURED_ARMS`]); otherwise this returns `Err` before any
/// token or process is built, so no child ever exists on an unmeasured arm.
/// Non-agent sessions get the cascade's arm unchanged.
pub(super) fn resolve_spawn_arm(
    is_detached: bool,
    has_pty: bool,
    has_session_sid: bool,
    caps_demand_low_il: bool,
    prefers_low_il_broker: bool,
    is_agent_session: bool,
) -> Result<WindowsTokenArm> {
    let arm = select_windows_token_arm(
        is_detached,
        has_pty,
        has_session_sid,
        caps_demand_low_il,
        prefers_low_il_broker,
    );
    if is_agent_session && !arm_is_measured_for_agent(arm) {
        return Err(agent_arm_refusal(arm));
    }
    Ok(arm)
}

// Phase 31 D-06: `create_low_integrity_primary_token` was lifted into the `nono`
// crate as `nono::create_low_integrity_primary_token` so that both `nono-cli`
// and `nono-shell-broker` consume the same source-of-truth implementation.
// The local definition was removed; callsites here use the re-exported symbol.

/// Emit the D-27 audit record for a `ProceedDowngraded` outcome and report
/// WHICH channel actually received the per-layer detail.
///
/// Phase 117-44 folds WR-26 and WR-22 into one seam:
///
/// - **WR-26** — the banner and operator warn used to name the Windows
///   Application event log unconditionally, but that destination receives the
///   record only when `SECURITY_LAYER` is initialised, telemetry is `enabled`,
///   AND `RegisterEventSourceW` succeeds. This returns what actually happened
///   so the caller can render a pointer that is true.
/// - **WR-22** — as an inline block this was untestable. `SECURITY_LAYER` is
///   never `set` in a unit-test binary (the only `set` call sites are
///   `cli_bootstrap.rs` and `agent_daemon/telemetry_init.rs`, neither reachable
///   from a test), so site 1 always fired and sites 2 and 3 had zero coverage —
///   and the private-channel assertion was satisfiable by site 1 alone. Taking
///   `Option<&SecurityEventLayer>` lets a test drive all three arms directly
///   without touching the process-global `OnceLock`.
///
/// `layer_detail` is the caller's D-28 decision, already made: non-empty only
/// when `log_target_is_private()`. This function never re-decides it.
#[cfg(target_os = "windows")]
fn emit_downgrade_diagnostics(
    security_layer: Option<&crate::telemetry::SecurityEventLayer>,
    downgraded_refs: &[&str],
    layer_detail: &str,
) -> attestation_downgrade_event::DowngradeDetailChannel {
    use attestation_downgrade_event::DowngradeDetailChannel;

    // The private log wins whenever it is active: it is the channel the
    // operator asked for, and the only one permitted to carry specific
    // `LayerId` names (D-28). `layer_detail` non-empty IS that condition.
    let private = !layer_detail.is_empty();

    match security_layer {
        // Site 1: no layer initialised, so no audit record is emitted at all.
        None => {
            tracing::warn!(
                "attestation downgrade audit emission unavailable \
                 (AUD-04: SecurityEventLayer not initialized) — \
                 proceeding per AUD-04's non-fatal contract{layer_detail}"
            );
            if private {
                DowngradeDetailChannel::PrivateLogFile
            } else {
                DowngradeDetailChannel::None
            }
        }
        Some(layer) => match layer.emit_attestation_event(downgraded_refs) {
            // Site 2: the audit record was NOT committed.
            Err(e) => {
                tracing::warn!(
                    "attestation downgrade audit emission failed (AUD-04) — \
                     proceeding per AUD-04's non-fatal contract: {e}{layer_detail}"
                );
                if private {
                    DowngradeDetailChannel::PrivateLogFile
                } else {
                    DowngradeDetailChannel::None
                }
            }
            // Site 3: emission ran; `emitted_channel` says where it landed.
            Ok((_chain_head, emitted_channel)) => {
                if private {
                    DowngradeDetailChannel::PrivateLogFile
                } else {
                    emitted_channel
                }
            }
        },
    }
}

/// Render the operator-facing "where to look" suffix for `channel`.
///
/// WR-26: one `match` with no `_` arm, so a future `DowngradeDetailChannel`
/// variant is a compile error rather than a silently wrong pointer.
#[cfg(target_os = "windows")]
fn downgrade_detail_pointer(
    channel: attestation_downgrade_event::DowngradeDetailChannel,
) -> String {
    use attestation_downgrade_event::DowngradeDetailChannel;
    match channel {
        // CR-01/WR-01: the needle `Windows Application event log` MUST stay
        // intact on a single source line — `every_operator_detail_pointer_is_conditional`
        // scans line by line, so breaking the continuation mid-phrase would
        // make that class gate cover this arm vacuously (which is exactly the
        // defect CR-01 recorded).
        DowngradeDetailChannel::EventLog => {
            " (layer detail is in the Windows Application event log, source `nono`, \
             event id 10011; re-run with --log-file <path> to capture it locally)"
                .to_string()
        }
        // The names are already in the operator's own private log, so no
        // destination sentence is needed — and naming one here would be the
        // only place a LayerId could reach a shared channel.
        DowngradeDetailChannel::PrivateLogFile => String::new(),
        DowngradeDetailChannel::Stderr => {
            " (the `nono` event source is not registered, so the attestation record went to \
             this console in redacted form — layer names are withheld; run `nono setup` to \
             register the source, or re-run with --log-file <path>)"
                .to_string()
        }
        DowngradeDetailChannel::None => {
            " (layer detail could not be recorded on any channel — re-run with \
             --log-file <path> to capture it locally)"
                .to_string()
        }
    }
}

/// Phase 117 D-21 (CINT-02): apply the startup self-attestation gate against
/// the real suspended child's process handle, deciding whether the launch
/// may proceed (optionally with a visibly downgraded claim, D-25) or must
/// abort (D-22). Factored out of `spawn_windows_child` so the decision logic
/// is unit-testable against a real (never-resumed) suspended child without
/// exercising the full `spawn_windows_child` cascade end-to-end.
///
/// Returns `Ok(())` on `AttestationDecision::Proceed` or
/// `AttestationDecision::ProceedDowngraded` — the D-27 audit event and D-27
/// banner are both emitted from inside this function, before returning `Ok`,
/// on the downgraded path (D-28: only the coarse count reaches the banner;
/// layer-specific detail stays on the audit-event channel).
///
/// Returns `Err` on `AttestationDecision::Abort` or on `attest_and_decide`'s
/// own `Err` (an unrecognized required-layer name — fail-closed, D-26).
///
/// (WR-09: this block was orphaned ~130 lines above, separated from the
/// function by a blank line and by two helpers inserted between them, so it
/// documented `emit_downgrade_diagnostics` instead. Surfaced by the new
/// Windows clippy leg via `clippy::empty_line_after_doc_comments` — the
/// first thing that gate caught.)
///
/// # AUD-04 contract (per `SecurityEventLayer::emit_attestation_event`'s own
/// doc comment)
///
/// A failure to commit the D-27 audit event (mutex poisoned, or
/// `SecurityEventLayer` not yet initialized) is deliberately treated as
/// **non-fatal to the launch decision** — this is the OPPOSITE posture from
/// `execution_runtime.rs:267`'s `PolicyOverrideVerified` emission, which DOES
/// abort on `Err`. That call site guards an override REQUEST (nothing to
/// lose by refusing); this one guards an ALREADY-DOWNGRADED session whose
/// launch was already going to proceed — blocking here would trade an
/// honesty gap for an availability regression (the launch would fail for a
/// reason unrelated to the actual confinement claim). The banner still
/// prints, and the emission failure itself is logged, on this path.
///
/// This function never calls `TerminateProcess` itself: D-22 termination
/// stays at the call site, using the exact same
/// `if let Err(err) = ... { terminate_suspended_process(...); return
/// Err(err); }` idiom as the adjacent containment/resource-limit gates this
/// function is inserted alongside.
///
/// # D-17: this gate is the hook path's receipt coverage too
///
/// This gate is reached by every `EntryPath::DirectCli` session, including
/// the per-tool-call hook re-entry (`crates/nono/src/receipt.rs`'s
/// `EntryPath::DirectCli` doc comment: "the per-tool-call hook path" is one
/// of the three things `DirectCli` covers — `claude_code_hook.rs` rewrites a
/// tool call into a fresh `nono run` invocation, which is a brand-new
/// `nono.exe` process going through this exact same gate, not a separate
/// code path). Receipt coverage for the hook path is therefore automatic as
/// of Plan 118-07's wiring below, with no separate call site needed.
///
/// **D-17/117-D-24 MEASURED latency budget (Plan 118-10, measured
/// 2026-08-17 on this dev host, debug/unoptimized build):** the added cost
/// this gate contributes on top of the pre-existing attestation decision is
/// exactly the three calls
/// `receipt_sink::ensure_sink_guarded` → `ReceiptWriter::new` →
/// `write_receipt` performs below (see [`emit_enforcement_receipt`]) — this
/// is the only new I/O this gate does per invocation as of Phase 118, and
/// therefore the only thing attributable to receipts rather than to the
/// pre-existing (117) attestation/spawn machinery. Measured directly (N=30,
/// fresh `session_id` per iteration so `ensure_sink_guarded`'s ACL/label
/// re-application on the shared directory is exercised every time exactly
/// as production does, not amortized away): **avg 5.7ms, p50 5.6ms, min
/// 2.6ms, max 13.5ms** wall-clock per invocation, against a tempdir on this
/// host's disk (methodology: a temporary `#[ignore]`-gated test in
/// `receipt_sink.rs`, run via `cargo test ... -- --ignored --nocapture`,
/// then reverted per the sanctioned single-file-discard pattern — this
/// doc comment is the durable record of the result, not the test).
///
/// **Qualitative comparison against the project's "zero startup latency"
/// constraint (CLAUDE.md § Constraints):** this is NOT literally zero, and
/// is a **named trade-off, not a silent compromise**, per CONTEXT.md's
/// explicit instruction. It is small in absolute terms (single-digit
/// milliseconds) against a `CreateProcess`+sandbox-setup baseline that is
/// already tens of milliseconds before this gate runs at all, and this
/// figure is measured on an **unoptimized debug build** — a release build
/// (the shipped artifact) is expected to be faster, not slower, so this
/// number is a conservative upper bound, not an optimistic one. **Named
/// fallback if this ever proves material on a real fleet host:** the
/// per-tool-call hook path (`claude_code_hook.rs`) is the hot path this
/// budget is scoped to; if per-invocation overhead is ever found to matter
/// there, the fallback is NOT to skip receipt emission (that would
/// reintroduce the exact green-by-absence gap D-01 exists to close) but to
/// revisit the sink I/O shape itself (e.g. batching `ensure_sink_guarded`'s
/// idempotent re-guard so it is not repeated on every hot-path call) —
/// that redesign is explicitly out of this phase's scope and not needed
/// unless the measured number changes materially.
///
/// # RCPT-01/D-02/D-03 (Phase 118 Plan 07): a receipt on every branch, before `ResumeThread`
///
/// This gate now also writes exactly one [`nono::EnforcementReceipt`] per
/// session, on EVERY branch below (`Proceed` / `Abort` / `ProceedDowngraded`)
/// — the census is built from the SAME `entries`/`input` this gate's own
/// decision is computed from, before `attest_and_decide` consumes `input` by
/// value, so the two can never silently diverge. See
/// [`emit_enforcement_receipt`] for the D-04 degrade-vs-abort posture around
/// a write failure, and [`apply_startup_attestation_gate_with_sink_dir`] for
/// the sink-directory seam this wrapper pins to the real
/// `receipt_sink::resolve_sink_dir()`.
#[allow(clippy::too_many_arguments)]
fn apply_startup_attestation_gate(
    process: HANDLE,
    containment_job: HANDLE,
    entry_path: layer_registry::EntryPath,
    token_arm: Option<WindowsTokenArm>,
    wfp_preconfirmed: bool,
    applied: layer_registry::AppliedLayers,
    expected_session_sid: Option<&str>,
    session_id: Option<&str>,
    agent: Option<&AgentGate<'_>>,
) -> Result<GateReport> {
    // Phase 118 review CR-04: `resolve_sink_dir` is now fallible (a
    // redirected/invalid `%PROGRAMDATA%` is rejected, fail-closed). Routed
    // through the SAME `record_receipt_write_outcome` degrade-vs-abort
    // posture a write failure already uses — a resolution failure and a
    // write failure are the same class of "this session's receipt could not
    // be produced" event, and the review's own fix explicitly calls for this
    // routing rather than an unconditional abort.
    let sink_dir = match crate::receipt_sink::resolve_sink_dir() {
        Ok(dir) => dir,
        // Plan 126.1-76: no sink, so no chain record was written.
        Err(e) => {
            return record_receipt_write_outcome(e, None).map(|()| GateReport {
                chain_written: false,
            })
        }
    };
    // Plan 126.1-76 (R6-C-IN-02): the sink-dir layer derives the report;
    // this wrapper returns it unchanged.
    apply_startup_attestation_gate_reporting_with_sink_dir(
        process,
        containment_job,
        entry_path,
        token_arm,
        wfp_preconfirmed,
        applied,
        expected_session_sid,
        session_id,
        &sink_dir,
        // Production always resolves `require_receipts` from the real
        // machine policy (`None` here means "no override" — see
        // `record_receipt_write_outcome`'s doc).
        None,
        agent,
        attestation::attest_and_decide,
    )
}

/// What the gate reports to its caller beyond pass/refuse (plan 126.1-76,
/// R6-C-IN-02).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct GateReport {
    /// The gate wrote this session's `Ran` chain record: exactly when
    /// [`emit_enforcement_receipt_bytes`] returned bytes. `false` on a D-04
    /// degrade, so the non-agent chain hold is skipped quietly instead of
    /// warning about a file that was never written.
    pub(super) chain_written: bool,
}

/// Phase 126.1 plan 20 (B-IN-06): the ONE rule for the `AgentKeyInjection`
/// evidence of an agent session, used by the gate and by every pre-gate
/// refusal census. `Confirmed` needs enforcing-component facts, not merely
/// "a context exists": the session proxy is bound (`proxy_port != 0`) and it
/// installed exactly one session route per `inject_on` service.
pub(super) fn agent_key_confirmed_from(ctx: &super::agent_session::AgentSessionContext) -> bool {
    ctx.proxy_port != 0 && ctx.routes_registered == ctx.injected_on.len()
}

/// Phase 126.1 plan 11: the agent-session inputs to the attestation gate.
/// `None` at the gate means a non-agent session (no per-session files, the
/// agent census row stays `NotApplicable`).
pub(super) struct AgentGate<'a> {
    /// The key-free session carrier (record values and the directory handle).
    pub(super) ctx: &'a super::agent_session::AgentSessionContext,
    /// SIDs the confined child's access check can present (AppContainer
    /// package SID, WRITE_RESTRICTED restricting SID). Each receives READ on
    /// the two projections and nothing else (D-06).
    pub(super) child_read_sids: Vec<String>,
    /// Supervisor clock for `written_at_unix`.
    pub(super) now_unix: u64,
}

/// `apply_startup_attestation_gate`'s real body, parameterized on the
/// receipt sink directory so tests can inject an isolated tempdir (or an
/// intentionally unwritable path, for the D-04 write-failure behaviors)
/// instead of exercising the real, shared `%PROGRAMDATA%\nono\receipts`
/// directory on every one of this file's ~12 gate-level test call sites,
/// and on `require_receipts` so tests can drive BOTH of D-04's postures
/// deterministically without writing to the real (admin-only) `HKLM`
/// `RequireReceipts` value. The public wrapper above is the ONLY production
/// call path and always pins `sink_dir` to
/// [`crate::receipt_sink::resolve_sink_dir`] and `require_receipts_override`
/// to `None` (real machine-policy read).
#[allow(clippy::too_many_arguments)]
fn apply_startup_attestation_gate_with_sink_dir(
    process: HANDLE,
    containment_job: HANDLE,
    entry_path: layer_registry::EntryPath,
    token_arm: Option<WindowsTokenArm>,
    wfp_preconfirmed: bool,
    applied: layer_registry::AppliedLayers,
    expected_session_sid: Option<&str>,
    session_id: Option<&str>,
    sink_dir: &Path,
    require_receipts_override: Option<bool>,
) -> Result<()> {
    apply_startup_attestation_gate_for_agent_with_sink_dir(
        process,
        containment_job,
        entry_path,
        token_arm,
        wfp_preconfirmed,
        applied,
        expected_session_sid,
        session_id,
        sink_dir,
        require_receipts_override,
        None,
    )
}

/// The gate body. For an agent session (`agent` is `Some`) this additionally:
///
/// - sets the `AgentKeyInjection` census evidence from enforcing-component
///   facts ([`agent_key_confirmed_from`]: the session proxy is bound and it
///   installed one route per `inject_on` service);
/// - makes the chained receipt write mandatory (plan 20, B-CR-02): a chain
///   write failure refuses the agent launch whatever `RequireReceipts` says;
/// - on `Proceed`, writes `<sid>.receipt.json` (the identical bytes hashed
///   into the chain), `<sid>.agent.json`, and the read-only child grants, all
///   BEFORE the caller resumes the thread; any failure there is fail-closed
///   (corrective `Refused`, projections reconciled, `Err` returned);
/// - on `Abort`, writes the `Refused` `<sid>.receipt.json` and never an
///   agent record (REQ-END-20).
#[allow(clippy::too_many_arguments)]
fn apply_startup_attestation_gate_for_agent_with_sink_dir(
    process: HANDLE,
    containment_job: HANDLE,
    entry_path: layer_registry::EntryPath,
    token_arm: Option<WindowsTokenArm>,
    wfp_preconfirmed: bool,
    applied: layer_registry::AppliedLayers,
    expected_session_sid: Option<&str>,
    session_id: Option<&str>,
    sink_dir: &Path,
    require_receipts_override: Option<bool>,
    agent: Option<&AgentGate<'_>>,
) -> Result<()> {
    apply_startup_attestation_gate_with_decider(
        process,
        containment_job,
        entry_path,
        token_arm,
        wfp_preconfirmed,
        applied,
        expected_session_sid,
        session_id,
        sink_dir,
        require_receipts_override,
        agent,
        attestation::attest_and_decide,
    )
}

/// The gate body with the attestation decision injected (plan 30: the test
/// seam that lets a test drive the `attest_and_decide(..)` `Err` exit, which
/// production reaches only through a malformed required-layer name). The
/// production wrapper above always passes [`attestation::attest_and_decide`].
/// A thin adapter over [`apply_startup_attestation_gate_reporting_with_sink_dir`]
/// that drops the [`GateReport`] (plan 126.1-76), so the test entry points
/// keep their signatures.
#[allow(clippy::too_many_arguments)]
fn apply_startup_attestation_gate_with_decider(
    process: HANDLE,
    containment_job: HANDLE,
    entry_path: layer_registry::EntryPath,
    token_arm: Option<WindowsTokenArm>,
    wfp_preconfirmed: bool,
    applied: layer_registry::AppliedLayers,
    expected_session_sid: Option<&str>,
    session_id: Option<&str>,
    sink_dir: &Path,
    require_receipts_override: Option<bool>,
    agent: Option<&AgentGate<'_>>,
    decide: impl FnOnce(attestation::AttestationInput<'_>) -> Result<attestation::AttestationDecision>,
) -> Result<()> {
    apply_startup_attestation_gate_reporting_with_sink_dir(
        process,
        containment_job,
        entry_path,
        token_arm,
        wfp_preconfirmed,
        applied,
        expected_session_sid,
        session_id,
        sink_dir,
        require_receipts_override,
        agent,
        decide,
    )
    .map(|_| ())
}

/// The sink-dir layer of the gate (plan 126.1-76, R6-C-IN-02, plan check
/// W5): the gate body over an explicit `sink_dir` and decider, returning
/// [`GateReport::chain_written`], derived HERE from whether
/// [`emit_enforcement_receipt_bytes`] returned bytes for the `Ran` record.
/// The production wrapper [`apply_startup_attestation_gate`] returns it
/// unchanged. Tests drive this layer with a %TEMP% sink, never the wrapper
/// (which resolves the real sink).
#[allow(clippy::too_many_arguments)]
fn apply_startup_attestation_gate_reporting_with_sink_dir(
    process: HANDLE,
    containment_job: HANDLE,
    entry_path: layer_registry::EntryPath,
    token_arm: Option<WindowsTokenArm>,
    wfp_preconfirmed: bool,
    applied: layer_registry::AppliedLayers,
    expected_session_sid: Option<&str>,
    session_id: Option<&str>,
    sink_dir: &Path,
    require_receipts_override: Option<bool>,
    agent: Option<&AgentGate<'_>>,
    decide: impl FnOnce(attestation::AttestationInput<'_>) -> Result<attestation::AttestationDecision>,
) -> Result<GateReport> {
    let mut applied = applied;
    if agent.is_some() {
        applied.agent_key_injection = Some(true);
    }
    // Phase 126.1 plan 20 (B-CR-02, D-05): for an agent session the chained
    // receipt is part of the contract, not an evidentiary nice-to-have. The
    // `.receipt.json` projection is defined as the exact bytes hashed into
    // the chain, so a session whose chain record could not be written must
    // not run. The chain write is therefore mandatory for agent sessions
    // independent of the machine's `RequireReceipts` policy (and of the test
    // seam); ordinary sessions keep the D-04 degrade-by-default posture.
    let require = if agent.is_some() {
        Some(true)
    } else {
        require_receipts_override
    };
    let input = attestation::AttestationInput {
        child_process: process,
        // Phase 117 review CR-02: the supervisor's own containment job, so
        // `JobObjectContainment` asks "is the child in THIS job" rather than
        // the vacuous "in ANY job" a null handle would ask.
        containment_job,
        entry_path,
        token_arm,
        wfp_preconfirmed,
        // Confirmed only from enforcing-component facts (plan 20, B-IN-06):
        // the session proxy is bound and it installed one route per
        // `inject_on` service. See `agent_key_confirmed_from`. Every
        // non-agent session stays `false`.
        agent_key_confirmed: agent.is_some_and(|a| agent_key_confirmed_from(a.ctx)),
        // Phase 117 review CR-09: the caller states which layers it actually
        // applied for THIS launch, instead of this module assuming every
        // `ConfiguredOnly` row was established.
        applied,
        // Phase 117 review WR-01: the synthetic per-session restricting SID
        // this launch's WRITE_RESTRICTED token was built with.
        expected_session_sid,
        // D-26 tighten-only union: not yet wired at this gate (no CLI flag
        // or machine-policy-required-layers plumbing lands in this plan —
        // see 117-10-SUMMARY.md). Passing empty slices means no ADDITIONAL
        // tightening is applied; every row's own per-row default outcome
        // (D-25, overwhelmingly `Abort`) still governs the decision, so this
        // is not a fail-open gap — only the "can force MORE rows to abort"
        // feature is deferred.
        //
        // ⚠ RF-13 OPEN (NOT FIXED — grep `RF-13 OPEN`; recorded in the SPEC's
        // D-15 "Review-fix pass" ledger, the `RF-13` row): this IS the
        // consumer end of the unenforced fleet control. `machine_policy.rs`
        // reads `HKLM\SOFTWARE\Policies\nono\RequiredLayers` and emits a loud
        // `RequiredLayersNotEnforced` warning precisely because this call site
        // discards it. The open operator decision is where the already-read
        // machine policy is carried here, and acceptance that a fleet registry
        // key can then refuse launches. Fail direction meanwhile: the union is
        // tighten-only, so the empty slices below cannot fail open — only the
        // "force MORE rows to abort" capability is deferred.
        required_layers_override: &[],
        machine_required_layers: &[],
    };

    // Phase 118 Plan 07 (RCPT-01/D-01/D-02/D-03): the SAME 14-row census
    // `attest_and_decide`'s internal `decide_from_entries` walks, built from
    // the SAME `entries`/`input` — BEFORE the decision, so a census call can
    // never be constructed from an `AttestationInput` that has already
    // diverged from the one the decision itself used. `census_from_entries`
    // never early-returns (Plan 118-03), so this is complete regardless of
    // which branch the match below takes.
    let entries = layer_registry::all_entries();
    let census = attestation::census_from_entries(entries, &input);
    // D-05: a bare integer identity field, sourced from the supervisor's own
    // already-open handle — never from the child's own claims (D-19).
    // SAFETY: `GetProcessId` has no preconditions beyond `process` being a
    // valid `HANDLE` value; a NULL or otherwise invalid handle is documented
    // to make the call return 0, not undefined behavior (exercised by this
    // file's own null-handle gate tests).
    let pid = unsafe { GetProcessId(process) };

    match decide(input)? {
        attestation::AttestationDecision::Proceed => {
            let ran_bytes = emit_enforcement_receipt_bytes(
                sink_dir,
                census.clone(),
                session_id,
                expected_session_sid,
                pid,
                entry_path,
                token_arm,
                nono::SessionOutcome::Ran,
                require,
            )?;
            if let Some(agent) = agent {
                publish_agent_projections_or_refuse(
                    agent,
                    session_id,
                    ran_bytes.as_deref(),
                    || {
                        emit_enforcement_receipt_bytes(
                            sink_dir,
                            census,
                            session_id,
                            expected_session_sid,
                            pid,
                            entry_path,
                            token_arm,
                            nono::SessionOutcome::Refused,
                            require,
                        )
                        .ok()
                        .flatten()
                    },
                )?;
            }
            Ok(GateReport {
                chain_written: ran_bytes.is_some(),
            })
        }
        attestation::AttestationDecision::Abort { layer, status } => {
            // D-02: the `Refused` receipt is the highest-value record there
            // is — it names the failed layer AND the state of the other
            // twelve. Best-effort: the session is aborting either way, so
            // this call's own `Err` (e.g. `require_receipts` set AND the
            // write itself failed) is deliberately NOT propagated here — the
            // ORIGINAL attestation failure below is always what this
            // function returns, so a receipt-emission failure can never mask
            // the underlying security error (critical_repo_constraints #5).
            // `record_receipt_write_outcome` still fires its own visible
            // degrade/abort LOG unconditionally on failure (D-04: never
            // silent), even though its `Result` is discarded here.
            let refused_bytes = emit_enforcement_receipt_bytes(
                sink_dir,
                census,
                session_id,
                expected_session_sid,
                pid,
                entry_path,
                token_arm,
                nono::SessionOutcome::Refused,
                require,
            )
            .ok()
            .flatten();
            if let Some(agent) = agent {
                // Plan 30 (R2-B-IN-06): the chain now holds this session's
                // Refused record (bytes are returned only after a chain write).
                if refused_bytes.is_some() {
                    agent.ctx.mark_refused_chained();
                }
                // REQ-END-20: the Refused projection only; never an agent record.
                reconcile_agent_projections(agent.ctx, refused_bytes.as_deref());
            }
            Err(NonoError::LayerAttestationFailed {
                layer: format!("{layer:?}"),
                reason: format!("{status:?}"),
            })
        }
        attestation::AttestationDecision::ProceedDowngraded { downgraded } => {
            // RCPT-01/D-04: unlike the `Abort` arm, this session WAS going to
            // proceed — so a write failure under `require_receipts` really
            // must convert this into an abort (propagate `Err`, skipping the
            // banner/audit-event logic below entirely).
            let ran_bytes = emit_enforcement_receipt_bytes(
                sink_dir,
                census.clone(),
                session_id,
                expected_session_sid,
                pid,
                entry_path,
                token_arm,
                nono::SessionOutcome::Ran,
                require,
            )?;
            if let Some(agent) = agent {
                publish_agent_projections_or_refuse(
                    agent,
                    session_id,
                    ran_bytes.as_deref(),
                    || {
                        emit_enforcement_receipt_bytes(
                            sink_dir,
                            census,
                            session_id,
                            expected_session_sid,
                            pid,
                            entry_path,
                            token_arm,
                            nono::SessionOutcome::Refused,
                            require,
                        )
                        .ok()
                        .flatten()
                    },
                )?;
            }
            // Item-2 fix (checker pass 3): sorted, comma-joined `Debug`-format
            // `LayerId` names — the same SET of downgraded layers always
            // produces the same dedup key regardless of iteration order.
            let mut names: Vec<String> = downgraded.iter().map(|id| format!("{id:?}")).collect();
            names.sort();
            let dedup_key = names.join(",");
            let downgraded_refs: Vec<&str> = names.iter().map(String::as_str).collect();

            // Phase 117-27 CR-03: ONE D-28 gate decision for this whole arm,
            // reused at all three emission sites below instead of each site
            // (or, before this fix, only the third site) deciding
            // independently. `log_target_is_private()` is the same predicate
            // as before (Phase 117-21 CR-02): only the file-log-succeeded arm
            // of `init_tracing_with_security` is private to the operator; the
            // file-open-failure fallback arm and the default no-`--log-file`
            // arm both route to `std::io::stderr`, which the confined child
            // shares on the non-detached-stdio path (D-28's reconnaissance
            // concern). When the channel is NOT private, `layer_detail` is
            // empty and none of the three sites' rendered text — field OR
            // message — carries a specific `LayerId` name.
            let layer_detail: String = if crate::cli_bootstrap::log_target_is_private() {
                format!("; downgraded_layers={dedup_key}")
            } else {
                String::new()
            };

            // WR-22/WR-26 (Phase 117-44): the three emission sites are now a
            // pure function, so each is individually testable and the channel
            // it reports is derived from what actually happened. Previously
            // this block was inline, `SECURITY_LAYER` is never `set` in a test
            // binary, and sites 2 and 3 therefore had ZERO coverage.
            let channel = emit_downgrade_diagnostics(
                crate::telemetry::SECURITY_LAYER.get(),
                &downgraded_refs,
                &layer_detail,
            );

            // NR3-04: this warn is the primary operator-facing site, and it
            // fires unconditionally on every ProceedDowngraded. When the
            // channel is private the specific names go HERE (D-28 permits it
            // only there); otherwise a destination sentence that names the
            // channel which actually received the record (WR-26).
            let operator_suffix = if layer_detail.is_empty() {
                downgrade_detail_pointer(channel)
            } else {
                layer_detail.clone()
            };
            tracing::warn!(
                downgraded_count = downgraded.len(),
                "startup self-attestation: {} confinement layer(s) could not be fully \
                 confirmed at startup — proceeding with a downgraded confinement claim{}",
                downgraded.len(),
                operator_suffix
            );

            // D-27 human-visible banner channel (Item-2 fix: session_id +
            // dedup_key are threaded through so Plan 09's per-session dedup
            // is actually exercised at this call site).
            crate::output::print_attestation_downgrade_banner(
                downgraded.len(),
                session_id,
                &dedup_key,
                channel,
            );
            Ok(GateReport {
                chain_written: ran_bytes.is_some(),
            })
        }
    }
}

/// Phase 118 Plan 07 (RCPT-01/D-02/D-03/D-04): assemble and write one
/// [`nono::EnforcementReceipt`] for this session's launch, then apply D-04's
/// visible-degrade-by-default / machine-policy-fail-closed posture around
/// any write failure.
///
/// `session_id: None` is structurally unreachable from the real launch path
/// (`execute_direct` always passes `Some(flags.session.session_id.as_str())`
/// — `execution_runtime.rs:637`) but
/// `apply_startup_attestation_gate`'s own signature permits it (several
/// gate-level unit tests exercise it deliberately). Treated identically to a
/// write failure rather than silently skipped, so this arm shares the SAME
/// D-04 degrade/abort posture instead of a third, undocumented behavior.
///
/// Returns `Err` only when the receipt could not be written AND machine
/// policy's `require_receipts` is set — the caller must treat that `Err`
/// exactly like an `AttestationDecision::Abort` (terminate the suspended
/// child; the `Abort` arm itself deliberately does NOT do this — see its own
/// call site comment). Returns `Ok(())` otherwise: either the receipt was
/// written, or its failure was recorded as a visible degrade (D-04's
/// default, non-`require_receipts` posture).
#[allow(clippy::too_many_arguments)]
fn emit_enforcement_receipt(
    sink_dir: &Path,
    census: Vec<nono::LayerReceiptRow>,
    session_id: Option<&str>,
    expected_session_sid: Option<&str>,
    pid: u32,
    entry_path: layer_registry::EntryPath,
    token_arm: Option<WindowsTokenArm>,
    outcome: nono::SessionOutcome,
    require_receipts_override: Option<bool>,
) -> Result<()> {
    emit_enforcement_receipt_bytes(
        sink_dir,
        census,
        session_id,
        expected_session_sid,
        pid,
        entry_path,
        token_arm,
        outcome,
        require_receipts_override,
    )
    .map(|_| ())
}

/// [`emit_enforcement_receipt`] that also returns the exact
/// `serde_json::to_vec` bytes of the receipt, i.e. the bytes the chain hashes
/// into its `leaf_hash` (D-05). The plain `<sid>.receipt.json` projection is
/// written from these very bytes, never from a second serialization.
/// `Ok(None)` when no receipt could be built, serialized or WRITTEN (the
/// degrade posture already recorded why). Phase 126.1 plan 20 (B-CR-02):
/// bytes are returned only when the chain write succeeded, so no caller can
/// publish a `.receipt.json` projection that claims a chain record which does
/// not exist.
#[allow(clippy::too_many_arguments)]
fn emit_enforcement_receipt_bytes(
    sink_dir: &Path,
    census: Vec<nono::LayerReceiptRow>,
    session_id: Option<&str>,
    expected_session_sid: Option<&str>,
    pid: u32,
    entry_path: layer_registry::EntryPath,
    token_arm: Option<WindowsTokenArm>,
    outcome: nono::SessionOutcome,
    require_receipts_override: Option<bool>,
) -> Result<Option<Vec<u8>>> {
    let Some(session_id) = session_id else {
        return record_receipt_write_outcome(
            NonoError::Snapshot(
                "receipt_sink: no session_id available for this launch — cannot emit an \
                 enforcement receipt"
                    .to_string(),
            ),
            require_receipts_override,
        )
        .map(|()| None);
    };

    let receipt = attestation::build_enforcement_receipt(
        census,
        session_id.to_string(),
        pid,
        entry_path,
        token_arm,
        outcome,
    );

    // D-08 WRITE-INTEGRITY guard on the SHARED sink directory, using this
    // launch's own WRITE_RESTRICTED synthetic SID when one was minted for
    // it. This denies a confined child the ability to CREATE, overwrite, or
    // delete sink entries; it does NOT make receipts unreadable from inside
    // containment — see `receipt_sink`'s "D-08 SCOPE CORRECTION" module-doc
    // section for the measurement and the narrowed claim.
    //
    // `package_sid` is deliberately NOT threaded through here:
    // `apply_startup_attestation_gate` does not carry it today, and adding
    // it would touch every one of this file's ~12 gate-level test call
    // sites.
    //
    // CORRECTED (Phase 118 Plan 10 Task 3): this omission was previously
    // justified by "the unconditional `NO_READ_UP` mandatory label applies
    // regardless of any SID … and an AppContainer-arm child is Low-IL by
    // construction, so the label alone still covers it." **That justification
    // was false in two independent ways**, both measured 2026-09-05:
    // (1) `nono::try_set_mandatory_label` pins the object's own RID to
    // `SECURITY_MANDATORY_LOW_RID` (hardcoded `LW`), and Windows denies only
    // subjects BELOW the object's level — so a Low-IL child is EQUAL to a
    // Low-labeled object and is not blocked by it at all; "Low-IL by
    // construction" is precisely the case the label cannot catch. (2) The
    // label is set on the directory with no `(OI)(CI)`, so it never attaches
    // to receipt files regardless of any subject's IL.
    //
    // The omission is retained because the claim was narrowed to write
    // integrity (operator decision at the Task 3 checkpoint), NOT because the
    // gap is covered elsewhere. On this arm the sink carries a DENY ACE for
    // the session SID only; no package SID is ever denied by this call site.
    // If read confidentiality is ever claimed, this line is one of the two
    // places that must change (the other is the daemon's mirror in
    // `agent_daemon/launch.rs`, which passes the complementary half).
    let write_result =
        crate::receipt_sink::ensure_sink_guarded(sink_dir, expected_session_sid, None)
            .and_then(|()| {
                crate::receipt_sink::ReceiptWriter::new(session_id.to_string(), sink_dir)
            })
            .and_then(|writer| writer.write_receipt(&receipt));
    // The writer serializes with exactly this call; identical bytes by
    // construction (serde_json output is deterministic for one value).
    let bytes = serde_json::to_vec(&receipt).ok();

    match write_result {
        Ok(()) => Ok(bytes),
        Err(e) => record_receipt_write_outcome(e, require_receipts_override).map(|()| None),
    }
}

fn agent_gate_error(reason: impl Into<String>) -> NonoError {
    NonoError::LayerAttestationFailed {
        layer: "AgentSessionFiles".to_string(),
        reason: reason.into(),
    }
}

/// Write the child-visible projections for a session that is about to resume:
/// the read-only child grants on the directory, `<sid>.receipt.json` (the
/// chained bytes), `<sid>.agent.json`, then the seal and the structural check.
/// Any failure is an `Err` (fail closed).
fn write_agent_projections(
    agent: &AgentGate<'_>,
    session_id: Option<&str>,
    ran_bytes: Option<&[u8]>,
) -> Result<()> {
    let ctx = agent.ctx;
    if session_id != Some(ctx.session_id.as_str()) {
        return Err(agent_gate_error(
            "session id of the receipt does not match the agent session",
        ));
    }
    let bytes = ran_bytes
        .ok_or_else(|| agent_gate_error("the enforcement receipt bytes are unavailable"))?;
    let record = nono::AgentSessionRecord {
        schema_version: nono::AGENT_RECORD_SCHEMA_VERSION,
        session_id: ctx.session_id.clone(),
        agent_id: ctx.agent_id,
        purpose: ctx.purpose,
        key_id: ctx.key_id,
        key_expires_at_unix: ctx.key_expires_at_unix,
        injected_on: ctx.injected_on.clone(),
        direct_gateway: ctx.direct_gateway,
        profile_version: ctx.profile_version,
        proxy_port: ctx.proxy_port,
        written_at_unix: agent.now_unix,
    };
    if agent.child_read_sids.is_empty() {
        return Err(agent_gate_error(
            "no child SID to grant read on the session records",
        ));
    }
    // Phase 126.1 plan 19 (B-WR-01, A-WR-06): grants first, then each record
    // file is created once with its final DACL (OWNER RIGHTS read-only), then
    // the directory is sealed with an OWNER RIGHTS ACE as the last DACL
    // operation before resume. No re-ACL happens after the seal (spike A14).
    // Plan 30 (R2-B-IN-05): ONE directory state per session. The grants and
    // the seal are applied to the context's own directory (clones share the
    // state), so a reconcile after the seal sees them.
    let dir = &ctx.dir;
    for sid in &agent.child_read_sids {
        dir.grant_child_read(sid)?;
    }
    dir.write_receipt_json(bytes)?;
    dir.write_agent_json(&record)?;
    dir.seal()?;
    // REQ-END-25 / T-126.1-52 / T-126.1-88: trustee-allowlist structural
    // proof over the directory and every record file.
    dir.verify_record_dacls()?;
    // Plan 19 (operator decision at the checkpoint): the live probe measured
    // that a WriteRestricted child CAN delete both records through the
    // directory's FILE_DELETE_CHILD (DELETE is outside the restricted pass).
    // Hold both files open without FILE_SHARE_DELETE for the child's whole
    // lifetime. A failure to hold is a refusal (fail closed).
    ctx.set_record_hold(dir.hold_records()?);
    Ok(())
}

/// Plan 126.1-52 (R4-B-WR-04): attempts of [`remove_stale_projection_bounded`].
pub(crate) const STALE_PROJECTION_ATTEMPTS: u32 = 5;
/// Plan 126.1-52: the pause between two removal attempts (5 attempts span
/// 200 ms of waiting, inside the 250 ms window the contract names).
pub(crate) const STALE_PROJECTION_RETRY_GAP: Duration = Duration::from_millis(50);

/// Fixed `nono_security` text when a stale projection (the receipt
/// projection or the agent record) outlived the bounded removal at reconcile
/// (no contents, no path, no file name).
const STALE_PROJECTION_WARNING: &str = "a stale projection (receipt or agent record) could not be \
     removed after a refused launch; the chain's last record is authoritative and the guard \
     retries at finish";

/// Remove a projection that no longer states what happened (a `Ran` receipt
/// projection or an agent record after a refusal). Plan 126.1-52
/// (R4-B-WR-04), extended to the agent record by plan 126.1-66 (R5-C-WR-01):
/// an AV/EDR scanner or a same-user reader may hold a freshly written file
/// open without FILE_SHARE_DELETE, so the removal is retried
/// [`STALE_PROJECTION_ATTEMPTS`] times, [`STALE_PROJECTION_RETRY_GAP`] apart.
/// Returns `true` once the file is absent (an already-absent file counts).
/// Never logs, so it is safe on the guard's quiet console path; never reads
/// the file, so it can never leak its contents. This is the only way either
/// projection is removed after a refusal.
///
/// Plan 126.1-84 (R6-C-WR-01): `abort_sleeps` is read before every pause.
/// Once it returns `true` (a console close event is running against the OS
/// deadline) no further pause is taken and the removal gives up after the
/// attempt already made, so each file is attempted at least once and at most
/// one pause already in progress is spent. The reconcile passes `|| false`.
pub(super) fn remove_stale_projection_bounded(
    path: &Path,
    abort_sleeps: &dyn Fn() -> bool,
) -> bool {
    for attempt in 0..STALE_PROJECTION_ATTEMPTS {
        if attempt > 0 {
            if abort_sleeps() {
                return false;
            }
            std::thread::sleep(STALE_PROJECTION_RETRY_GAP);
        }
        match std::fs::remove_file(path) {
            Ok(()) => return true,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return true,
            Err(_) => {
                // Plan 126.1-66 (R5-C-IN-11): the held-file tests release
                // their holder here, after the first failed attempt, instead
                // of after a wall-clock delay. Not compiled outside tests.
                #[cfg(test)]
                stale_removal_test_hook::after_failed_attempt(attempt);
            }
        }
    }
    false
}

/// Plan 126.1-66 (R5-C-IN-11) test seam: a one-shot hook the held-file tests
/// install on their own thread; [`remove_stale_projection_bounded`] fires it
/// after its FIRST failed attempt (so the hook firing proves contention).
#[cfg(test)]
pub(super) mod stale_removal_test_hook {
    use std::cell::RefCell;

    thread_local! {
        static FIRST_FAILURE: RefCell<Option<Box<dyn FnOnce()>>> = const { RefCell::new(None) };
        static FAILED_ATTEMPTS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    }

    /// Serialises every test that reaches a stale-projection `nono_security`
    /// callsite (reconcile or guard), in launch.rs and agent_session.rs; each
    /// reaches it inside `capture_logs` (plan 52 deviation 6).
    pub(crate) static STALE_WARNING_SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// Clears the hook (fired or not) when dropped.
    pub(crate) struct Installed(());

    impl Drop for Installed {
        fn drop(&mut self) {
            let leftover = FIRST_FAILURE.with(|h| h.borrow_mut().take());
            drop(leftover);
        }
    }

    /// Install `hook` for the current thread; it runs at most once.
    pub(crate) fn install(hook: Box<dyn FnOnce()>) -> Installed {
        FIRST_FAILURE.with(|h| *h.borrow_mut() = Some(hook));
        Installed(())
    }

    /// Plan 126.1-84: failed removal attempts on this thread since the last
    /// [`take_failed_attempts`] (the close-event tests count them).
    pub(crate) fn take_failed_attempts() -> u32 {
        FAILED_ATTEMPTS.with(|c| c.replace(0))
    }

    pub(super) fn after_failed_attempt(attempt: u32) {
        FAILED_ATTEMPTS.with(|c| c.set(c.get().saturating_add(1)));
        if attempt != 0 {
            return;
        }
        // Take the hook out before running it, so a hook that itself
        // reaches a removal cannot re-borrow the cell.
        let hook = FIRST_FAILURE.with(|h| h.borrow_mut().take());
        if let Some(hook) = hook {
            hook();
        }
    }
}

/// Undo or correct the projections: remove `<sid>.agent.json` and replace
/// `<sid>.receipt.json` with the `Refused` receipt bytes (when available).
/// Best effort; failures are logged without contents.
///
/// Plan 126.1-52 (R4-B-WR-04), plan 126.1-66 (R5-C-WR-01, R5-C-IN-02): no
/// projection that claims the session ran outlives a refusal, even while a
/// third party holds the file:
/// * the agent record is removed through [`remove_stale_projection_bounded`];
/// * the receipt projection is rewritten as `Refused`; when the rewrite fails
///   (or there are no Refused bytes) the stale projection is removed through
///   the same bounded removal, and, with Refused bytes, the Refused projection
///   is then written into the freed name (CREATE_NEW, final DACL);
/// * when either stale file survives, the session context is marked
///   `projection_stale` (the revoke guard retries both at finish) and ONE
///   fixed `nono_security` warning is emitted. When the receipt projection is
///   still stale or the Refused projection is still unwritten, the Refused
///   bytes are stored on the context so the guard can write them at finish.
pub(super) fn reconcile_agent_projections(
    ctx: &super::agent_session::AgentSessionContext,
    refused_bytes: Option<&[u8]>,
) {
    // The removals and the rename-replace below need the records unheld.
    ctx.release_record_hold();
    let agent_ok = remove_stale_projection_bounded(&ctx.dir.paths().agent, &|| false);
    let receipt = &ctx.dir.paths().receipt;
    // `refused_pending`: Refused bytes exist but no Refused projection is in
    // place yet (the guard must write them at finish).
    let (projection_ok, refused_pending) = match refused_bytes {
        Some(bytes) => match ctx.dir.rewrite_receipt_json(bytes) {
            Ok(()) => (true, false),
            Err(e) => {
                // Whatever the kind, the old (`Ran`) bytes are still in place:
                // fall through to the removal.
                tracing::warn!(
                    "refused receipt projection could not be written ({}); removing the stale \
                     projection instead",
                    e.kind().as_str()
                );
                if remove_stale_projection_bounded(receipt, &|| false) {
                    // R5-C-IN-02: the name is free; the Refused projection
                    // states what happened.
                    match ctx.dir.write_receipt_json(bytes) {
                        Ok(()) => (true, false),
                        Err(_) => {
                            tracing::warn!(
                                "refused receipt projection could not be written after the stale \
                                 projection was removed; the guard retries at finish"
                            );
                            (true, true)
                        }
                    }
                } else {
                    (false, true)
                }
            }
        },
        None => {
            // Plan 41 (R3-B-WR-01): no `Ran` projection may outlive a refusal.
            // The corrective record could not be chained, so the `Ran` bytes
            // written before the failure are false; remove them (the guard's
            // fallback re-emits a Refused record and projection if the sink
            // recovers). An already-absent file is fine.
            tracing::warn!("no refused receipt bytes available for the projection");
            (remove_stale_projection_bounded(receipt, &|| false), false)
        }
    };
    if refused_pending {
        if let Some(bytes) = refused_bytes {
            ctx.store_refused_projection(bytes.to_vec());
        }
        ctx.mark_projection_stale();
    }
    if !projection_ok || !agent_ok {
        ctx.mark_projection_stale();
        tracing::warn!(target: "nono_security", "{STALE_PROJECTION_WARNING}");
    }
}

/// `Proceed` for an agent session: publish the projections, or append the
/// corrective `Refused` record (via `emit_refused`), reconcile the files and
/// return the error so the caller terminates the suspended child.
fn publish_agent_projections_or_refuse(
    agent: &AgentGate<'_>,
    session_id: Option<&str>,
    ran_bytes: Option<&[u8]>,
    emit_refused: impl FnOnce() -> Option<Vec<u8>>,
) -> Result<()> {
    match write_agent_projections(agent, session_id, ran_bytes) {
        Ok(()) => Ok(()),
        Err(e) => {
            let refused = emit_refused();
            if refused.is_some() {
                agent.ctx.mark_refused_chained();
            }
            reconcile_agent_projections(agent.ctx, refused.as_deref());
            Err(agent_gate_error(format!(
                "could not publish the agent session files: {e}"
            )))
        }
    }
}

/// D-04: an enforcement-receipt emission failure ALWAYS produces a visible
/// record — never silent, regardless of which branch of
/// [`apply_startup_attestation_gate_with_sink_dir`]'s decision `match`
/// called it, and regardless of whether the caller ultimately uses this
/// function's `Result` for control flow. This function's only job is
/// deciding whether that record is a warning (session proceeds) or an
/// abort-worthy `Err` (machine policy's `require_receipts` is set).
///
/// `require_receipts_override`: `Some(bool)` bypasses the registry read
/// entirely with the given value — this is a TEST SEAM
/// (`HKLM\SOFTWARE\Policies\nono\RequireReceipts` is admin-write-only, so a
/// unit test cannot otherwise drive the `require_receipts=true` posture
/// deterministically). `None` (the production wrapper's only value) reads
/// `HKLM\SOFTWARE\Policies\nono\RequireReceipts` via its own single
/// `read_machine_egress_policy()` call, made ONLY on this failure path — not
/// on every launch, so the happy path carries zero added registry-read
/// latency (D-17's zero-startup-latency constraint). This is a deliberate,
/// narrowly-scoped SECOND read alongside `main.rs`'s own startup read
/// (`crates/nono/src/machine_policy.rs`'s module doc single-read discipline
/// governs ONE call per logical consumer, not one call process-wide; RF-13
/// — threading an already-resolved `MachineEgressPolicy` through this call
/// site instead — remains explicitly out of scope for this plan, per this
/// file's own RF-13 OPEN comment above).
fn record_receipt_write_outcome(
    cause: NonoError,
    require_receipts_override: Option<bool>,
) -> Result<()> {
    if require_receipts(require_receipts_override) {
        tracing::warn!(
            target: "nono_security::telemetry_degraded",
            "enforcement receipt emission failed and machine policy requires receipts \
             (RequireReceipts=1) — aborting this launch: {cause}"
        );
        return Err(NonoError::LayerAttestationFailed {
            layer: "EnforcementReceiptEmitter".to_string(),
            reason: format!("receipt sink write failed under require_receipts policy: {cause}"),
        });
    }

    tracing::warn!(
        target: "nono_security::telemetry_degraded",
        "enforcement receipt emission failed — proceeding with a downgraded evidentiary \
         claim (D-04): this session's outcome was not durably recorded to the receipt \
         sink: {cause}"
    );
    Ok(())
}

/// Whether machine policy requires receipts (`HKLM\SOFTWARE\Policies\nono\
/// RequireReceipts`), read only on a failure path. `Some(bool)` is the TEST
/// SEAM described on [`record_receipt_write_outcome`]; `None` reads the
/// policy.
///
/// A malformed/unreadable machine policy cannot prove receipts are NOT
/// required fleet-wide — treated the same way `MachineEgressPolicy`'s OWN
/// doc says a malformed `RequireReceipts` value itself must be treated
/// (abort, never a silent "off"): an admin who explicitly set this key
/// gets either the value they configured or a loud abort, never a value
/// quietly reinterpreted as "off". A read failure here, for whatever
/// reason, gets the same conservative treatment rather than letting an
/// unrelated policy-read error quietly relax the posture.
fn require_receipts(require_receipts_override: Option<bool>) -> bool {
    match require_receipts_override {
        Some(overridden) => overridden,
        None => match nono::read_machine_egress_policy() {
            Ok(Some(policy)) => policy.require_receipts,
            Ok(None) => false,
            Err(_) => true,
        },
    }
}

/// Plan 126.1-67 (R5-C-IN-03): the fixed `nono_security::telemetry_degraded`
/// text when a non-agent session's live chain file could not be held. The
/// gate DID write the record; this text never claims the outcome went
/// unrecorded. No path, no error text.
const CHAIN_HOLD_DEGRADED_WARNING: &str = "the live chain file could not be held; another \
     process may delete or replace it on a legacy sink";

/// Plan 126.1-67 (R5-C-IN-03): the D-04 posture of a failed chain-file hold
/// for a non-agent session, with its own message. Same decision as
/// [`record_receipt_write_outcome`]: degrade visibly, or abort under
/// `RequireReceipts`.
fn record_chain_hold_failure(
    cause: NonoError,
    require_receipts_override: Option<bool>,
) -> Result<()> {
    if require_receipts(require_receipts_override) {
        tracing::warn!(
            target: "nono_security::telemetry_degraded",
            "the live chain file could not be held and machine policy requires receipts \
             (RequireReceipts=1); aborting this launch"
        );
        return Err(NonoError::LayerAttestationFailed {
            layer: "EnforcementReceiptEmitter".to_string(),
            reason: format!("receipt chain hold failed under require_receipts policy: {cause}"),
        });
    }
    tracing::warn!(
        target: "nono_security::telemetry_degraded",
        "{CHAIN_HOLD_DEGRADED_WARNING}"
    );
    Ok(())
}

/// Phase 117 D-21 Warning-5 fix: derive `AttestationInput::wfp_preconfirmed`
/// from the already-computed pre-spawn WFP readiness result — `true` only
/// for `NetworkEnforcementGuard::WfpServiceManaged`. Both the
/// `FirewallRules` variant and `None` (no network restriction requested)
/// correctly fall through to `false`, which `attest_and_decide` only
/// escalates to `Abort` when the `WfpEgressFilters` row is actually
/// `expected: true` for the current arm. Factored into its own pure
/// function (no OS calls) so this mapping is unit-testable independent of a
/// real spawn.
///
/// Phase 117 review NR-04: this now reads the guard's recorded
/// `installed_filter_count` — the actual number the elevated
/// `nono-wfp-service` reported over its pre-spawn IPC — rather than the enum
/// discriminant. `AppliedLayers::wfp_egress_filters` reports COMPOSITION
/// (`mod.rs::wfp_composition_report`), this reports ENFORCEMENT EVIDENCE, and
/// the two are now sourced independently. While both were `matches!(guard,
/// WfpServiceManaged { .. })` the `(selected, not confirmed)` cell — the
/// row's entire deny direction — was unreachable from any value
/// `spawn_windows_child` could construct.
fn derive_wfp_preconfirmed(network_enforcement: Option<&NetworkEnforcementGuard>) -> bool {
    matches!(
        network_enforcement,
        Some(NetworkEnforcementGuard::WfpServiceManaged {
            installed_filter_count,
            ..
        }) if *installed_filter_count > 0
    )
}

/// Phase 118 review CR-01 gap-closure: build a full 13-row receipt census
/// from the SAME live probes [`apply_startup_attestation_gate_with_sink_dir`]
/// itself uses ([`attestation::census_from_entries`] over
/// [`layer_registry::all_entries`]), for `spawn_windows_child`'s terminal
/// exits that occur BEFORE that gate runs (`apply_process_handle_to_containment`
/// and `apply_resource_limits` failing) or immediately AFTER it has already
/// decided `Ran` (`resume_contained_process` failing). Every field this
/// function threads into [`attestation::AttestationInput`] is real,
/// currently-observable state (D-19) — never fabricated — so a row that
/// cannot be confirmed at the call site (e.g. `JobObjectContainment` when
/// `apply_process_handle_to_containment` itself just failed) classifies
/// `Unconfirmed`, exactly as a live probe of the real, un-contained process
/// should. Mirrors the broker's (`nono-shell-broker/src/main.rs`, the
/// `resumed == u32::MAX` branch) and the daemon's
/// (`agent_daemon/launch.rs`) established "build once from real state, reuse
/// for the corrective record" pattern — this is the `nono.exe` equivalent,
/// re-probed at each call site rather than cloned, since each of the three
/// exits observes the child at a different point in its containment
/// lifecycle and a stale, reused census would misdescribe it.
#[allow(clippy::too_many_arguments)]
fn census_for_pre_gate_refusal(
    process: HANDLE,
    containment_job: HANDLE,
    entry_path: layer_registry::EntryPath,
    token_arm: Option<WindowsTokenArm>,
    wfp_preconfirmed: bool,
    applied: layer_registry::AppliedLayers,
    expected_session_sid: Option<&str>,
    agent: Option<&super::agent_session::AgentSessionContext>,
) -> Vec<nono::LayerReceiptRow> {
    // Phase 126.1 plan 20 (B-WR-04): an agent session's refusal receipt must
    // never call the session non-agent. The row is expected, and its evidence
    // is the same enforcing-component rule the gate uses.
    let mut applied = applied;
    if agent.is_some() {
        applied.agent_key_injection = Some(true);
    }
    let input = attestation::AttestationInput {
        child_process: process,
        containment_job,
        entry_path,
        token_arm,
        wfp_preconfirmed,
        agent_key_confirmed: agent.is_some_and(agent_key_confirmed_from),
        applied,
        expected_session_sid,
        // D-26: no CLI-flag or machine-policy tightening at this gap-closure
        // call site, matching `apply_startup_attestation_gate_with_sink_dir`'s
        // own RF-13-OPEN empty slices exactly (see that function's comment).
        required_layers_override: &[],
        machine_required_layers: &[],
    };
    attestation::census_from_entries(layer_registry::all_entries(), &input)
}

/// Phase 118 review CR-01 gap-closure: emit a best-effort `Refused` receipt
/// at one of `spawn_windows_child`'s three previously-silent terminal exits,
/// using [`census_for_pre_gate_refusal`]. Best-effort (`let _ =`) by design —
/// matching every other emission site in this file: the caller's own
/// fail-closed decision (terminate the suspended child, propagate the
/// original `Err`) must never be masked by a receipt-write failure
/// (critical_repo_constraints #5). This is deliberately NOT routed through
/// `record_receipt_write_outcome`'s `require_receipts`-abort posture — these
/// three exits are already aborting the launch for an unrelated reason, and
/// a receipt-emission failure piled on top of an already-fatal error would
/// only produce a more confusing error message, never a materially different
/// outcome.
#[allow(clippy::too_many_arguments)]
fn emit_pre_gate_refusal_receipt(
    process: HANDLE,
    containment_job: HANDLE,
    entry_path: layer_registry::EntryPath,
    token_arm: Option<WindowsTokenArm>,
    wfp_preconfirmed: bool,
    applied: layer_registry::AppliedLayers,
    expected_session_sid: Option<&str>,
    session_id: Option<&str>,
    agent: Option<&super::agent_session::AgentSessionContext>,
) {
    // Phase 118 review CR-04: `resolve_sink_dir` is now fallible. This whole
    // function is already best-effort (see its own doc), so a resolution
    // failure here degrades to a visible warning and no receipt — never a
    // panic, never a fabricated path — rather than reaching for `?` (this
    // function returns nothing to propagate to).
    let Ok(sink_dir) = crate::receipt_sink::resolve_sink_dir() else {
        tracing::warn!(
            "receipt_sink: could not resolve a trustworthy sink directory — skipping this \
             best-effort corrective refusal receipt"
        );
        return;
    };
    emit_pre_gate_refusal_receipt_in(
        &sink_dir,
        process,
        containment_job,
        entry_path,
        token_arm,
        wfp_preconfirmed,
        applied,
        expected_session_sid,
        session_id,
        agent,
    );
}

/// [`emit_pre_gate_refusal_receipt`] with the sink directory supplied (the
/// seam the plan 30 tests use). Records the REAL pid of `process` and the
/// run's token arm; marks the session context as having chained a `Refused`
/// record when the chain write succeeded.
#[allow(clippy::too_many_arguments)]
fn emit_pre_gate_refusal_receipt_in(
    sink_dir: &Path,
    process: HANDLE,
    containment_job: HANDLE,
    entry_path: layer_registry::EntryPath,
    token_arm: Option<WindowsTokenArm>,
    wfp_preconfirmed: bool,
    applied: layer_registry::AppliedLayers,
    expected_session_sid: Option<&str>,
    session_id: Option<&str>,
    agent: Option<&super::agent_session::AgentSessionContext>,
) {
    let census = census_for_pre_gate_refusal(
        process,
        containment_job,
        entry_path,
        token_arm,
        wfp_preconfirmed,
        applied,
        expected_session_sid,
        agent,
    );
    // SAFETY: `GetProcessId` has no preconditions beyond `process` being a
    // valid `HANDLE` value (see the identical call's SAFETY comment in
    // `apply_startup_attestation_gate_with_sink_dir`, above).
    let pid = unsafe { GetProcessId(process) };
    // Plan 41 (R3-B-WR-01): a process exists for this refusal; if the chain
    // write below fails, the guard's fallback must name it.
    if let Some(ctx) = agent {
        ctx.set_post_spawn_pid(pid);
    }
    let refused_bytes = emit_enforcement_receipt_bytes(
        sink_dir,
        census,
        session_id,
        expected_session_sid,
        pid,
        entry_path,
        token_arm,
        nono::SessionOutcome::Refused,
        // No test seam needed here — this call site is unreachable from
        // this file's gate-level unit tests (they exercise
        // `apply_startup_attestation_gate_with_sink_dir` directly, never
        // `spawn_windows_child`'s Win32 spawn cascade), so there is no
        // `require_receipts` posture to drive deterministically. Best-effort
        // regardless (see this function's own doc), so the override value is
        // moot in production too.
        None,
    )
    .ok()
    .flatten();
    // Phase 126.1 REQ-END-20: an agent session that did not resume leaves no
    // agent record and a `Refused` (never `Ran`) receipt projection.
    if let Some(ctx) = agent {
        // Plan 30 (R2-B-IN-06): the chain holds a Refused record from here on,
        // whether or not the projection rewrite below succeeds.
        if refused_bytes.is_some() {
            ctx.mark_refused_chained();
        }
        reconcile_agent_projections(ctx, refused_bytes.as_deref());
    }
}

/// Phase 126.1 D-07: the receipt for an agent session whose key mint was
/// refused BEFORE any process existed. No process was created, so this is
/// the only refusal receipt that may carry `pid == 0`; a refusal after
/// `CreateProcess` records the real pid (plan 30, R2-B-WR-02).
///
/// There is no child and no job, so both handles are null (every live probe
/// then classifies `Unconfirmed`, the honest answer), `pid` is 0, the entry
/// path is `DirectCli` with no token arm, and the `AgentKeyInjection` row is
/// `Unconfirmed` (`agent_key_injection: Some(false)`, `agent_key_confirmed:
/// false`). `pid == 0` is valid only together with `Refused` (see
/// `nono::EnforcementReceipt::pid`).
///
/// Classification: the mint was refused, so the row is expected but its
/// evidence never existed: `Unconfirmed`, never `NotApplicable`.
fn build_unspawned_refusal_receipt(session_id: &str) -> nono::EnforcementReceipt {
    build_unspawned_receipt_with(session_id, Some(false), 0)
}

/// Phase 126.1 plan 20 (B-WR-05): the receipt for an agent session whose key
/// WAS minted but that was refused before any child was spawned (session
/// proxy start failure, a record path that is not UTF-8, any error in
/// `execute_sandboxed` before the spawn, the plan-18 arm refusal).
///
/// "Never spawned" is literal: no process was created. A refusal after a
/// process exists is recorded with its real pid and token arm by
/// [`emit_pre_gate_refusal_receipt`] (plan 30, R2-B-WR-02).
///
/// Classification: minted, never spawned, injection never observed by any
/// enforcing component for a running child: `Unconfirmed`
/// (`agent_key_injection: Some(true)`, `agent_key_confirmed: false`), never
/// `NotApplicable`. Same null handles, `pid == 0` and `Refused` outcome as
/// [`build_unspawned_refusal_receipt`].
fn build_unspawned_refusal_receipt_after_mint(
    session_id: &str,
    post_spawn_pid: Option<u32>,
) -> nono::EnforcementReceipt {
    build_unspawned_receipt_with(session_id, Some(true), post_spawn_pid.unwrap_or(0))
}

fn build_unspawned_receipt_with(
    session_id: &str,
    agent_key_injection: Option<bool>,
    pid: u32,
) -> nono::EnforcementReceipt {
    let entry_path = layer_registry::EntryPath::DirectCli;
    let applied = layer_registry::AppliedLayers {
        agent_key_injection,
        ..layer_registry::AppliedLayers::default()
    };
    let census = census_for_pre_gate_refusal(
        std::ptr::null_mut(),
        std::ptr::null_mut(),
        entry_path,
        None,
        false,
        applied,
        None,
        None,
    );
    attestation::build_enforcement_receipt(
        census,
        session_id.to_string(),
        pid,
        entry_path,
        None,
        nono::SessionOutcome::Refused,
    )
}

/// Write the pre-spawn `Refused` receipt for a failed agent-key mint.
///
/// Best effort by design (the launch is already refused, D-07): a sink
/// resolution or write failure is logged without secrets and never turns into
/// a second error. Deliberately NOT routed through
/// `apply_startup_attestation_gate` (no process to gate) and never writes a
/// `<session_id>.agent.json` (REQ-END-20: a refused session has no agent
/// record). When `session_dir` exists the same serialized receipt is also
/// written there as the child-readable `<session_id>.receipt.json` projection.
pub(super) fn emit_unspawned_refusal_receipt(session_id: &str, session_dir: Option<&SessionDir>) {
    let Ok(sink_dir) = crate::receipt_sink::resolve_sink_dir() else {
        tracing::warn!(
            "receipt_sink: could not resolve a trustworthy sink directory — skipping the \
             pre-spawn agent refusal receipt"
        );
        return;
    };
    emit_unspawned_refusal_receipt_in(&sink_dir, session_id, session_dir);
}

fn emit_unspawned_refusal_receipt_in(
    sink_dir: &Path,
    session_id: &str,
    session_dir: Option<&SessionDir>,
) {
    write_unspawned_receipt(
        sink_dir,
        session_id,
        session_dir,
        &build_unspawned_refusal_receipt(session_id),
    );
}

/// Phase 126.1 plan 20 (B-WR-05): write the `Refused` receipt for an agent
/// session whose key was minted but that ends with no receipt at all (the
/// revoke guard calls this through its refusal emitter before `.end.json`).
/// Best effort, like [`emit_unspawned_refusal_receipt`]; never writes an
/// agent record.
pub(super) fn emit_unspawned_refusal_receipt_after_mint(
    session_id: &str,
    session_dir: Option<&SessionDir>,
    post_spawn_pid: Option<u32>,
) {
    let Ok(sink_dir) = crate::receipt_sink::resolve_sink_dir() else {
        tracing::warn!(
            "receipt_sink: could not resolve a trustworthy sink directory — skipping the \
             post-mint agent refusal receipt"
        );
        return;
    };
    emit_unspawned_refusal_receipt_after_mint_in(
        &sink_dir,
        session_id,
        session_dir,
        post_spawn_pid,
    );
}

/// `post_spawn_pid`: `Some(pid)` when a process existed (plan 41,
/// R3-B-WR-01): the record is then a post-spawn refusal naming that pid
/// instead of the pid-0 never-spawned record.
fn emit_unspawned_refusal_receipt_after_mint_in(
    sink_dir: &Path,
    session_id: &str,
    session_dir: Option<&SessionDir>,
    post_spawn_pid: Option<u32>,
) {
    write_unspawned_receipt(
        sink_dir,
        session_id,
        session_dir,
        &build_unspawned_refusal_receipt_after_mint(session_id, post_spawn_pid),
    );
}

/// Chain `receipt`, then (only when the chain record was written) write the
/// same serialized bytes as the `<sid>.receipt.json` projection. Plan 20
/// (B-CR-02 class): a projection is defined as the bytes hashed into the
/// chain, so none is written for a chain record that does not exist.
fn write_unspawned_receipt(
    sink_dir: &Path,
    session_id: &str,
    session_dir: Option<&SessionDir>,
    receipt: &nono::EnforcementReceipt,
) {
    let chained = crate::receipt_sink::ensure_sink_guarded(sink_dir, None, None)
        .and_then(|()| crate::receipt_sink::ReceiptWriter::new(session_id.to_string(), sink_dir))
        .and_then(|writer| writer.write_receipt(receipt));
    if let Err(e) = chained {
        tracing::warn!(
            target: "nono_security::telemetry_degraded",
            "pre-spawn agent refusal receipt was not durably recorded (no projection \
             written): {e}"
        );
        return;
    }
    if let Some(dir) = session_dir {
        match serde_json::to_vec(receipt) {
            Ok(bytes) => {
                if let Err(e) = dir.write_receipt_json(&bytes) {
                    tracing::warn!("pre-spawn agent refusal receipt projection not written: {e}");
                }
            }
            Err(e) => tracing::warn!("pre-spawn agent refusal receipt not serializable: {e}"),
        }
    }
}

/// `pid == 0` is legal only for a `Refused` receipt of a never-spawned session.
#[cfg(test)]
fn receipt_pid_invariant_holds(receipt: &nono::EnforcementReceipt) -> bool {
    receipt.pid != 0 || receipt.outcome == nono::SessionOutcome::Refused
}

// Phase 117 Plan 10 added the `network_enforcement` parameter (Warning-5
// fix), pushing this function's arity to 8 — matches the existing
// `execute_supervised` precedent (`mod.rs`) for a Windows launch-path
// function whose parameter count is inherent to how much per-launch state
// the suspended-spawn cascade genuinely needs.
#[allow(clippy::too_many_arguments)]
pub(super) fn spawn_windows_child(
    config: &ExecConfig<'_>,
    launch_program: &Path,
    containment: &ProcessContainment,
    cmd_args: &[std::ffi::OsString],
    pty: Option<&pty_proxy::PtyPair>,
    limits: &crate::launch_runtime::ResourceLimits,
    session_id: Option<&str>,
    // Phase 117 D-21 Warning-5 fix: the already-computed pre-spawn WFP
    // readiness result (`prepare_network_enforcement`, `mod.rs:484`) — both
    // `mod.rs` call sites (`execute_direct`, `execute_supervised`) pass
    // `prepared._network_enforcement.as_ref()`. Never re-derived here.
    network_enforcement: Option<&NetworkEnforcementGuard>,
    // Phase 117 review CR-09: the per-launch layer-application facts
    // `prepare_live_windows_launch` already knows (which guards it
    // constructed, which network backend it resolved). Made `mut` here so
    // the broker-Authenticode row — decided inside this function, after the
    // arm is known — can be recorded on the same value.
    applied_layers: layer_registry::AppliedLayers,
) -> Result<(WindowsSupervisedChild, Option<DetachedStdioPipes>)> {
    let mut applied_layers = applied_layers;
    let env_pairs = build_child_env(config)?;
    let mut environment_block = build_windows_environment_block(&env_pairs);

    // Phase 117-27 WR-16: record this launch's own granted filesystem paths
    // once, before `apply_startup_attestation_gate` is ever reachable, so
    // `cli_bootstrap::log_target_is_private()` can check a `--log-file`
    // target against the paths this very launch grants the confined child.
    let granted_fs_caps = config.caps.fs_capabilities();
    crate::cli_bootstrap::set_granted_read_paths(
        granted_fs_caps.iter().map(|c| c.resolved.clone()).collect(),
    );

    // Phase 118 review CR-05 gap-closure: construct this session's
    // `SinkSidGuard` up front, BEFORE the first receipt-emission call site
    // below could apply the sink's DENY ACE for `config.session_sid`
    // (`apply_process_handle_to_containment`'s failure branch, a few lines
    // down, is the earliest one). Declared as a local so Rust's ownership
    // model reverts it automatically on EVERY early `return Err(...)` in
    // this function (the confined child never runs, or was already
    // terminated, on every such path — see `SinkSidGuard`'s "session
    // lifetime, not call lifetime" doc). Once the process exists it is
    // moved into the `ProcessContainment` (plan 41, R3-B-WR-03), which keeps
    // it alive until the job is empty.
    //
    // `None` when no session SID was minted for this launch, or when the
    // sink directory cannot be resolved right now — in the latter case
    // nothing will ever be applied for this launch's own SID either (every
    // emission call site below resolves the identical sink directory), so
    // there is nothing this guard would need to revoke.
    let sink_sid_guard: Option<crate::receipt_sink::SinkSidGuard> =
        config.session_sid.as_deref().and_then(|sid| {
            crate::receipt_sink::resolve_sink_dir()
                .ok()
                .map(|dir| crate::receipt_sink::SinkSidGuard::new(dir, sid.to_string()))
        });

    // Bind each potential holder to a named local so its Drop does NOT run
    // until after CreateProcess{AsUser}W uses the raw HANDLE. Previously,
    // `?.h_token` / `?.raw()` returned a raw HANDLE from a temporary which
    // dropped (closing the handle) before it was passed to the Win32 API,
    // yielding ERROR_INVALID_HANDLE (6).
    let _restricted_holder: Option<restricted_token::RestrictedToken>;
    let _low_integrity_holder: Option<nono::OwnedHandle>;
    // On the Windows detached launch path, the WRITE_RESTRICTED + session-SID
    // token combines with DETACHED_PROCESS + no-PTY to trigger STATUS_DLL_INIT_FAILED
    // (0xC0000142) in console-application grandchildren. The only configuration that
    // initializes the loader cleanly is a null token. Kernel-level network enforcement
    // falls back to AppID-based WFP filtering; per-session SID WFP is not available
    // on this path. See .planning/debug/resolved/windows-supervised-exec-cascade.md.
    //
    // Phase 30 D-01: When PTY is allocated (interactive `nono shell`), the cascade
    // uses a Low-IL primary token instead of WRITE_RESTRICTED + session-SID. The
    // WRITE_RESTRICTED + ConPTY combination triggers STATUS_DLL_INIT_FAILED
    // (0xC0000142) — same class of bug Phase 15 hit on the detached path with
    // DETACHED_PROCESS. Mandatory-label NO_WRITE_UP enforces write-deny because
    // Low-IL subjects do not dominate Medium-IL files (MIC pre-DACL kernel check).
    // Per-session WFP differentiation via FWPM_CONDITION_ALE_USER_ID is waived
    // on this path (falls back to AppID-based filtering, same as Phase 15
    // detached-path waiver). See .planning/phases/30-windows-nono-shell-architecture/30-CONTEXT.md.
    let is_windows_detached_launch = is_windows_detached_launch();
    // Phase 126.1 plan 18: the sole arm decision. An agent session on an
    // unmeasured arm is refused here, before any token or process exists;
    // the agent guard's Drop revokes the minted key on this early return.
    let arm = resolve_spawn_arm(
        is_windows_detached_launch,
        pty.is_some(),
        config.session_sid.is_some(),
        should_use_low_integrity_windows_launch(config.caps),
        config.prefers_low_il_broker,
        config.agent_session.is_some(),
    )?;

    // Phase 117 D-21 (Blocker-1 resolution, Task 2): tell nono-shell-broker.exe
    // which layers it must itself confirm active before resuming its own
    // suspended grandchild. This is the ONLY code path through which a
    // `(EntryPath::Broker, ...)` row's expectancy reaches a decision —
    // `attest_and_decide` is never called with `EntryPath::Broker` (the
    // broker is a separate binary with no access to `layer_registry`). Only
    // set for the two arms that actually spawn the broker.
    if matches!(
        arm,
        WindowsTokenArm::BrokerLaunch | WindowsTokenArm::BrokerLaunchNoPty
    ) {
        // Phase 117 review CR-03.1: arm-scoped — the PTY shape creates no
        // AppContainer, so it must not be asked to attest one.
        let broker_required_layers =
            attestation::required_layers_for_broker(layer_registry::all_entries(), arm);
        // Phase 118 Plan 06 (D-27): the sibling `NONO_BROKER_NOT_APPLICABLE_LAYERS`
        // channel, so the broker's own 13-row receipt census can classify
        // every row it does not itself have to confirm, without a
        // hardcoded third copy of registry knowledge.
        let broker_not_applicable_layers: String =
            attestation::required_not_applicable_for_broker(layer_registry::all_entries(), arm)
                .iter()
                .map(|id| format!("{id:?}"))
                .collect::<Vec<_>>()
                .join(",");
        let mut broker_env_pairs = env_pairs.clone();
        broker_env_pairs.push((
            attestation::BROKER_REQUIRED_LAYERS_ENV_VAR.to_string(),
            broker_required_layers,
        ));
        broker_env_pairs.push((
            attestation::BROKER_NOT_APPLICABLE_LAYERS_ENV_VAR.to_string(),
            broker_not_applicable_layers,
        ));
        // Phase 118 review CR-03: set the D-15 cross-binary correlation id
        // explicitly on the broker's environment, next to the two
        // wire-contract channels above. Nothing else in `nono-cli` sets
        // `NONO_SESSION_ID` outside the hook paths (`hook_runtime.rs`,
        // `hook_runtime_windows.rs`), so without this push the broker's own
        // `std::env::var("NONO_SESSION_ID").unwrap_or_default()`
        // (`nono-shell-broker/src/main.rs`) always reads empty. `session_id`
        // is "audit-correlation only; accept empty" per the house
        // convention `nono::supervisor::aipc_sdk` documents for this exact
        // env var name, so a `None` here is simply skipped rather than
        // failing the launch — the broker's own degrade behavior (IN-01)
        // governs what happens on the receiving end.
        if let Some(id) = session_id {
            broker_env_pairs.push(("NONO_SESSION_ID".to_string(), id.to_string()));
        }
        check_agent_env_final(config.agent_session.as_ref(), &broker_env_pairs)?;
        environment_block = build_windows_environment_block(&broker_env_pairs);
    }

    let h_token: HANDLE = match arm {
        WindowsTokenArm::Null => {
            _restricted_holder = None;
            _low_integrity_holder = None;
            std::ptr::null_mut()
        }
        WindowsTokenArm::WriteRestricted => {
            // Safe: the cascade reaches this arm only when config.session_sid.is_some(),
            // verified by select_windows_token_arm's has_session_sid input above.
            let sid = config.session_sid.as_ref().ok_or_else(|| {
                NonoError::SandboxInit(
                    "session_sid disappeared between gate decision and use".into(),
                )
            })?;
            let holder = restricted_token::create_restricted_token_with_sid(sid)?;
            let raw = holder.h_token;
            _restricted_holder = Some(holder);
            _low_integrity_holder = None;
            raw
        }
        WindowsTokenArm::LowIlPrimary => {
            // Phase 31 D-06: function moved to nono::create_low_integrity_primary_token
            let holder = nono::create_low_integrity_primary_token()?;
            let raw = holder.0;
            _low_integrity_holder = Some(holder);
            _restricted_holder = None;
            raw
        }
        WindowsTokenArm::BrokerLaunch => {
            // Phase 31 D-15: Broker spawns at caller's identity (Medium IL =
            // nono.exe's token), so h_token must be null on the downstream
            // CreateProcess* call. The broker self-degrades to Low IL inside
            // its own process via `nono::create_low_integrity_primary_token`
            // and spawns the actual sandboxed shell child. The actual
            // CreateProcessW(broker, ...) + PROC_THREAD_ATTRIBUTE_HANDLE_LIST
            // dispatch lives in the `if let Some(pty_pair) = pty` PTY branch
            // below — this match arm only owns the token (none) selection.
            _restricted_holder = None;
            _low_integrity_holder = None;
            std::ptr::null_mut()
        }
        WindowsTokenArm::BrokerLaunchNoPty => {
            // Phase 51 D-06: identical token selection to BrokerLaunch —
            // null h_token because the broker spawns at caller's identity
            // (Medium IL) and self-degrades to Low IL via
            // `nono::create_low_integrity_primary_token` internally.
            // The distinction from BrokerLaunch is at the spawn-wiring level
            // (Plan 51-03): anonymous-pipe stdio instead of ConPTY pipes.
            // Mandatory-label NO_WRITE_UP write-deny is preserved on the
            // Low-IL grandchild via MIC pre-DACL kernel check (REQ-WSRH-05).
            _restricted_holder = None;
            _low_integrity_holder = None;
            std::ptr::null_mut()
        }
    };
    // NOTE: do NOT re-wrap h_token in a fresh OwnedHandle — the holder above
    // already owns the close. A second wrapper would double-close on Drop.

    let launch_program = normalize_windows_launch_path(launch_program);
    let current_dir = normalize_windows_launch_path(config.current_dir);
    let application_name = path_to_u16_null_terminated(&launch_program);
    let mut command_line = build_command_line(&launch_program, cmd_args);
    let current_dir_u16 = path_to_u16_null_terminated(&current_dir);

    let mut process_info: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };

    // Phase 17: parent-end stdio handles for the Windows detached path.
    // Allocated lazily inside the non-PTY arm of `let created = ...` below;
    // declared here so it remains in scope for the post-CreateProcess
    // close_child_ends() call and the eventual return.
    let mut detached_stdio: Option<DetachedStdioPipes> = None;

    // Phase 31 D-01/D-15: BrokerLaunch path replaces the Phase 30 direct
    // PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE+CreateProcessAsUserW(low_il_token)
    // shape (which triggered STATUS_DLL_INIT_FAILED 0xC0000142 at CSRSS
    // console-attach time during KernelBase.dll DllMain). The broker spawns
    // at caller's identity (Medium IL), inherits ONLY the ConPTY pipe handles
    // via PROC_THREAD_ATTRIBUTE_HANDLE_LIST (D-02; capability-pipe handles
    // are NOT inheritable past nono.exe), self-degrades to Low IL via
    // `nono::create_low_integrity_primary_token`, and spawns the actual
    // sandboxed shell child. PoC validation: 2026-05-08 broker-pattern
    // PASSED on Windows test box (RESEARCH §1b A1 empirically validated).
    //
    // The legacy PSEUDOCONSOLE block (else-arm below) is preserved per D-15
    // as a structurally-unreachable fallback for the legacy LowIlPrimary
    // Direct path; it remains the only direct runtime exercise of the lifted
    // `nono::create_low_integrity_primary_token` via the
    // `low_integrity_primary_token_tests` module.
    let created = if let Some(pty_pair) = pty {
        if matches!(arm, WindowsTokenArm::BrokerLaunch) {
            // D-07: Resolve broker path as sibling of the running nono.exe.
            // No env-var override surface — env-poisoning attack rejected.
            // Plan 31-01 added `NonoError::BrokerNotFound { path }` for the
            // fail-fast structured error.
            let nono_exe = std::env::current_exe().map_err(|e| {
                NonoError::SandboxInit(format!(
                    "Failed to resolve current_exe for broker location: {e}"
                ))
            })?;
            let exe_dir = nono_exe.parent().ok_or_else(|| {
                NonoError::SandboxInit(format!(
                    "Failed to resolve parent dir for broker location: {}",
                    nono_exe.display()
                ))
            })?;
            let broker_path = exe_dir.join("nono-shell-broker.exe");
            if !broker_path.exists() {
                return Err(NonoError::BrokerNotFound { path: broker_path });
            }

            // Phase 32 D-32-11/13/14: Authenticode self-trust-anchor.
            // On every dispatch (no cache, D-32-14), require broker.exe's Authenticode
            // signer subject + thumbprint to match nono.exe's own. Fail-closed; no
            // escape hatch (D-32-12). Dev-build skip keys off the compile-time-baked
            // Cargo target root (R-B4 fix — not an attacker-forgeable path substring;
            // #[cfg(debug_assertions)] would false-trigger under cargo test --release).
            if !is_dev_build_layout(&nono_exe) {
                verify_broker_authenticode(&nono_exe, &broker_path)?;
                // CR-09: the gate ran fail-closed and passed. Under the
                // compile-time-baked dev-build-layout detector it stays
                // `None` (NotApplicable) — the layer is deliberately not
                // part of a dev-layout composition, which is a different
                // statement from "it should have run and did not".
                applied_layers.broker_authenticode_trust_gate = Some(true);
            } else {
                tracing::info!(
                    target: "broker_authenticode",
                    "skipping broker Authenticode verify: dev-build layout detected at {}",
                    nono_exe.display()
                );
            }

            // D-02: Mark ConPTY pipe handles inheritable BEFORE CreateProcessW;
            // unmark AFTER (so they don't accidentally leak into other spawns).
            // PtyPair shape per crates/nono-cli/src/pty_proxy_windows.rs:11-15:
            //   pub struct PtyPair {
            //       pub hpcon: HPCON,
            //       pub input_write: HANDLE,
            //       pub output_read: HANDLE,
            //   }
            // The two pipe HANDLEs (NOT hpcon — that is a pseudoconsole, not
            // a pipe) are the values HANDLE_LIST whitelists for inheritance.
            let inherit_handles: [HANDLE; 2] = [pty_pair.input_write, pty_pair.output_read];

            // Flip ConPTY pipe handles to inheritable. Track for cleanup
            // along the success AND error paths so they don't leak into
            // unrelated CreateProcess calls (T-31-17 mitigation).
            for h in &inherit_handles {
                let ok = unsafe {
                    // SAFETY: Each handle is owned by `pty_pair` and lives
                    // for at least the duration of this scope. Setting the
                    // inheritance flag is documented to succeed on a valid
                    // open handle. The matching unset call below restores
                    // the prior state on both success and error paths.
                    SetHandleInformation(*h, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT)
                };
                if ok == 0 {
                    let last = unsafe { GetLastError() };
                    // Best-effort revert on the partially-flipped handles
                    // before propagating the error (defense-in-depth).
                    for cleanup_h in &inherit_handles {
                        unsafe {
                            // SAFETY: same handle ownership rationale as above.
                            let _ = SetHandleInformation(*cleanup_h, HANDLE_FLAG_INHERIT, 0);
                        }
                    }
                    return Err(NonoError::SandboxInit(format!(
                        "SetHandleInformation(HANDLE_FLAG_INHERIT) failed (error={last})"
                    )));
                }
            }

            // Build PROC_THREAD_ATTRIBUTE_HANDLE_LIST for nono.exe → broker.
            let mut attr_size: usize = 0;
            unsafe {
                // SAFETY: First call with null list queries required size
                // (Win32 idiom). The probe always returns 0 with
                // ERROR_INSUFFICIENT_BUFFER; we don't read the return value.
                InitializeProcThreadAttributeList(std::ptr::null_mut(), 1, 0, &mut attr_size);
            }
            let mut attr_buf = vec![0u8; attr_size];
            let attr_list: LPPROC_THREAD_ATTRIBUTE_LIST =
                attr_buf.as_mut_ptr() as LPPROC_THREAD_ATTRIBUTE_LIST;
            let ok = unsafe {
                // SAFETY: `attr_list` points into `attr_buf` sized by the
                // probe call above for exactly one attribute slot.
                InitializeProcThreadAttributeList(attr_list, 1, 0, &mut attr_size)
            };
            if ok == 0 {
                let last = unsafe { GetLastError() };
                // Cleanup inheritance flags before propagating.
                for h in &inherit_handles {
                    unsafe {
                        // SAFETY: handle ownership rationale as above.
                        let _ = SetHandleInformation(*h, HANDLE_FLAG_INHERIT, 0);
                    }
                }
                return Err(NonoError::SandboxInit(format!(
                    "InitializeProcThreadAttributeList failed (error={last})"
                )));
            }
            let ok = unsafe {
                // SAFETY: `attr_list` initialized above; `inherit_handles`
                // outlives the UpdateProcThreadAttribute call (still in
                // scope through the CreateProcessW call below).
                UpdateProcThreadAttribute(
                    attr_list,
                    0,
                    PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
                    inherit_handles.as_ptr() as *mut _,
                    std::mem::size_of_val(&inherit_handles[..]),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                )
            };
            if ok == 0 {
                let last = unsafe { GetLastError() };
                unsafe {
                    // SAFETY: `attr_list` initialized above; safe to release.
                    DeleteProcThreadAttributeList(attr_list);
                }
                for h in &inherit_handles {
                    unsafe {
                        // SAFETY: handle ownership rationale as above.
                        let _ = SetHandleInformation(*h, HANDLE_FLAG_INHERIT, 0);
                    }
                }
                return Err(NonoError::SandboxInit(format!(
                    "UpdateProcThreadAttribute(HANDLE_LIST) failed (error={last})"
                )));
            }

            // Build broker command line per D-08 contract (Plan 31-02 parses):
            //   "<broker_exe>" --shell "<launch_program>" \
            //     --shell-arg "<arg>"... \
            //     --inherit-handle 0x<input_hex> --inherit-handle 0x<output_hex> \
            //     --cwd "<cwd>"
            let mut broker_args: Vec<std::ffi::OsString> = Vec::new();
            broker_args.push(std::ffi::OsString::from("--shell"));
            broker_args.push(launch_program.as_os_str().to_owned());
            for a in cmd_args {
                broker_args.push(std::ffi::OsString::from("--shell-arg"));
                broker_args.push(a.clone());
            }
            for h in &inherit_handles {
                broker_args.push(std::ffi::OsString::from("--inherit-handle"));
                broker_args.push(std::ffi::OsString::from(format!("0x{:016x}", *h as usize)));
            }
            broker_args.push(std::ffi::OsString::from("--cwd"));
            broker_args.push(current_dir.as_os_str().to_owned());
            push_broker_receipt_sink_base_arg(&mut broker_args);

            let mut broker_command_line = build_broker_command_line(&broker_path, &broker_args);
            let broker_application_name = path_to_u16_null_terminated(&broker_path);

            let mut startup_info_ex: STARTUPINFOEXW = unsafe {
                // SAFETY: STARTUPINFOEXW is a plain Win32 FFI struct;
                // zero-init is documented in the Win32 SDK.
                std::mem::zeroed()
            };
            startup_info_ex.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
            startup_info_ex.lpAttributeList = attr_list;
            let lp_startup_info = &startup_info_ex.StartupInfo as *const STARTUPINFOW;

            // CreateProcessW (NOT AsUserW) — broker runs at caller's identity
            // (Medium IL = nono.exe's token). dwCreationFlags: CREATE_SUSPENDED
            // + CREATE_UNICODE_ENVIRONMENT + EXTENDED_STARTUPINFO_PRESENT.
            // bInheritHandles=1 because HANDLE_LIST gates the actual inherited
            // set (only the two ConPTY pipe handles flipped inheritable above).
            let created_local = unsafe {
                // SAFETY: All pointers are valid for the duration of the call.
                // The startup struct uses EXTENDED_STARTUPINFO_PRESENT which
                // matches the STARTUPINFOEXW layout we initialized.
                CreateProcessW(
                    broker_application_name.as_ptr(),
                    broker_command_line.as_mut_ptr(),
                    std::ptr::null(),
                    std::ptr::null(),
                    1, // bInheritHandles=TRUE; HANDLE_LIST gates which handles inherit.
                    CREATE_SUSPENDED | CREATE_UNICODE_ENVIRONMENT | EXTENDED_STARTUPINFO_PRESENT,
                    environment_block.as_mut_ptr() as *mut _,
                    current_dir_u16.as_ptr(),
                    lp_startup_info,
                    &mut process_info,
                )
            };

            unsafe {
                // SAFETY: `attr_list` initialized above; safe to release
                // after CreateProcessW (the kernel has copied the relevant
                // attribute data into the new process's PEB).
                DeleteProcThreadAttributeList(attr_list);
            }

            // T-31-17 mitigation: unmark the ConPTY pipe handles non-inheritable
            // on BOTH success and failure paths so subsequent CreateProcess
            // calls in the supervisor don't accidentally leak them.
            for h in &inherit_handles {
                unsafe {
                    // SAFETY: handle ownership rationale as above.
                    let _ = SetHandleInformation(*h, HANDLE_FLAG_INHERIT, 0);
                }
            }

            created_local
        } else {
            // Phase 30 LEGACY path (structurally unreachable today but
            // preserved per D-15 fallback): direct Low-IL primary token spawn
            // with PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE. Kept verbatim from
            // pre-Plan-31-03 source.
            let mut attr_size: usize = 0;
            unsafe {
                // SAFETY: First call with a null list queries the required buffer size.
                InitializeProcThreadAttributeList(std::ptr::null_mut(), 1, 0, &mut attr_size);
            }

            let mut attr_buf = vec![0u8; attr_size];
            let attr_list: LPPROC_THREAD_ATTRIBUTE_LIST =
                attr_buf.as_mut_ptr() as LPPROC_THREAD_ATTRIBUTE_LIST;

            let ok = unsafe {
                // SAFETY: `attr_list` points to `attr_buf`, which was sized by the
                // probe call immediately above for exactly one attribute.
                InitializeProcThreadAttributeList(attr_list, 1, 0, &mut attr_size)
            };
            if ok == 0 {
                return Err(NonoError::SandboxInit(format!(
                    "InitializeProcThreadAttributeList failed (error={})",
                    unsafe { GetLastError() }
                )));
            }

            let hpcon_value = pty_pair.hpcon;
            let ok = unsafe {
                // SAFETY: `attr_list` is initialized above and `hpcon_value` remains
                // valid for the duration of process creation.
                UpdateProcThreadAttribute(
                    attr_list,
                    0,
                    PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize,
                    std::ptr::addr_of!(hpcon_value) as *mut _,
                    size_of::<windows_sys::Win32::System::Console::HPCON>(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                )
            };
            if ok == 0 {
                unsafe {
                    // SAFETY: `attr_list` was initialized successfully above.
                    DeleteProcThreadAttributeList(attr_list);
                }
                return Err(NonoError::SandboxInit(format!(
                    "UpdateProcThreadAttribute (PSEUDOCONSOLE) failed (error={})",
                    unsafe { GetLastError() }
                )));
            }

            let mut startup_info_ex: STARTUPINFOEXW = unsafe {
                // SAFETY: STARTUPINFOEXW is a plain Win32 FFI struct; zero-init is valid.
                std::mem::zeroed()
            };
            startup_info_ex.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
            startup_info_ex.lpAttributeList = attr_list;

            let lp_startup_info = &startup_info_ex.StartupInfo as *const STARTUPINFOW;

            let created = if !h_token.is_null() {
                unsafe {
                    // SAFETY: All pointers are valid for the duration of the call and
                    // EXTENDED_STARTUPINFO_PRESENT matches the provided startup struct.
                    CreateProcessAsUserW(
                        h_token,
                        application_name.as_ptr(),
                        command_line.as_mut_ptr(),
                        std::ptr::null(),
                        std::ptr::null(),
                        0,
                        CREATE_SUSPENDED
                            | CREATE_UNICODE_ENVIRONMENT
                            | EXTENDED_STARTUPINFO_PRESENT,
                        environment_block.as_mut_ptr() as *mut _,
                        current_dir_u16.as_ptr(),
                        lp_startup_info,
                        &mut process_info,
                    )
                }
            } else {
                unsafe {
                    // SAFETY: All pointers are valid for the duration of the call and
                    // EXTENDED_STARTUPINFO_PRESENT matches the provided startup struct.
                    CreateProcessW(
                        application_name.as_ptr(),
                        command_line.as_mut_ptr(),
                        std::ptr::null(),
                        std::ptr::null(),
                        0,
                        CREATE_SUSPENDED
                            | CREATE_UNICODE_ENVIRONMENT
                            | EXTENDED_STARTUPINFO_PRESENT,
                        environment_block.as_mut_ptr() as *mut _,
                        current_dir_u16.as_ptr(),
                        lp_startup_info,
                        &mut process_info,
                    )
                }
            };

            unsafe {
                // SAFETY: `attr_list` was initialized above and can now be released.
                DeleteProcThreadAttributeList(attr_list);
            }
            created
        }
    } else if matches!(arm, WindowsTokenArm::BrokerLaunchNoPty) {
        // === Phase 51 D-04: BrokerLaunchNoPty — non-PTY supervised broker spawn ===
        // Structural counterpart of the BrokerLaunch (PTY) arm above, for the
        // no-PTY supervised path. The broker spawns at caller's identity
        // (Medium IL = nono.exe's token, so h_token is null), inherits ONLY the
        // three anonymous-pipe child-end handles via
        // PROC_THREAD_ATTRIBUTE_HANDLE_LIST, self-degrades to Low IL via
        // `nono::create_low_integrity_primary_token`, and binds those three
        // handles as the grandchild's stdio (STARTF_USESTDHANDLES, Plan 51-02
        // `--no-pty`). Mandatory-label NO_WRITE_UP write-deny is preserved on
        // the Low-IL grandchild by the OS MIC pre-DACL kernel check
        // (REQ-WSRH-05). This replaces the WRITE_RESTRICTED + DETACHED_PROCESS
        // shape that triggered STATUS_DLL_INIT_FAILED (0xC0000142) — see
        // .planning/debug/resolved/claude-exe-dll-init-failed.md.
        let nono_exe = std::env::current_exe().map_err(|e| {
            NonoError::SandboxInit(format!(
                "Failed to resolve current_exe for broker location: {e}"
            ))
        })?;
        let exe_dir = nono_exe.parent().ok_or_else(|| {
            NonoError::SandboxInit(format!(
                "Failed to resolve parent dir for broker location: {}",
                nono_exe.display()
            ))
        })?;
        let broker_path = exe_dir.join("nono-shell-broker.exe");
        if !broker_path.exists() {
            return Err(NonoError::BrokerNotFound { path: broker_path });
        }

        // Phase 32 D-32-11/13/14: Authenticode self-trust-anchor — same
        // invariant as the BrokerLaunch arm (T-51C-04). Fail-closed; dev-build
        // skip keys off the compile-time-baked Cargo target root (R-B4 fix).
        if !is_dev_build_layout(&nono_exe) {
            verify_broker_authenticode(&nono_exe, &broker_path)?;
            // CR-09: see the PTY branch above.
            applied_layers.broker_authenticode_trust_gate = Some(true);
        } else {
            tracing::info!(
                target: "broker_authenticode",
                "skipping broker Authenticode verify: dev-build layout detected at {}",
                nono_exe.display()
            );
        }

        // D-04: anonymous-pipe stdio. The supervisor reads child stdout/stderr
        // from the parent-end handles (detached_stdio relay); the child-end
        // handles are the ones the broker — and thence the grandchild — inherit.
        let pipes = DetachedStdioPipes::create()?;
        // CR-01: merge the child's stderr into stdout. The supervisor relay
        // (supervisor.rs `start_logging`) drains ONLY `stdout_read`; `stderr_read`
        // is never read. Binding the child's stderr to a separate `stderr_write`
        // pipe would block the child once it fills the pipe buffer (and silently
        // drop stderr below that), deadlocking the broker's
        // `WaitForSingleObject(INFINITE)`. So the three positional stdio values
        // passed to the broker bind hStdOutput == hStdError == stdout_write,
        // mirroring the Phase 17 detached path (`hStdError = stdout_write`) and
        // the ConPTY merge. The stderr pipe pair is created but intentionally
        // unused (closed by `close_child_ends` / `Drop`).
        let child_stdio: [HANDLE; 3] = [pipes.stdin_read, pipes.stdout_write, pipes.stdout_write];
        // The UNIQUE inheritable child-end handles to flip + gate via the
        // HANDLE_LIST (stderr_write is NOT inherited under the merge).
        let gated_handles: [HANDLE; 2] = [pipes.stdin_read, pipes.stdout_write];

        // Flip child-end handles to inheritable BEFORE CreateProcessW; the
        // matching unflip below runs on success AND error paths so they do not
        // leak into unrelated supervisor spawns (T-31-17 / T-51C-03).
        for h in &gated_handles {
            let ok = unsafe {
                // SAFETY: each handle is owned by `pipes` and lives for the
                // duration of this scope. Setting the inheritance flag is
                // documented to succeed on a valid open handle; the matching
                // unset call below restores the prior state on all paths.
                SetHandleInformation(*h, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT)
            };
            if ok == 0 {
                let last = unsafe { GetLastError() };
                for cleanup_h in &gated_handles {
                    unsafe {
                        // SAFETY: same handle ownership rationale as above.
                        let _ = SetHandleInformation(*cleanup_h, HANDLE_FLAG_INHERIT, 0);
                    }
                }
                return Err(NonoError::SandboxInit(format!(
                    "SetHandleInformation(HANDLE_FLAG_INHERIT) failed (error={last})"
                )));
            }
        }

        // PROC_THREAD_ATTRIBUTE_HANDLE_LIST gating exactly the two unique pipe
        // handles (T-51C-03: capability-pipe / supervisor handles must NOT
        // inherit past nono.exe).
        let mut attr_size: usize = 0;
        unsafe {
            // SAFETY: First call with a null list queries the required size
            // (Win32 idiom); the probe returns 0 with ERROR_INSUFFICIENT_BUFFER.
            InitializeProcThreadAttributeList(std::ptr::null_mut(), 1, 0, &mut attr_size);
        }
        let mut attr_buf = vec![0u8; attr_size];
        let attr_list: LPPROC_THREAD_ATTRIBUTE_LIST =
            attr_buf.as_mut_ptr() as LPPROC_THREAD_ATTRIBUTE_LIST;
        let ok = unsafe {
            // SAFETY: `attr_list` points into `attr_buf`, sized by the probe
            // call above for exactly one attribute slot.
            InitializeProcThreadAttributeList(attr_list, 1, 0, &mut attr_size)
        };
        if ok == 0 {
            let last = unsafe { GetLastError() };
            for h in &gated_handles {
                unsafe {
                    // SAFETY: handle ownership rationale as above.
                    let _ = SetHandleInformation(*h, HANDLE_FLAG_INHERIT, 0);
                }
            }
            return Err(NonoError::SandboxInit(format!(
                "InitializeProcThreadAttributeList failed (error={last})"
            )));
        }
        let ok = unsafe {
            // SAFETY: `attr_list` initialized above; `gated_handles` outlives
            // the call (in scope through the CreateProcessW call below).
            UpdateProcThreadAttribute(
                attr_list,
                0,
                PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
                gated_handles.as_ptr() as *mut _,
                std::mem::size_of_val(&gated_handles[..]),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            let last = unsafe { GetLastError() };
            unsafe {
                // SAFETY: `attr_list` initialized above; safe to release.
                DeleteProcThreadAttributeList(attr_list);
            }
            for h in &gated_handles {
                unsafe {
                    // SAFETY: handle ownership rationale as above.
                    let _ = SetHandleInformation(*h, HANDLE_FLAG_INHERIT, 0);
                }
            }
            return Err(NonoError::SandboxInit(format!(
                "UpdateProcThreadAttribute(HANDLE_LIST) failed (error={last})"
            )));
        }

        // Broker command line — same D-08 contract as the BrokerLaunch arm,
        // plus the Plan 51-02 `--no-pty` flag so the broker binds the three
        // handles as the grandchild's stdio via STARTF_USESTDHANDLES instead of
        // a ConPTY.
        let mut broker_args: Vec<std::ffi::OsString> = Vec::new();
        broker_args.push(std::ffi::OsString::from("--shell"));
        broker_args.push(launch_program.as_os_str().to_owned());
        for a in cmd_args {
            broker_args.push(std::ffi::OsString::from("--shell-arg"));
            broker_args.push(a.clone());
        }
        broker_args.push(std::ffi::OsString::from("--no-pty"));
        for h in &child_stdio {
            broker_args.push(std::ffi::OsString::from("--inherit-handle"));
            broker_args.push(std::ffi::OsString::from(format!("0x{:016x}", *h as usize)));
        }
        // Plan 62-12 (F-62-UAT-05 redesign): pass the per-run AppContainer name
        // to the broker so it derives the package SID and spawns the confined
        // child as a per-run AppContainer (lowbox). The SAME name derives the
        // SAME package SID that scopes the WFP ALE_USER_ID filter (single source
        // — config.session_sid already carries that package SID string).
        //
        // FAIL-CLOSED: this arm is only reached when `prefers_low_il_broker &&
        // has_session_sid` (select_windows_token_arm), and execution_runtime
        // sets app_container_name alongside session_sid. ok_or_else makes the
        // invariant explicit and structurally prevents spawning a non-AppContainer
        // child if the field is ever None (e.g. future refactor). A missing name
        // must error rather than silently spawn an unmatched WFP child (silent
        // non-enforcement = worst outcome, debug D4c).
        let app_container_name = config.app_container_name.as_deref().ok_or_else(|| {
            NonoError::SandboxInit(
                "BrokerLaunchNoPty reached without app_container_name; \
                 refusing to spawn a non-AppContainer (unmatched WFP) child"
                    .into(),
            )
        })?;
        broker_args.push(std::ffi::OsString::from("--app-container-name"));
        broker_args.push(std::ffi::OsString::from(app_container_name));
        broker_args.push(std::ffi::OsString::from("--cwd"));
        broker_args.push(current_dir.as_os_str().to_owned());
        push_broker_receipt_sink_base_arg(&mut broker_args);

        let mut broker_command_line = build_broker_command_line(&broker_path, &broker_args);
        let broker_application_name = path_to_u16_null_terminated(&broker_path);

        let mut startup_info_ex: STARTUPINFOEXW = unsafe {
            // SAFETY: STARTUPINFOEXW is a plain Win32 FFI struct; zero-init is
            // documented in the Win32 SDK.
            std::mem::zeroed()
        };
        startup_info_ex.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        startup_info_ex.lpAttributeList = attr_list;
        let lp_startup_info = &startup_info_ex.StartupInfo as *const STARTUPINFOW;

        // CreateProcessW (NOT AsUserW) — broker runs at caller's identity
        // (Medium IL = nono.exe's token). bInheritHandles=1 because the
        // HANDLE_LIST gates the actual inherited set (only the three pipe
        // child-end handles flipped inheritable above).
        let created_local = unsafe {
            // SAFETY: all pointers are valid for the duration of the call;
            // EXTENDED_STARTUPINFO_PRESENT matches the STARTUPINFOEXW layout
            // initialized above.
            CreateProcessW(
                broker_application_name.as_ptr(),
                broker_command_line.as_mut_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                1, // bInheritHandles=TRUE; HANDLE_LIST gates which handles inherit.
                CREATE_SUSPENDED | CREATE_UNICODE_ENVIRONMENT | EXTENDED_STARTUPINFO_PRESENT,
                environment_block.as_mut_ptr() as *mut _,
                current_dir_u16.as_ptr(),
                lp_startup_info,
                &mut process_info,
            )
        };

        unsafe {
            // SAFETY: `attr_list` initialized above; safe to release after
            // CreateProcessW (the kernel has copied the attribute data into the
            // new process's PEB).
            DeleteProcThreadAttributeList(attr_list);
        }

        // T-51C-03: unflip the two unique child-end handles non-inheritable on
        // BOTH success and failure paths. The supervisor's copy of these child
        // ends is closed by the shared `close_child_ends()` call after
        // CreateProcess (below), once the broker holds its own inherited
        // duplicates.
        for h in &gated_handles {
            unsafe {
                // SAFETY: handle ownership rationale as above.
                let _ = SetHandleInformation(*h, HANDLE_FLAG_INHERIT, 0);
            }
        }

        detached_stdio = Some(pipes);
        created_local
    } else {
        // Phase 17 (ATCH-01): on the Windows detached path (no PTY,
        // NONO_DETACHED_LAUNCH=1), allocate three anonymous pipe pairs and
        // bind the child-end handles to STARTUPINFOW.hStd*. The PTY branch
        // above is unchanged — pipe + ConPTY are mutually exclusive at the
        // gate (RESEARCH.md A6 + supervised_runtime.rs:88-94 should_allocate_pty).
        detached_stdio = if pty.is_none() && is_windows_detached_launch {
            Some(DetachedStdioPipes::create()?)
        } else {
            None
        };

        let mut startup_info: STARTUPINFOW = unsafe {
            // SAFETY: STARTUPINFOW is a plain Win32 FFI struct; zero-init is valid.
            std::mem::zeroed()
        };
        startup_info.cb = size_of::<STARTUPINFOW>() as u32;

        if let Some(ref pipes) = detached_stdio {
            // D-04 + CONTEXT.md <specifics> line 127: merge stderr into stdout
            // for visual consistency with the PTY path. The kernel routes child
            // fd 1 and fd 2 writes through the same pipe write end; supported
            // by Win32 (RESEARCH.md A5). The unused stderr_write child end
            // is still closed by close_child_ends() / Drop.
            startup_info.dwFlags = STARTF_USESTDHANDLES;
            startup_info.hStdInput = pipes.stdin_read;
            startup_info.hStdOutput = pipes.stdout_write;
            startup_info.hStdError = pipes.stdout_write;
        }

        // CRITICAL: bInheritHandles MUST be 1 when STARTF_USESTDHANDLES is set
        // with inheritable handles (RESEARCH.md Pitfall 3 / A1). The PTY
        // branch passes 0 (uses PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE instead)
        // and stays at 0. Detached-stdio branch passes 1 — but only the three
        // child-end pipe handles are inheritable; parent ends were flipped
        // non-inheritable in DetachedStdioPipes::create() (threat T-17-08).
        let inherit_handles: BOOL = if detached_stdio.is_some() { 1 } else { 0 };

        if !h_token.is_null() {
            unsafe {
                // SAFETY: All pointers are valid for the duration of the call.
                CreateProcessAsUserW(
                    h_token,
                    application_name.as_ptr(),
                    command_line.as_mut_ptr(),
                    std::ptr::null(),
                    std::ptr::null(),
                    inherit_handles,
                    CREATE_SUSPENDED | CREATE_UNICODE_ENVIRONMENT,
                    environment_block.as_mut_ptr() as *mut _,
                    current_dir_u16.as_ptr(),
                    &startup_info,
                    &mut process_info,
                )
            }
        } else {
            unsafe {
                // SAFETY: All pointers are valid for the duration of the call.
                CreateProcessW(
                    application_name.as_ptr(),
                    command_line.as_mut_ptr(),
                    std::ptr::null(),
                    std::ptr::null(),
                    inherit_handles,
                    CREATE_SUSPENDED | CREATE_UNICODE_ENVIRONMENT,
                    environment_block.as_mut_ptr() as *mut _,
                    current_dir_u16.as_ptr(),
                    &startup_info,
                    &mut process_info,
                )
            }
        }
    };

    if created == 0 {
        return Err(NonoError::SandboxInit(format!(
            "Failed to launch Windows child process (error={})",
            unsafe { GetLastError() }
        )));
    }

    let process = OwnedHandle(process_info.hProcess);
    let thread = OwnedHandle(process_info.hThread);

    // Phase 17: close the supervisor's copy of the child-end pipe handles AFTER
    // CreateProcess succeeded (so the child holds its own duplicates) and BEFORE
    // ResumeThread (so the child observes EOF on stdin only when supervisor's
    // parent-end write handle closes later). RESEARCH.md Code Example 2,
    // Pitfall 3 ordering. No-op when detached_stdio is None.
    if let Some(ref mut pipes) = detached_stdio {
        // SAFETY: CreateProcess succeeded above; the child has its own duplicates
        // of the inheritable handles. close_child_ends is idempotent.
        unsafe {
            pipes.close_child_ends();
        }
    }

    // Phase 118 review CR-01: computed once, up front, so it is available to
    // the receipt census at every terminal exit below — including the two
    // that occur BEFORE `apply_startup_attestation_gate` (which previously
    // only computed this immediately before its own call, too late for the
    // two exits above it to use).
    let wfp_preconfirmed = derive_wfp_preconfirmed(network_enforcement);

    // Phase 126.1 plan 30 (R2-B-WR-02): every step between "the process
    // exists" and "the thread is resumed" lives in `finish_spawned_child`,
    // and this is the ONLY place its failure is handled. For an agent session
    // `refuse_spawned_child` chains one `Refused` record carrying the REAL
    // pid and token arm of the process that was created, and no `Ran`/never
    // spawned record can be written for it.
    //
    // Phase 126.1 plan 41 (R3-B-WR-03): the sink guard moves to the
    // containment here, before the gate can apply the sink DENY ACE and
    // before resume, with no fallible statement in between. From now on its
    // revoke waits for the job to empty: `release_session_guards` drains the
    // job whenever a record hold, a chain hold or this sink guard is present
    // (plan 126.1-76, R6-C-IN-01: the sink guard alone drains too, e.g. a
    // non-agent session whose chain write degraded under D-04).
    if let Some(guard) = sink_sid_guard {
        containment.attach_sink_sid_guard(guard);
    }
    let post_spawn = PostSpawn {
        config,
        containment,
        process: &process,
        thread: &thread,
        arm,
        wfp_preconfirmed,
        applied_layers,
        session_id,
        limits,
    };
    if let Err((stage, err)) = finish_spawned_child(&post_spawn) {
        refuse_spawned_child(&post_spawn, stage, &err);
        return Err(err);
    }

    Ok((
        WindowsSupervisedChild::Native {
            process,
            _thread: thread,
        },
        detached_stdio,
    ))
}

/// Everything the post-`CreateProcess` steps of [`spawn_windows_child`] need.
struct PostSpawn<'a, 'c> {
    config: &'a ExecConfig<'c>,
    containment: &'a ProcessContainment,
    process: &'a OwnedHandle,
    thread: &'a OwnedHandle,
    arm: WindowsTokenArm,
    wfp_preconfirmed: bool,
    applied_layers: layer_registry::AppliedLayers,
    session_id: Option<&'a str>,
    limits: &'a crate::launch_runtime::ResourceLimits,
}

/// Which post-spawn step failed (decides the refusal wording and whether a
/// non-agent session gets a corrective record).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum PostSpawnStage {
    Containment,
    Limits,
    Gate,
    ChainHold,
    HoldMissing,
    Resume,
}

impl PostSpawnStage {
    fn terminate_reason(self, err: &NonoError) -> String {
        match self {
            Self::Containment => "AssignProcessToJobObject failed".to_string(),
            Self::Limits => "apply_resource_limits failed".to_string(),
            Self::Gate => format!("startup self-attestation failed: {err}"),
            Self::ChainHold => "receipt chain hold failed".to_string(),
            Self::HoldMissing => "agent record hold missing".to_string(),
            Self::Resume => "ResumeThread failed".to_string(),
        }
    }
}

/// The steps from "the suspended process exists" to "it is resumed": job
/// assignment, resource limits, the attestation gate (which publishes the
/// agent projections), the record hold hand-off and `ResumeThread`.
///
/// Plan 30 contract: every exit of this function is an `Err((stage, error))`
/// built by `map_err` or `ok_or_else` and propagated with `?`; nothing in it
/// emits a record or terminates the process. The caller's single `Err` arm
/// ([`refuse_spawned_child`]) does both, so a new `?` added here cannot skip
/// the real-pid refusal record (`agent_refusal_truth_exit_discovery`).
fn finish_spawned_child(
    p: &PostSpawn<'_, '_>,
) -> std::result::Result<(), (PostSpawnStage, NonoError)> {
    apply_process_handle_to_containment(p.containment, p.process.raw())
        .map_err(|e| (PostSpawnStage::Containment, e))?;
    // Phase 16 RESL-01/02/04: apply the four resource-limit info classes BEFORE
    // ResumeThread so the child never runs with an uncapped Job Object.
    apply_resource_limits(p.containment, p.limits).map_err(|e| (PostSpawnStage::Limits, e))?;

    // Phase 126.1 plan 11: the agent inputs to the gate. The child read grants
    // go to the SIDs the child's access check can present: the AppContainer
    // package SID and the WRITE_RESTRICTED restricting SID (plan 08 spike).
    // `None` for every non-agent session. TokenArm selection is unchanged (D-15).
    let agent_gate = p.config.agent_session.as_ref().map(|ctx| AgentGate {
        ctx,
        child_read_sids: p
            .config
            .package_sid
            .iter()
            .chain(p.config.session_sid.iter())
            .cloned()
            .collect(),
        now_unix: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0),
    });

    // Phase 126.1 plan 76 (operator decision W6): a Low-IL arm runs only
    // beside a Hardened sink. Decided before the gate writes any record, at
    // the Gate stage, so the refusal handler terminates the suspended child.
    // The verdict's holds drop before the gate runs its own guard.
    low_il_arm_requires_hardened_sink(
        p.arm,
        crate::receipt_sink::resolve_sink_dir,
        held_sink_verdict_of,
    )
    .map_err(|e| (PostSpawnStage::Gate, e))?;

    // Phase 117 D-21 (CINT-02): startup self-attestation gate — attest the
    // real suspended child's token/job state before it ever resumes.
    let gate = apply_startup_attestation_gate(
        p.process.raw(),
        p.containment.job,
        layer_registry::EntryPath::DirectCli,
        Some(p.arm),
        p.wfp_preconfirmed,
        p.applied_layers,
        p.config.session_sid.as_deref(),
        p.session_id,
        agent_gate.as_ref(),
    )
    .map_err(|e| (PostSpawnStage::Gate, e))?;

    // Phase 126.1 plan 52 addendum (operator decision 2026-10-25): hold this
    // session's own live chain file without FILE_SHARE_DELETE from before
    // resume until the containment releases it, so the child cannot delete or
    // rename it (on a Legacy sink the WRITE_RESTRICTED token's restricted
    // pass never sees DELETE, plan 47). Plan 126.1-76 (R6-C-IN-02): the
    // gate reports whether it wrote the chain record.
    attach_session_chain_hold(p, gate.chain_written).map_err(|e| (PostSpawnStage::ChainHold, e))?;

    // Phase 126.1 plan 19: hand the gate's record hold on BEFORE resume. An
    // agent session without a hold is refused (fail closed).
    // Phase 126.1 plan 29 (R2-B-CR-02): the hold is attached to the
    // CONTAINMENT, not the child, so it outlives every process in the job.
    if let Some(ctx) = p.config.agent_session.as_ref() {
        let hold = ctx.take_record_hold().ok_or_else(|| {
            (
                PostSpawnStage::HoldMissing,
                agent_gate_error("the supervisor does not hold the agent session records"),
            )
        })?;
        p.containment.attach_record_hold(hold);
    }

    // Phase 118 review CR-01: the gate above already wrote a `Ran` receipt.
    // `resume_contained_process` fails closed on a `ResumeThread` failure, but
    // a failed resume means the child executed ZERO instructions, so the
    // `Ran` record on disk is false; the caller's Err arm appends a corrective
    // `Refused` record to the SAME per-session chain.
    resume_contained_process(p.process.raw(), p.thread.raw())
        .map_err(|e| (PostSpawnStage::Resume, e))?;
    Ok(())
}

/// Plan 126.1-52 addendum: the supervisor's handle on a session's own live
/// chain file. RAII: dropping it only closes the handle. Owned by
/// `ProcessContainment` (see `agent_hold_job_single_owner`).
///
/// Residual: another session's chain file, already closed, is not held; on a
/// Legacy sink a non-agent session's child can still delete it (contract
/// section 8). A hard kill of the supervisor closes the handle with it.
#[derive(Debug)]
pub(crate) struct ChainFileHold {
    _file: std::fs::File,
}

/// The single place the chain-file hold's share mode is chosen: READ and
/// WRITE sharing, so the writer's own reopen (a read to resume the chain, an
/// append) keeps working, and NO FILE_SHARE_DELETE, so every open that asks
/// for DELETE (delete, rename) fails with a sharing violation. The handle
/// itself has read access: an open with no data access takes no part in
/// share-mode checks.
///
/// Plan 126.1-77 (R6-B-WR-02): the open is [`nono::open_file_no_follow`], so
/// a file symlink, a junction or a directory at `<sid>.jsonl` is opened as
/// itself and refused through the handle; the hold never binds the target of
/// a link. A `NotFound` stays `NotFound`.
pub(super) fn open_chain_file_hold(path: &Path) -> std::io::Result<std::fs::File> {
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_GENERIC_READ, FILE_SHARE_READ, FILE_SHARE_WRITE,
    };
    nono::open_file_no_follow(path, FILE_GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE)
}

/// Hold `<sink_dir>\<session_id>.jsonl` (plan 126.1-52 addendum).
///
/// Plan 126.1-67 (R5-B-IN-02): the hold is bound to the file the gate wrote,
/// not only to its name. Through the HELD handle (no check-then-reopen
/// window) the file must have the protected chain-file shape
/// ([`crate::receipt_sink::check_chain_file_shape`]: owner the current user
/// or SYSTEM/Administrators, the exact protected DACL), and its last record's
/// `receipt.session_id` must be `session_id`. Identity is "protected shape +
/// session tail", not a file index (`file_index` is unstable on Rust 1.82).
/// A substitute file cannot come from the child (plan 126.1-76): the Low-IL
/// arms never run beside a sink that is not Hardened
/// ([`low_il_arm_requires_hardened_sink`]), and on a Legacy sink the
/// remaining arms are denied the create by the restricted-SID pass
/// (WriteRestricted) or by the absent package SID (AppContainer), both
/// measured in plan 75, with plan 74's Medium NO_WRITE_UP label as depth. So
/// a substitute comes from another user (foreign owner: refused) or an
/// administrator (trusted).
///
/// # Errors
///
/// `Err` when the session id is not filename-safe, the file cannot be opened
/// (for example it was never written) or read, its owner/DACL is not the
/// protected shape, or its last record does not name this session. The
/// errors never echo file contents.
pub(super) fn hold_session_chain_file(sink_dir: &Path, session_id: &str) -> Result<ChainFileHold> {
    use std::io::Read as _;
    let path = crate::receipt_sink::session_file_path(session_id, sink_dir)?;
    let mut file = open_chain_file_hold(&path).map_err(|e| {
        NonoError::Snapshot(format!(
            "receipt_sink: cannot hold the live chain file {}: {e}",
            path.display()
        ))
    })?;
    let sddl = nono::owner_dacl_sddl_of_file(&file, &path)?;
    let user = nono::current_user_sid_string()?;
    crate::receipt_sink::check_chain_file_shape(&sddl, &user).map_err(|reason| {
        NonoError::Snapshot(format!(
            "receipt_sink: refusing to hold the live chain file {}: its owner/DACL is not the \
             protected chain-file shape ({reason})",
            path.display()
        ))
    })?;
    let mut content = String::new();
    file.read_to_string(&mut content).map_err(|_| {
        NonoError::Snapshot(format!(
            "receipt_sink: cannot read the held live chain file {}",
            path.display()
        ))
    })?;
    if last_record_session_id(&content).as_deref() != Some(session_id) {
        return Err(NonoError::Snapshot(format!(
            "receipt_sink: refusing to hold the live chain file {}: its last record does not \
             name this session",
            path.display()
        )));
    }
    Ok(ChainFileHold { _file: file })
}

/// `receipt.session_id` of the last non-blank line of a chain file; `None`
/// when there is no such line or it does not parse.
fn last_record_session_id(content: &str) -> Option<String> {
    let last = content.lines().rev().find(|l| !l.trim().is_empty())?;
    let record: serde_json::Value = serde_json::from_str(last).ok()?;
    record
        .get("receipt")?
        .get("session_id")?
        .as_str()
        .map(str::to_owned)
}

/// Plan 126.1-67 (R5-C-IN-04): the chain-hold attach decision, as a seam the
/// tests drive directly.
///
/// * No session id: the gate wrote no chain record (and already recorded
///   why); `Ok(None)` and `open` is not called.
/// * A non-agent session whose gate wrote no chain record
///   (`chain_written == false`, a D-04 degrade the gate already reported):
///   `Ok(None)`, silently, and `open` is not called (plan 126.1-76,
///   R6-C-IN-02: no second warning for a file that was never written). An
///   agent session's chain write is mandatory, so its gate never passes
///   without one; its hold is attempted regardless (fail closed).
/// * The hold opens: `Ok(Some(hold))`.
/// * It fails for an agent session: `Err` (the chained record is part of its
///   contract, plan 20).
/// * It fails for any other session: [`record_chain_hold_failure`] (degrade
///   visibly with its own message, or abort under `RequireReceipts`).
fn chain_hold_outcome(
    session_id: Option<&str>,
    is_agent: bool,
    chain_written: bool,
    open: impl FnOnce(&str) -> Result<ChainFileHold>,
    require_receipts_override: Option<bool>,
) -> Result<Option<ChainFileHold>> {
    let Some(session_id) = session_id else {
        return Ok(None);
    };
    if !is_agent && !chain_written {
        return Ok(None);
    }
    match open(session_id) {
        Ok(hold) => Ok(Some(hold)),
        Err(e) if is_agent => Err(e),
        Err(e) => record_chain_hold_failure(e, require_receipts_override).map(|()| None),
    }
}

/// Attach the session's chain-file hold to the containment, as decided by
/// [`chain_hold_outcome`] with the real opener and the real policy read.
/// `chain_written` is the gate's [`GateReport::chain_written`].
fn attach_session_chain_hold(p: &PostSpawn<'_, '_>, chain_written: bool) -> Result<()> {
    let held = chain_hold_outcome(
        p.session_id,
        p.config.agent_session.is_some(),
        chain_written,
        |session_id| {
            crate::receipt_sink::resolve_sink_dir()
                .and_then(|sink_dir| hold_session_chain_file(&sink_dir, session_id))
        },
        None,
    )?;
    if let Some(hold) = held {
        p.containment.attach_chain_hold(hold);
    }
    Ok(())
}

/// The single failure handler for [`finish_spawned_child`]: release the record
/// hold (the corrective reconcile deletes and rewrites), chain the `Refused`
/// record with the real pid when one is owed, then terminate the process.
fn refuse_spawned_child(p: &PostSpawn<'_, '_>, stage: PostSpawnStage, err: &NonoError) {
    // Plan 41 (R3-B-WR-01): the process exists; name it on the session so the
    // guard's fallback (if the corrective chain write fails) records a
    // post-spawn refusal with this pid, not a pid-0 "never spawned" one.
    if let Some(ctx) = p.config.agent_session.as_ref() {
        // SAFETY: `GetProcessId` only needs a valid process `HANDLE` value;
        // `p.process` is the live handle of the process just created.
        let pid = unsafe { GetProcessId(p.process.raw()) };
        ctx.set_post_spawn_pid(pid);
    }
    // Release before any reconcile: the hold was attached to the containment.
    drop(p.containment.take_record_hold());
    match crate::receipt_sink::resolve_sink_dir() {
        Ok(sink_dir) => emit_post_spawn_refusal_in(&sink_dir, p, stage),
        Err(_) => tracing::warn!(
            "receipt_sink: could not resolve a trustworthy sink directory — skipping this \
             best-effort corrective refusal receipt"
        ),
    }
    // `resume_contained_process` already terminated the child itself.
    if stage != PostSpawnStage::Resume {
        terminate_suspended_process(p.process.raw(), &stage.terminate_reason(err));
    }
}

/// Whether `stage` owes a corrective `Refused` record. An agent session
/// always does (unless one is already chained); a non-agent session keeps the
/// pre-plan-30 behavior: every stage except the gate, which wrote its own.
fn post_spawn_refusal_owed(
    agent_session: bool,
    refused_chained: bool,
    stage: PostSpawnStage,
) -> bool {
    if agent_session {
        !refused_chained
    } else {
        stage != PostSpawnStage::Gate
    }
}

/// Chain the corrective `Refused` record for a process that exists, carrying
/// its real pid and token arm, when one is owed ([`post_spawn_refusal_owed`]).
fn emit_post_spawn_refusal_in(sink_dir: &Path, p: &PostSpawn<'_, '_>, stage: PostSpawnStage) {
    emit_post_spawn_refusal_parts(
        sink_dir,
        p.process.raw(),
        p.containment.job,
        p.arm,
        p.wfp_preconfirmed,
        p.applied_layers,
        p.config.session_sid.as_deref(),
        p.session_id,
        p.config.agent_session.as_ref(),
        stage,
    );
}

/// [`emit_post_spawn_refusal_in`] over plain values (the seam the plan 30
/// tests drive without an `ExecConfig`).
#[allow(clippy::too_many_arguments)]
fn emit_post_spawn_refusal_parts(
    sink_dir: &Path,
    process: HANDLE,
    containment_job: HANDLE,
    arm: WindowsTokenArm,
    wfp_preconfirmed: bool,
    applied: layer_registry::AppliedLayers,
    expected_session_sid: Option<&str>,
    session_id: Option<&str>,
    agent: Option<&super::agent_session::AgentSessionContext>,
    stage: PostSpawnStage,
) {
    let chained = agent.is_some_and(|ctx| ctx.refused_chained());
    if !post_spawn_refusal_owed(agent.is_some(), chained, stage) {
        return;
    }
    emit_pre_gate_refusal_receipt_in(
        sink_dir,
        process,
        containment_job,
        layer_registry::EntryPath::DirectCli,
        Some(arm),
        wfp_preconfirmed,
        applied,
        expected_session_sid,
        session_id,
        agent,
    );
}

/// The compile-time-baked absolute path of THIS build's Cargo target directory
/// (`<target>`), derived in `build.rs` from `OUT_DIR.ancestors().nth(4)` and
/// honoring any `CARGO_TARGET_DIR` override. Empty when the target root could not
/// be derived at build time (fail-closed: the dev-skip is then disabled and the
/// Authenticode gate is ENFORCED).
const DEV_TARGET_ROOT: &str = env!("NONO_DEV_TARGET_ROOT");

/// Returns `true` ONLY when `nono.exe` is running from THIS build's own Cargo
/// `target` directory — the compile-time-baked absolute path on the developer's
/// machine (`DEV_TARGET_ROOT`). Returns `false` for production install layouts
/// (`Program Files\nono\`, `LocalAppData\Programs\nono\`) AND for any
/// attacker-chosen path that merely *looks* like a Cargo layout (e.g.
/// `C:\Users\victim\target\release\nono.exe`).
///
/// # Security (R-B4)
///
/// Used to skip broker Authenticode self-trust-anchor verification in genuine
/// local dev builds (Phase 32 D-32-12 + Pitfall 6). The original detector matched
/// any runtime path *containing* `\target\release\` (etc.) — an attacker-forgeable
/// substring. This is a trust-anchor bypass: an unsigned `nono.exe` +
/// `nono-shell-broker.exe` placed under any `...\target\release\...` directory
/// skipped the gate entirely. The fix keys the skip off a **compile-time-baked
/// absolute path** an attacker outside this build cannot reproduce, and compares
/// using canonicalized `Path` *components* (never string `starts_with`, which is
/// the original bug class).
///
/// # `#[cfg(debug_assertions)]` is deliberately NOT used
///
/// `cargo test --release` compiles WITHOUT `debug_assertions`, so a
/// `#[cfg(debug_assertions)]` gate would falsely apply strict Authenticode checks
/// to release-mode test runs where `nono-shell-broker.exe` is unsigned. This
/// provenance check works in both profiles: release-mode test binaries run from
/// `<target>\release\deps\`, which IS under the baked `<target>` root, so the
/// unsigned dev broker is correctly skipped.
fn is_dev_build_layout(nono_exe_path: &std::path::Path) -> bool {
    is_under_dev_target_root(nono_exe_path, DEV_TARGET_ROOT)
}

/// Core decision for [`is_dev_build_layout`], parameterized on the baked target
/// root so it can be unit-tested deterministically (the real `DEV_TARGET_ROOT` is
/// a per-machine compile-time value).
///
/// Returns `true` iff `exe_path`, after canonicalization, lives under
/// `dev_target_root` (also canonicalized) using component-wise [`Path::starts_with`].
/// Fail-closed on every uncertainty: an empty baked root, a non-existent/
/// uncanonicalizable root, or any path that does not resolve under it all yield
/// `false` (gate ENFORCED).
fn is_under_dev_target_root(exe_path: &std::path::Path, dev_target_root: &str) -> bool {
    // Empty baked root => build.rs could not derive it => fail-closed (enforce gate).
    if dev_target_root.is_empty() {
        return false;
    }
    let baked_root = std::path::Path::new(dev_target_root);

    // Canonicalize both sides so symlinks / `..` / `\\?\` / case differences cannot
    // be used to slip a path past the component comparison (TOCTOU is not a concern
    // here: this is a trust *classification*, not an enforcement boundary, and the
    // attacker would have to win against the baked absolute root regardless).
    // If either side cannot be canonicalized, fail-closed.
    let (canon_root, canon_exe) = match (baked_root.canonicalize(), exe_path.canonicalize()) {
        (Ok(r), Ok(e)) => (r, e),
        _ => return false,
    };

    // Component-wise containment — NOT string starts_with (the original R-B4 bug).
    canon_exe.starts_with(&canon_root)
}

/// Perform the Authenticode self-trust-anchor verification for broker.exe.
///
/// Extracts `nono.exe`'s own Authenticode signer subject + thumbprint via the
/// Phase 28 chain-walker, then requires `broker.exe`'s signature to match
/// (subject AND thumbprint). Fails-closed on any non-Valid status or mismatch
/// (Phase 32 D-32-12 / D-32-13). No caching — called on every dispatch
/// (D-32-14). No escape hatch: there is no env-var or CLI flag that bypasses
/// this check in production-layout builds.
///
/// The `tracing::debug!` event with `target: "broker_authenticode"` on success
/// is the dynamic sentinel for `each_dispatch_revalidates` (P32-CHK-009 —
/// structural grep for absence of any per-process cache).
pub(crate) fn verify_broker_authenticode(
    nono_exe: &std::path::Path,
    broker_path: &std::path::Path,
) -> nono::Result<()> {
    use crate::exec_identity::AuthenticodeStatus;
    use crate::exec_identity_windows::query_authenticode_status;

    let nono_status = query_authenticode_status(nono_exe)?;
    let broker_status = query_authenticode_status(broker_path)?;

    let (nono_subject, nono_thumbprint) = match nono_status {
        AuthenticodeStatus::Valid {
            signer_subject,
            thumbprint,
        } => (signer_subject, thumbprint),
        other => {
            return Err(nono::NonoError::TrustVerification {
                path: nono_exe.display().to_string(),
                reason: format!(
                    "nono.exe Authenticode status is {other:?} (expected Valid). \
                     Self-trust-anchor unavailable; refusing to spawn broker. \
                     This install is not Authenticode-signed: install a signed release \
                     MSI (signing setup: docs/cli/development/windows-signing-guide.mdx), \
                     or run nono from your own Cargo dev build (under this machine's \
                     compile-time target dir) where this gate is intentionally skipped."
                ),
            })
        }
    };
    let (broker_subject, broker_thumbprint) = match broker_status {
        AuthenticodeStatus::Valid {
            signer_subject,
            thumbprint,
        } => (signer_subject, thumbprint),
        other => {
            return Err(nono::NonoError::TrustVerification {
                path: broker_path.display().to_string(),
                reason: format!(
                    "broker.exe Authenticode status is {other:?} (expected Valid). \
                     Refusing to spawn."
                ),
            })
        }
    };
    if nono_subject != broker_subject || nono_thumbprint != broker_thumbprint {
        return Err(nono::NonoError::TrustVerification {
            path: broker_path.display().to_string(),
            reason: format!(
                "broker.exe Authenticode signature does not match nono.exe — \
                 expected subject `{nono_subject}` thumbprint `{nono_thumbprint}`, \
                 got subject `{broker_subject}` thumbprint `{broker_thumbprint}`. \
                 Refusing to spawn."
            ),
        });
    }
    tracing::debug!(
        target: "broker_authenticode",
        "broker.exe Authenticode self-trust-anchor verified: subject={nono_subject} thumbprint={nono_thumbprint}"
    );
    Ok(())
}

/// Returns true when the current process is the inner detached supervisor launched by
/// `startup_runtime::run_detached_launch`. The outer `nono run --detached` invocation
/// re-execs itself with `NONO_DETACHED_LAUNCH=1` + `DETACHED_PROCESS`; the inner
/// supervisor then spawns the sandboxed grandchild via `spawn_windows_child`. Only the
/// inner path requires the null-token shape — outer invocations and non-detached runs
/// keep their WRITE_RESTRICTED + session-SID token.
pub(crate) fn is_windows_detached_launch() -> bool {
    std::env::var("NONO_DETACHED_LAUNCH")
        .map(|v| v == "1")
        .unwrap_or(false)
}

#[cfg(test)]
mod detached_token_gate_tests {
    use super::is_windows_detached_launch;
    use crate::test_env::{lock_env, EnvVarGuard};

    #[test]
    fn returns_false_when_env_unset() {
        let _lock = lock_env();
        // Ensure the env var is cleared for the duration of the assertion.
        let g = EnvVarGuard::set_all(&[("NONO_DETACHED_LAUNCH", "1")]);
        g.remove("NONO_DETACHED_LAUNCH");
        assert!(!is_windows_detached_launch());
    }

    #[test]
    fn returns_true_when_env_is_one() {
        let _lock = lock_env();
        let _g = EnvVarGuard::set_all(&[("NONO_DETACHED_LAUNCH", "1")]);
        assert!(is_windows_detached_launch());
    }

    #[test]
    fn returns_false_when_env_is_other_value() {
        let _lock = lock_env();
        let _g = EnvVarGuard::set_all(&[("NONO_DETACHED_LAUNCH", "0")]);
        assert!(!is_windows_detached_launch());
        let _g2 = EnvVarGuard::set_all(&[("NONO_DETACHED_LAUNCH", "true")]);
        assert!(!is_windows_detached_launch());
    }
}

#[cfg(test)]
mod broker_authenticode_layout_tests {
    use super::is_under_dev_target_root;
    use std::fs;
    use std::path::Path;

    /// Helper: create `dir`, drop an empty `nono.exe` at `exe_rel` under it, and
    /// return both canonicalizable absolute paths. Real on-disk files are required
    /// because `is_under_dev_target_root` canonicalizes both sides (fail-closed on
    /// non-existent paths), exactly as it does at runtime.
    fn make_exe(root: &Path, exe_rel: &str) -> std::path::PathBuf {
        let exe = root.join(exe_rel);
        if let Some(parent) = exe.parent() {
            fs::create_dir_all(parent).expect("create exe parent dirs");
        }
        fs::write(&exe, b"").expect("write fake exe");
        exe
    }

    /// R-B4 regression: a binary that genuinely lives under THIS build's baked
    /// Cargo target root counts as dev-build (gate skipped). Mirrors both the
    /// debug/release `<target>\<profile>\nono.exe` and the test-binary
    /// `<target>\<profile>\deps\<name>.exe` layouts.
    #[test]
    fn real_baked_target_root_is_dev_build() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let target_root = tmp.path().join("target");

        // Broker/exe sitting directly in `<target>\release\`.
        let exe = make_exe(&target_root, "release/nono.exe");
        assert!(
            is_under_dev_target_root(&exe, &target_root.to_string_lossy()),
            "exe under the baked target root MUST be detected as dev-build (gate skipped)"
        );

        // Test binary sitting in `<target>\release\deps\` — still under the root.
        let test_exe = make_exe(&target_root, "release/deps/launch-abc123.exe");
        assert!(
            is_under_dev_target_root(&test_exe, &target_root.to_string_lossy()),
            "test binary under <target>\\release\\deps MUST be detected as dev-build \
             (this is the cargo test --release constraint)"
        );

        // Debug profile likewise.
        let debug_exe = make_exe(&target_root, "debug/nono.exe");
        assert!(
            is_under_dev_target_root(&debug_exe, &target_root.to_string_lossy()),
            "exe under <target>\\debug MUST be detected as dev-build"
        );
    }

    /// R-B4 regression — THE BUG: an attacker-chosen path that merely *looks* like
    /// a Cargo layout (`...\target\release\nono.exe`) but is NOT under the baked
    /// dev target root must NOT count as dev-build. The gate stays ENFORCED.
    #[test]
    fn attacker_lookalike_target_path_is_not_dev_build() {
        let tmp = tempfile::tempdir().expect("tempdir");
        // The genuine baked root for this hypothetical build.
        let dev_root = tmp.path().join("dev").join("target");
        make_exe(&dev_root, "release/nono.exe"); // baked root exists & is canonicalizable

        // Attacker drops an unsigned binary at a *different* directory that still
        // contains the `target\release` segment — the original substring detector
        // would have wrongly skipped the gate here.
        let attacker_root = tmp.path().join("victim");
        let attacker_exe = make_exe(&attacker_root, "target/release/nono.exe");

        assert!(
            !is_under_dev_target_root(&attacker_exe, &dev_root.to_string_lossy()),
            "attacker path containing target\\release but OUTSIDE the baked dev root \
             must NOT be treated as dev-build (R-B4: gate must be ENFORCED)"
        );
    }

    /// Production install layouts must never be treated as dev-build.
    #[test]
    fn production_install_paths_are_not_dev_build() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dev_root = tmp.path().join("target");
        make_exe(&dev_root, "release/nono.exe");

        // Simulated Program Files-style install, outside the baked root.
        let prod_exe = make_exe(tmp.path(), "Program Files/nono/nono.exe");
        assert!(
            !is_under_dev_target_root(&prod_exe, &dev_root.to_string_lossy()),
            "production install path must NOT be detected as dev-build (gate ENFORCED)"
        );
    }

    /// Fail-closed: an empty baked root (build.rs could not derive it) disables the
    /// dev skip entirely, so the Authenticode gate is ENFORCED for every path.
    #[test]
    fn empty_baked_root_disables_dev_skip() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let exe = make_exe(tmp.path(), "target/release/nono.exe");
        assert!(
            !is_under_dev_target_root(&exe, ""),
            "an empty baked target root must fail-closed (gate ENFORCED)"
        );
    }

    /// End-to-end with the REAL compile-time-baked `DEV_TARGET_ROOT`: this test
    /// binary itself runs from `<baked target>\<profile>\deps\`, so the live
    /// `is_dev_build_layout` MUST classify it as dev-build. This pins the
    /// `cargo test --release` constraint against the actual baked value (not a
    /// synthetic root), proving release-mode test runs keep skipping the gate.
    #[test]
    fn current_test_binary_is_dev_build_via_baked_root() {
        let exe = std::env::current_exe().expect("current_exe");
        assert!(
            super::is_dev_build_layout(&exe),
            "the running test binary lives under the baked Cargo target root and \
             MUST be detected as dev-build (cargo test / cargo test --release constraint); \
             baked DEV_TARGET_ROOT={:?}, exe={:?}",
            super::DEV_TARGET_ROOT,
            exe
        );
    }

    /// Fail-closed: a non-existent / uncanonicalizable exe path is never dev-build.
    #[test]
    fn uncanonicalizable_exe_is_not_dev_build() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dev_root = tmp.path().join("target");
        make_exe(&dev_root, "release/nono.exe");

        let missing = dev_root.join("release").join("does-not-exist.exe");
        assert!(
            !is_under_dev_target_root(&missing, &dev_root.to_string_lossy()),
            "a non-existent exe path must fail-closed (gate ENFORCED)"
        );
    }
}

#[cfg(test)]
mod pty_token_gate_tests {
    use super::{select_windows_token_arm, WindowsTokenArm};

    /// Phase 31 D-15 / D-01 NEW path: PTY allocation triggers the broker spawn,
    /// even when session_sid is also Some (which it always is on Windows supervised).
    /// This test pins the branch-ordering rule documented in 31-CONTEXT D-01.
    /// Replaces Phase 30's pty-some-no-detach LowIlPrimary assertion (commit 9c226dcf)
    /// which asserted `LowIlPrimary` — that path triggered STATUS_DLL_INIT_FAILED
    /// (0xC0000142) on the supervised+ConPTY shape per Phase 30 30-WAVE-2-PROCMON.md.
    #[test]
    fn pty_some_no_detach_selects_broker_launch() {
        let arm = select_windows_token_arm(
            /* is_detached */ false, /* has_pty */ true,
            /* has_session_sid */ true, // always true on Windows supervised
            /* caps_demand_low_il */ false, /* prefers_low_il_broker */ false,
        );
        assert_eq!(arm, WindowsTokenArm::BrokerLaunch);
    }

    /// Phase 31 D-15: explicit guard that has_pty=true OVERRIDES has_session_sid=true
    /// AND caps_demand_low_il=true in the cascade, ensuring the BrokerLaunch arm
    /// fires for the PTY+supervised path rather than falling through to
    /// WriteRestricted or the LowIlPrimary fallback. Defense-in-depth for the
    /// rule that the PTY signal precedes both other supervised-path signals.
    #[test]
    fn broker_launch_takes_precedence_over_session_sid_on_pty_path() {
        let arm = select_windows_token_arm(
            /* is_detached */ false, /* has_pty */ true, /* has_session_sid */ true,
            /* caps_demand_low_il */
            true, // even if caps_demand_low_il, BrokerLaunch wins
            /* prefers_low_il_broker */ false,
        );
        assert_eq!(arm, WindowsTokenArm::BrokerLaunch);
    }

    /// Detached path short-circuits BEFORE the PTY arm. Phase 15 waiver:
    /// detached children get a null token regardless of PTY allocation.
    #[test]
    fn pty_some_with_detach_selects_null() {
        let arm = select_windows_token_arm(
            /* is_detached */ true, /* has_pty */ true, /* has_session_sid */ true,
            /* caps_demand_low_il */ false, /* prefers_low_il_broker */ false,
        );
        assert_eq!(arm, WindowsTokenArm::Null);
    }

    /// Existing non-PTY supervised path (`nono run` without --interactive).
    /// REQ-WSRH-02 regression-guard: WriteRestricted must remain reachable
    /// when prefers_low_il_broker=false (D-02: WriteRestricted branch NOT removed).
    #[test]
    fn pty_none_with_session_sid_selects_write_restricted() {
        let arm = select_windows_token_arm(
            /* is_detached */ false, /* has_pty */ false,
            /* has_session_sid */ true, /* caps_demand_low_il */ false,
            /* prefers_low_il_broker */ false,
        );
        assert_eq!(arm, WindowsTokenArm::WriteRestricted);
    }

    /// Final fallback. Structurally unreachable today on Windows (session_sid
    /// is always Some per execution_runtime.rs:334) but pinned for future
    /// readers and for non-Windows platforms where the helper compiles cleanly.
    #[test]
    fn pty_none_no_session_sid_selects_null_fallback() {
        let arm = select_windows_token_arm(
            /* is_detached */ false, /* has_pty */ false,
            /* has_session_sid */ false, /* caps_demand_low_il */ false,
            /* prefers_low_il_broker */ false,
        );
        assert_eq!(arm, WindowsTokenArm::Null);
    }

    /// Legacy Direct path (caps demand Low-IL, no session SID). Structurally
    /// unreachable today (session_sid always Some) but kept testable so a
    /// future refactor that loosens session_sid wiring doesn't silently
    /// land in the wrong arm.
    #[test]
    fn pty_none_caps_demand_low_il_selects_low_il() {
        let arm = select_windows_token_arm(
            /* is_detached */ false, /* has_pty */ false,
            /* has_session_sid */ false, /* caps_demand_low_il */ true,
            /* prefers_low_il_broker */ false,
        );
        assert_eq!(arm, WindowsTokenArm::LowIlPrimary);
    }

    /// Detached + session_sid + caps_demand_low_il → Null still wins.
    /// Pins detached-arm priority across all input combinations.
    #[test]
    fn detach_dominates_other_signals() {
        let arm = select_windows_token_arm(
            /* is_detached */ true, /* has_pty */ false, /* has_session_sid */ true,
            /* caps_demand_low_il */ true, /* prefers_low_il_broker */ false,
        );
        assert_eq!(arm, WindowsTokenArm::Null);
    }

    /// Phase 51 D-06 / REQ-WSRH-02: non-PTY supervised launch with broker opt-in
    /// selects BrokerLaunchNoPty. The new arm is inserted AFTER has_pty and BEFORE
    /// has_session_sid → WriteRestricted; this test pins the new path while the
    /// existing pty_none_with_session_sid_selects_write_restricted test (with
    /// prefers_low_il_broker=false) pins the WriteRestricted regression-guard.
    #[test]
    fn pty_none_session_sid_with_broker_opt_in_selects_broker_launch_no_pty() {
        let arm = select_windows_token_arm(
            /* is_detached */ false, /* has_pty */ false,
            /* has_session_sid */ true, /* caps_demand_low_il */ false,
            /* prefers_low_il_broker */ true,
        );
        assert_eq!(arm, WindowsTokenArm::BrokerLaunchNoPty);
    }
}

/// Phase 126.1 plan 76 (operator decision W6): the Low-IL arms run only
/// beside a Hardened receipt sink.
#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod low_il_arm_sink_tests {
    use super::{low_il_arm_requires_hardened_sink, WindowsTokenArm};
    use crate::receipt_sink::{
        LegacyReason, SinkShape, SinkVerdict, REMEDY_HEADER, REMEDY_TERMINATOR,
    };
    use nono::NonoError;
    use std::cell::Cell;
    use std::path::{Path, PathBuf};

    const SINK: &str = r"C:\ProgramData\nono\receipts";

    fn legacy(reason: LegacyReason) -> SinkVerdict {
        SinkVerdict {
            shape: SinkShape::Legacy,
            reason,
        }
    }

    fn hardened() -> SinkVerdict {
        SinkVerdict {
            shape: SinkShape::Hardened,
            reason: LegacyReason::None,
        }
    }

    /// Run the decision with counted closures; returns the result and the
    /// (resolve, classify) call counts.
    fn decide(
        arm: WindowsTokenArm,
        verdict: impl FnOnce() -> nono::Result<SinkVerdict>,
    ) -> (nono::Result<()>, u32, u32) {
        let resolved = Cell::new(0u32);
        let classified = Cell::new(0u32);
        let result = low_il_arm_requires_hardened_sink(
            arm,
            || {
                resolved.set(resolved.get() + 1);
                Ok(PathBuf::from(SINK))
            },
            |dir: &Path| {
                classified.set(classified.get() + 1);
                assert_eq!(dir, Path::new(SINK));
                verdict()
            },
        );
        (result, resolved.get(), classified.get())
    }

    fn reason_of(result: nono::Result<()>) -> String {
        match result {
            Err(NonoError::LayerAttestationFailed { layer, reason }) => {
                assert_eq!(layer, "EnforcementReceiptEmitter");
                reason
            }
            other => panic!("expected a refusal, got {other:?}"),
        }
    }

    /// The decision over every arm and every verdict shape.
    #[test]
    fn low_il_arm_seam() {
        let legacy_rows = [
            LegacyReason::Descriptor,
            LegacyReason::ForeignOwner,
            LegacyReason::UntrustedAncestor(PathBuf::from(r"C:\ProgramData\nono")),
            LegacyReason::Label,
        ];
        for arm in [WindowsTokenArm::BrokerLaunch, WindowsTokenArm::LowIlPrimary] {
            let (ok, r, c) = decide(arm, || Ok(hardened()));
            assert!(ok.is_ok(), "{arm:?} on a Hardened sink runs: {ok:?}");
            assert_eq!((r, c), (1, 1));

            for reason in &legacy_rows {
                let (res, r, c) = decide(arm, || Ok(legacy(reason.clone())));
                assert_eq!((r, c), (1, 1));
                let text = reason_of(res);
                assert!(text.contains(&format!("({arm:?})")), "{arm:?}: {text}");
                assert!(
                    text.contains("it requires a Hardened receipt sink"),
                    "{arm:?} {reason:?}: {text}"
                );
                assert!(
                    text.contains(&format!("is in the legacy shape ({reason})")),
                    "{arm:?} {reason:?}: {text}"
                );
                assert!(text.contains(SINK), "{text}");
                assert!(text.contains("(fail-secure: not started)"), "{text}");
                assert!(text.contains(REMEDY_HEADER), "{text}");
                assert!(
                    text.ends_with(REMEDY_TERMINATOR),
                    "the refusal ends on the terminator: {text}"
                );
            }

            // An unclassifiable sink refuses with the read error and the remedy.
            let (res, r, c) = decide(arm, || {
                Err(NonoError::Snapshot("verdict-unreadable".to_string()))
            });
            assert_eq!((r, c), (1, 1));
            let text = reason_of(res);
            assert!(text.contains("is not classifiable ("), "{text}");
            assert!(text.contains("verdict-unreadable"), "{text}");
            assert!(text.ends_with(REMEDY_TERMINATOR), "{text}");

            // An unresolvable sink refuses; nothing is classified.
            let classified = Cell::new(0u32);
            let res = low_il_arm_requires_hardened_sink(
                arm,
                || Err(NonoError::Snapshot("sink-unresolvable".to_string())),
                |_: &Path| {
                    classified.set(classified.get() + 1);
                    Ok(hardened())
                },
            );
            let text = reason_of(res);
            assert!(text.contains("could not be resolved"), "{text}");
            assert!(text.contains("sink-unresolvable"), "{text}");
            assert_eq!(classified.get(), 0);
        }

        // The arms that do not need it: Ok, and the sink is never read.
        for arm in [
            WindowsTokenArm::WriteRestricted,
            WindowsTokenArm::BrokerLaunchNoPty,
            WindowsTokenArm::Null,
        ] {
            let (ok, r, c) = decide(arm, || Ok(legacy(LegacyReason::Descriptor)));
            assert!(ok.is_ok(), "{arm:?} is not a Low-IL arm: {ok:?}");
            assert_eq!((r, c), (0, 0), "{arm:?} must not read the sink");
        }
    }

    /// The refusal is fail-closed whatever RequireReceipts says: with the
    /// override off (receipts not required) a Legacy sink still refuses, and
    /// the decision never consults the RequireReceipts policy.
    #[test]
    fn low_il_arm_refusal_ignores_require_receipts() {
        assert!(
            !super::require_receipts(Some(false)),
            "precondition: the override turns RequireReceipts off"
        );
        let (res, _, _) = decide(WindowsTokenArm::BrokerLaunch, || {
            Ok(legacy(LegacyReason::Descriptor))
        });
        assert!(res.is_err(), "a Legacy sink refuses the PTY arm: {res:?}");

        let scan = crate::cfg_test_regions::scan_production(include_str!("launch.rs"));
        scan.assert_split_is_correct("exec_strategy_windows/launch.rs");
        let lines: Vec<&str> = scan.lines.iter().map(|(_, l)| l.as_str()).collect();
        let start = lines
            .iter()
            .position(|l| l.contains("fn low_il_arm_requires_hardened_sink("))
            .expect("vacuous scan: the decision is not in the production code");
        let body: Vec<&str> = lines[start + 1..]
            .iter()
            .take_while(|l| !l.starts_with('\x7d'))
            .copied()
            .collect();
        assert!(body.len() > 10, "vacuous scan: {body:?}");
        for needle in ["require_receipts", "record_receipt_write_outcome"] {
            assert!(
                !body.iter().any(|l| l.contains(needle)),
                "the Low-IL decision must not consult {needle}"
            );
        }
    }

    /// Read-only, host-specific: the production decision (the real resolver
    /// and the held verdict) over the REAL machine sink lets both Low-IL arms
    /// run on a host whose sink is Hardened, so the operator's normal PTY
    /// sessions are not refused. Writes nothing (descriptor and label read
    /// before and after).
    #[test]
    #[ignore = "host-specific: reads the real %ProgramData%\\nono\\receipts (read-only)"]
    fn low_il_arm_real_sink_readonly() {
        let _serial = crate::receipt_sink::test_sink_root::serial();
        let dir = crate::receipt_sink::resolve_sink_dir().unwrap();
        let read = |d: &Path| {
            (
                nono::owner_dacl_sddl(d).ok(),
                nono::read_mandatory_label_ace(d).ok(),
            )
        };
        let before = read(&dir);
        let verdict = super::held_sink_verdict_of(&dir);
        for arm in [WindowsTokenArm::BrokerLaunch, WindowsTokenArm::LowIlPrimary] {
            let decision = low_il_arm_requires_hardened_sink(
                arm,
                crate::receipt_sink::resolve_sink_dir,
                super::held_sink_verdict_of,
            );
            println!(
                "low_il_arm_real_sink arm={arm:?} sink={} verdict={verdict:?} decision_ok={}",
                dir.display(),
                decision.is_ok()
            );
            assert!(decision.is_ok(), "{arm:?} refused: {decision:?}");
        }
        assert_eq!(read(&dir), before, "the read-only probe changed the sink");
    }

    /// The step runs in `finish_spawned_child` before the gate, at the Gate
    /// stage.
    #[test]
    fn low_il_arm_step_precedes_gate() {
        let scan = crate::cfg_test_regions::scan_production(include_str!("launch.rs"));
        scan.assert_split_is_correct("exec_strategy_windows/launch.rs");
        let lines: Vec<&str> = scan.lines.iter().map(|(_, l)| l.as_str()).collect();
        let start = lines
            .iter()
            .position(|l| l.contains("fn finish_spawned_child("))
            .expect("vacuous scan: finish_spawned_child not found");
        let body = lines[start + 1..]
            .iter()
            .take_while(|l| !l.starts_with('\x7d'))
            .copied()
            .collect::<Vec<_>>()
            .join("\n");
        let step = body
            .find("low_il_arm_requires_hardened_sink(")
            .expect("finish_spawned_child must call low_il_arm_requires_hardened_sink");
        let gate = body
            .find("apply_startup_attestation_gate(")
            .expect("finish_spawned_child must call the gate");
        assert!(step < gate, "the Low-IL step must precede the gate");
        let statement = body[step..].split(';').next().unwrap_or_default();
        assert!(
            statement.contains("PostSpawnStage::Gate"),
            "the Low-IL refusal is mapped to the Gate stage: {statement}"
        );
        assert!(
            statement.contains("crate::receipt_sink::resolve_sink_dir")
                && statement.contains("held_sink_verdict_of"),
            "production passes the real resolver and the held verdict: {statement}"
        );
    }
}

/// Phase 126.1 plan 18 (B-CR-01 backstop, B-WR-11): an agent session runs only
/// on a measured token arm.
#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod agent_arm_tests {
    use super::{
        arm_is_measured_for_agent, is_windows_detached_launch, resolve_spawn_arm, WindowsTokenArm,
        AGENT_SESSION_MEASURED_ARMS,
    };
    use crate::test_env::{lock_env, EnvVarGuard};

    /// Every variant, produced by an exhaustive `match` with no wildcard, so
    /// a new `WindowsTokenArm` variant fails compilation here until it is
    /// listed (and then fails the assertions below until it is classified).
    fn every_arm() -> Vec<WindowsTokenArm> {
        let all = [
            WindowsTokenArm::Null,
            WindowsTokenArm::WriteRestricted,
            WindowsTokenArm::LowIlPrimary,
            WindowsTokenArm::BrokerLaunch,
            WindowsTokenArm::BrokerLaunchNoPty,
        ];
        for arm in all {
            match arm {
                WindowsTokenArm::Null
                | WindowsTokenArm::WriteRestricted
                | WindowsTokenArm::LowIlPrimary
                | WindowsTokenArm::BrokerLaunch
                | WindowsTokenArm::BrokerLaunchNoPty => {}
            }
        }
        all.to_vec()
    }

    /// The cascade inputs that select exactly `arm` (pinned by
    /// `pty_token_gate_tests`), so `resolve_spawn_arm` is driven to each one.
    /// Returns `(is_detached, has_pty, has_session_sid, caps_demand_low_il,
    /// prefers_low_il_broker)`.
    fn inputs_selecting(arm: WindowsTokenArm) -> (bool, bool, bool, bool, bool) {
        match arm {
            WindowsTokenArm::Null => (true, false, true, false, false),
            WindowsTokenArm::WriteRestricted => (false, false, true, false, false),
            WindowsTokenArm::LowIlPrimary => (false, false, false, true, false),
            WindowsTokenArm::BrokerLaunch => (false, true, true, false, false),
            WindowsTokenArm::BrokerLaunchNoPty => (false, false, true, false, true),
        }
    }

    fn resolve(arm: WindowsTokenArm, is_agent: bool) -> nono::Result<WindowsTokenArm> {
        let (d, p, s, l, b) = inputs_selecting(arm);
        resolve_spawn_arm(d, p, s, l, b, is_agent)
    }

    #[test]
    fn agent_arm_only_measured_arms_accepted() {
        assert_eq!(
            AGENT_SESSION_MEASURED_ARMS,
            &[WindowsTokenArm::WriteRestricted],
            "only WriteRestricted was measured (126.1-UAT.md); widening needs a live measurement"
        );
        for arm in every_arm() {
            // Non-agent sessions: every arm accepted, unchanged.
            assert_eq!(resolve(arm, false).unwrap(), arm, "non-agent {arm:?}");
            let agent = resolve(arm, true);
            let measured = arm_is_measured_for_agent(arm);
            if arm == WindowsTokenArm::WriteRestricted {
                assert!(measured, "WriteRestricted must be measured");
                assert_eq!(agent.unwrap(), arm);
            } else {
                assert!(!measured, "{arm:?} must not be measured");
                match agent {
                    Err(nono::NonoError::LayerAttestationFailed { layer, reason }) => {
                        assert_eq!(layer, "AgentKeyInjection");
                        assert!(reason.contains(&format!("{arm:?}")), "{reason}");
                        assert!(reason.contains("measured token arm"), "{reason}");
                    }
                    other => panic!("agent session on {arm:?} must be refused, got {other:?}"),
                }
            }
        }
    }

    #[test]
    fn agent_arm_detached_env_refused() {
        let _lock = lock_env();
        let _g = EnvVarGuard::set_all(&[("NONO_DETACHED_LAUNCH", "1")]);
        let detached = is_windows_detached_launch();
        assert!(detached, "control: the env var selects the detached shape");
        // Control: a non-agent session on the same shape gets Null.
        assert_eq!(
            resolve_spawn_arm(detached, false, true, false, false, false).unwrap(),
            WindowsTokenArm::Null
        );
        let r = resolve_spawn_arm(detached, false, true, false, false, true);
        assert!(
            matches!(r, Err(nono::NonoError::LayerAttestationFailed { .. })),
            "an agent session on the detached (Null) arm must be refused: {r:?}"
        );
    }

    #[test]
    fn agent_arm_pty_and_low_il_broker_refused() {
        // has_pty -> BrokerLaunch
        assert!(resolve_spawn_arm(false, true, true, false, false, true).is_err());
        // prefers_low_il_broker -> BrokerLaunchNoPty
        assert!(resolve_spawn_arm(false, false, true, false, true, true).is_err());
        // No session SID, caps demand Low IL -> LowIlPrimary
        assert!(resolve_spawn_arm(false, false, false, true, false, true).is_err());
        // No session SID at all -> Null fallback
        assert!(resolve_spawn_arm(false, false, false, false, false, true).is_err());
        // Control: the measured shape is accepted.
        assert_eq!(
            resolve_spawn_arm(false, false, true, false, false, true).unwrap(),
            WindowsTokenArm::WriteRestricted
        );
    }

    /// PLACEMENT check (the behavioural tests above are the property check):
    /// the cascade is called exactly once in production code in this file,
    /// and that call is inside `resolve_spawn_arm`, so no second arm decision
    /// can bypass the agent allowlist.
    #[test]
    fn agent_arm_single_production_caller() {
        let scan = crate::cfg_test_regions::scan_production(include_str!("launch.rs"));
        scan.assert_split_is_correct("exec_strategy_windows/launch.rs");
        let needle = concat!("select_windows_token_arm", "(");
        let mut current_fn = String::new();
        let mut calls: Vec<String> = Vec::new();
        let mut definitions = 0usize;
        for (_, line) in &scan.lines {
            let trimmed = line.trim_start();
            for prefix in ["pub(super) fn ", "pub(crate) fn ", "pub fn ", "fn "] {
                if line.starts_with(prefix) {
                    current_fn = trimmed[prefix.len()..]
                        .split('(')
                        .next()
                        .unwrap_or_default()
                        .to_string();
                }
            }
            if line.contains(needle) {
                if line.contains(concat!("fn ", "select_windows_token_arm")) {
                    definitions += 1;
                } else {
                    calls.push(current_fn.clone());
                }
            }
        }
        assert_eq!(definitions, 1, "non-vacuity: the definition is in the scan");
        assert_eq!(
            calls,
            vec!["resolve_spawn_arm".to_string()],
            "the cascade must have exactly one production caller, resolve_spawn_arm"
        );
    }
}

#[cfg(all(test, target_os = "windows"))]
mod low_integrity_primary_token_tests {
    // Phase 31 D-06: function lifted to the `nono` crate; the test exercises
    // the re-exported symbol so the LowIlPrimary arm's behavior is still pinned
    // here for nono-cli regression coverage.
    use nono::create_low_integrity_primary_token;
    use windows_sys::Win32::Security::{
        GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TokenIntegrityLevel,
        TOKEN_MANDATORY_LABEL,
    };
    use windows_sys::Win32::System::SystemServices::SECURITY_MANDATORY_LOW_RID;

    /// Phase 30 D-01: Wave 1 is the FIRST live runtime use of
    /// `create_low_integrity_primary_token`. The legacy Direct path callsite at
    /// launch.rs (~1150 post-edit) (`should_use_low_integrity_windows_launch` arm) is
    /// structurally unreachable today because `config.session_sid` is
    /// unconditionally `Some(...)` for Windows supervised launches
    /// (`execution_runtime.rs:334`). This test ensures the function actually
    /// produces a Low-IL token, NOT silently a Medium-IL one. Acceptance #3
    /// (write-deny) depends on this — RESEARCH Assumption A2.
    #[test]
    #[allow(clippy::unwrap_used)]
    fn low_integrity_primary_token_sets_low_il() {
        let token = create_low_integrity_primary_token().expect(
            "create_low_integrity_primary_token must succeed in a normal user-logon test process",
        );
        assert!(
            !token.0.is_null(),
            "low-integrity primary token handle is non-null"
        );

        // Two-call GetTokenInformation pattern: first probe with null buffer
        // to discover the required size, then fetch into an allocated buffer.
        let mut needed: u32 = 0;
        unsafe {
            // SAFETY: First call with null buffer is the documented size-probe
            // pattern. ERROR_INSUFFICIENT_BUFFER is expected and unchecked here;
            // the buffer-size out-param `needed` is what we read.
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
            // SAFETY: `buf` is sized by the probe call above and the allocation
            // is non-null. `token.0` is a valid token handle owned by `token`.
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

        // SAFETY: `buf` was populated by GetTokenInformation with a
        // TOKEN_MANDATORY_LABEL prefix; layout is documented in the Win32 SDK.
        let label = unsafe { &*(buf.as_ptr() as *const TOKEN_MANDATORY_LABEL) };
        // SAFETY: `label.Label.Sid` is a valid SID pointer for the duration of
        // `buf`'s lifetime; `GetSidSubAuthorityCount` returns a pointer to a
        // u8 within that SID structure.
        let sub_authority_count = unsafe { *GetSidSubAuthorityCount(label.Label.Sid) };
        assert!(
            sub_authority_count > 0,
            "integrity-label SID must have at least one sub-authority; got {sub_authority_count}"
        );
        // SAFETY: same SID pointer is still valid; `(count - 1)` is in-range.
        let last_sub_authority =
            unsafe { *GetSidSubAuthority(label.Label.Sid, (sub_authority_count - 1) as u32) };
        assert_eq!(
            last_sub_authority, SECURITY_MANDATORY_LOW_RID as u32,
            "duplicated token must be at Low integrity (RID 0x1000); got 0x{last_sub_authority:x}"
        );
    }

    /// Smoke-test for `OwnedHandle` Drop discipline. Explicit drop after
    /// a successful construction must not panic or trigger an FFI failure.
    /// This pins Pitfall 1 (UAF) and Pitfall 5 (double-close) at the unit-test
    /// boundary.
    #[test]
    #[allow(clippy::unwrap_used)]
    fn low_integrity_primary_token_drop_is_safe() {
        let token = create_low_integrity_primary_token()
            .expect("create_low_integrity_primary_token must succeed");
        assert!(!token.0.is_null());
        // Explicit drop closes the handle exactly once. If `OwnedHandle::Drop`
        // were ill-formed, this would panic, abort, or surface in a later
        // test as ERROR_INVALID_HANDLE on a recycled handle value.
        drop(token);
    }
}

#[cfg(all(test, target_os = "windows"))]
mod apply_resource_limits_tests {
    use super::*;
    use crate::launch_runtime::ResourceLimits;

    fn read_extended(job: HANDLE) -> JOBOBJECT_EXTENDED_LIMIT_INFORMATION {
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        let mut returned: u32 = 0;
        let ok = unsafe {
            QueryInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                std::ptr::addr_of_mut!(info) as *mut _,
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                &mut returned,
            )
        };
        assert_ne!(
            ok, 0,
            "QueryInformationJobObject(ExtendedLimitInformation) must succeed"
        );
        info
    }

    fn read_cpu(job: HANDLE) -> JOBOBJECT_CPU_RATE_CONTROL_INFORMATION {
        let mut info: JOBOBJECT_CPU_RATE_CONTROL_INFORMATION = unsafe { std::mem::zeroed() };
        let mut returned: u32 = 0;
        let ok = unsafe {
            QueryInformationJobObject(
                job,
                JobObjectCpuRateControlInformation,
                std::ptr::addr_of_mut!(info) as *mut _,
                size_of::<JOBOBJECT_CPU_RATE_CONTROL_INFORMATION>() as u32,
                &mut returned,
            )
        };
        assert_ne!(
            ok, 0,
            "QueryInformationJobObject(CpuRateControl) must succeed"
        );
        info
    }

    #[test]
    fn cpu_rate_control_readback_matches_applied_value() {
        let containment = create_process_containment(None, None).expect("create containment");
        let limits = ResourceLimits {
            cpu_percent: Some(25),
            ..ResourceLimits::default()
        };
        apply_resource_limits(&containment, &limits).expect("apply cpu limit");

        let info = read_cpu(containment.job);
        assert_eq!(unsafe { info.Anonymous.CpuRate }, 25 * 100);
        assert!(info.ControlFlags & JOB_OBJECT_CPU_RATE_CONTROL_ENABLE != 0);
        assert!(info.ControlFlags & JOB_OBJECT_CPU_RATE_CONTROL_HARD_CAP != 0);
    }

    #[test]
    fn memory_readback_matches_applied_value() {
        let containment = create_process_containment(None, None).expect("create containment");
        let limits = ResourceLimits {
            memory_bytes: Some(512 * 1024 * 1024),
            ..ResourceLimits::default()
        };
        apply_resource_limits(&containment, &limits).expect("apply memory limit");

        let info = read_extended(containment.job);
        assert_eq!(info.JobMemoryLimit, 512 * 1024 * 1024);
        assert!(info.BasicLimitInformation.LimitFlags & JOB_OBJECT_LIMIT_JOB_MEMORY != 0);
    }

    #[test]
    fn max_processes_readback_matches_applied_value() {
        let containment = create_process_containment(None, None).expect("create containment");
        let limits = ResourceLimits {
            max_processes: Some(10),
            ..ResourceLimits::default()
        };
        apply_resource_limits(&containment, &limits).expect("apply max-processes limit");

        let info = read_extended(containment.job);
        assert_eq!(info.BasicLimitInformation.ActiveProcessLimit, 10);
        assert!(info.BasicLimitInformation.LimitFlags & JOB_OBJECT_LIMIT_ACTIVE_PROCESS != 0);
    }

    #[test]
    fn all_three_limits_coexist() {
        let containment = create_process_containment(None, None).expect("create containment");
        let limits = ResourceLimits {
            cpu_percent: Some(50),
            memory_bytes: Some(256 * 1024 * 1024),
            max_processes: Some(20),
            timeout: None,
        };
        apply_resource_limits(&containment, &limits).expect("apply all three limits");

        let ext = read_extended(containment.job);
        assert_eq!(ext.JobMemoryLimit, 256 * 1024 * 1024);
        assert_eq!(ext.BasicLimitInformation.ActiveProcessLimit, 20);
        assert!(ext.BasicLimitInformation.LimitFlags & JOB_OBJECT_LIMIT_JOB_MEMORY != 0);
        assert!(ext.BasicLimitInformation.LimitFlags & JOB_OBJECT_LIMIT_ACTIVE_PROCESS != 0);

        let cpu = read_cpu(containment.job);
        assert_eq!(unsafe { cpu.Anonymous.CpuRate }, 50 * 100);
        assert!(cpu.ControlFlags & JOB_OBJECT_CPU_RATE_CONTROL_ENABLE != 0);
        assert!(cpu.ControlFlags & JOB_OBJECT_CPU_RATE_CONTROL_HARD_CAP != 0);
    }

    #[test]
    fn empty_limits_is_noop() {
        let containment = create_process_containment(None, None).expect("create containment");
        apply_resource_limits(&containment, &ResourceLimits::default())
            .expect("empty limits is a no-op and must succeed");
        // Readback should show the defaults from create_process_containment (no memory/process caps),
        // i.e. JobMemoryLimit == 0 and ActiveProcessLimit == 0.
        let info = read_extended(containment.job);
        assert_eq!(info.JobMemoryLimit, 0);
        assert_eq!(info.BasicLimitInformation.ActiveProcessLimit, 0);
    }

    /// Regression guard: `apply_resource_limits` must preserve the flags set by
    /// `create_process_containment` (KILL_ON_JOB_CLOSE + DIE_ON_UNHANDLED_EXCEPTION).
    /// The implementation read-modifies-writes the ExtendedLimitInformation struct;
    /// a naive write-only would clear these.
    #[test]
    fn preserves_kill_on_job_close() {
        let containment = create_process_containment(None, None).expect("create containment");
        let limits = ResourceLimits {
            memory_bytes: Some(64 * 1024 * 1024),
            max_processes: Some(8),
            ..ResourceLimits::default()
        };
        apply_resource_limits(&containment, &limits).expect("apply");

        let info = read_extended(containment.job);
        assert!(
            info.BasicLimitInformation.LimitFlags & JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE != 0,
            "KILL_ON_JOB_CLOSE must be preserved after apply_resource_limits"
        );
        assert!(
            info.BasicLimitInformation.LimitFlags & JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION
                != 0,
            "DIE_ON_UNHANDLED_EXCEPTION must be preserved after apply_resource_limits"
        );
    }

    #[test]
    fn idempotent_same_limits_twice() {
        let containment = create_process_containment(None, None).expect("create containment");
        let limits = ResourceLimits {
            cpu_percent: Some(30),
            memory_bytes: Some(128 * 1024 * 1024),
            ..ResourceLimits::default()
        };
        apply_resource_limits(&containment, &limits).expect("first apply");
        apply_resource_limits(&containment, &limits).expect("second apply must also succeed");
    }
}

/// D-03 negative tests: job object invariants that the confined child MUST NOT
/// be able to break — breakaway-denied and explicit-ACL guarded.
#[cfg(all(test, target_os = "windows"))]
#[allow(clippy::unwrap_used)]
mod job_hardening_tests {
    use super::*;
    use windows_sys::Win32::System::JobObjects::{
        QueryInformationJobObject, JOB_OBJECT_LIMIT_BREAKAWAY_OK,
    };

    fn read_extended(job: HANDLE) -> JOBOBJECT_EXTENDED_LIMIT_INFORMATION {
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        let mut returned: u32 = 0;
        let ok = unsafe {
            QueryInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                std::ptr::addr_of_mut!(info) as *mut _,
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                &mut returned,
            )
        };
        assert_ne!(
            ok, 0,
            "QueryInformationJobObject(ExtendedLimitInformation) must succeed"
        );
        info
    }

    /// D-03 / SC3: `JOB_OBJECT_LIMIT_BREAKAWAY_OK` MUST NOT be set on any job
    /// object created by `create_process_containment`. A confined agent must not
    /// be able to spawn children outside the job by setting
    /// `CREATE_BREAKAWAY_FROM_JOB`.
    ///
    /// This test is an enforced regression guard — the invariant was true before
    /// Phase 73 (only `KILL_ON_JOB_CLOSE | DIE_ON_UNHANDLED_EXCEPTION` were set).
    /// Making it explicit prevents future callers from accidentally enabling
    /// breakaway via a `LimitFlags` OR assignment.
    #[test]
    fn job_never_has_breakaway_ok() {
        let containment = create_process_containment(None, None)
            .expect("create_process_containment must succeed");
        let info = read_extended(containment.job);
        assert_eq!(
            info.BasicLimitInformation.LimitFlags & JOB_OBJECT_LIMIT_BREAKAWAY_OK,
            0,
            "JOB_OBJECT_LIMIT_BREAKAWAY_OK must NEVER be set — a confined agent \
             must not be able to spawn children outside the job object; \
             LimitFlags=0x{:X}",
            info.BasicLimitInformation.LimitFlags
        );
    }

    /// D-03 / SC3: The SDDL-built security descriptor must be accepted by the OS
    /// and the job object created successfully. Verifies that the hex-rights SDDL
    /// string `D:P(A;;0x1F001F;;;OW)(D;;0x1F001F;;;LW)` is syntactically valid
    /// and that `CreateJobObjectW` succeeds with it.
    ///
    /// Full ACL enforcement (checking that a Low-IL token genuinely cannot open
    /// the job handle) is deferred to the Win11 UAT step — the unit test confirms
    /// the plumbing path (SDDL → SD → SECURITY_ATTRIBUTES → CreateJobObjectW)
    /// works end-to-end on the host.
    #[test]
    fn job_security_descriptor_denies_low_il() {
        // If this returns Ok, the SDDL was accepted by the OS and the job was
        // created with the explicit DACL. The absence of an error is the
        // assertion: a bad SDDL string would cause
        // ConvertStringSecurityDescriptorToSecurityDescriptorW to return 0 and
        // create_process_containment to return Err.
        create_process_containment(None, None)
            .expect("create_process_containment with SDDL-based job ACL must succeed");
    }

    /// D-03 / SC3: When a package SID is provided, the SDDL must be accepted
    /// and the job created successfully (the per-agent deny ACE is appended).
    #[test]
    fn job_security_descriptor_with_package_sid() {
        // Use the well-known AppContainer package SID prefix with a synthetic
        // sub-authority chain — this is a valid SDDL SID string accepted by
        // ConvertStringSecurityDescriptorToSecurityDescriptorW.
        let synthetic_sid = "S-1-15-2-1-2-3-4-5-6-7";
        create_process_containment(None, Some(synthetic_sid)).expect(
            "create_process_containment with package-SID deny ACE must succeed with a valid SID",
        );
    }
}

/// Phase 117 Plan 10 (CINT-02) — `apply_startup_attestation_gate`, tested
/// against the real (Windows-populated) registry with a real suspended
/// child, isolated from the full `spawn_windows_child` cascade.
#[cfg(all(test, target_os = "windows"))]
#[allow(clippy::unwrap_used)]
mod attestation_gate_tests {
    use super::*;
    use windows_sys::Win32::System::JobObjects::{AssignProcessToJobObject, CreateJobObjectW};

    /// RAII helper: a suspended `cmd.exe /c exit 0` this test never resumes,
    /// only probes then tears down.
    pub(super) struct SuspendedTestProcess {
        pub(super) process: HANDLE,
        thread: HANDLE,
    }

    impl Drop for SuspendedTestProcess {
        fn drop(&mut self) {
            unsafe {
                // SAFETY: `process`/`thread` are valid HANDLEs this struct
                // exclusively owns for the duration of the test; the process
                // is never resumed, only terminated.
                let _ = TerminateProcess(self.process, 1);
                CloseHandle(self.process);
                CloseHandle(self.thread);
            }
        }
    }

    /// Phase 117 review CR-09: what `prepare_live_windows_launch` reports on
    /// a real `(DirectCli, Null)` launch — every guard constructed, no
    /// network backend selected, non-broker arm.
    pub(super) fn fully_applied_layers() -> layer_registry::AppliedLayers {
        use layer_registry::LayerApplication::Applied;
        layer_registry::AppliedLayers {
            mandatory_integrity_label: Applied,
            dacl_package_sid_grant: Applied,
            dacl_ancestor_traverse: Applied,
            dacl_ancestor_read_attrs: Applied,
            firewall_rules_egress: None,
            wfp_egress_filters: None,
            broker_authenticode_trust_gate: None,
            agent_key_injection: None,
        }
    }

    pub(super) fn spawn_suspended_cmd() -> SuspendedTestProcess {
        let mut cmd_buf: Vec<u16> = std::ffi::OsStr::new("cmd.exe /c exit 0")
            .encode_wide()
            .chain(Some(0))
            .collect();
        let mut si: STARTUPINFOW = unsafe {
            // SAFETY: STARTUPINFOW is a plain Win32 struct safe to
            // zero-initialize; `cb` is set immediately below.
            std::mem::zeroed()
        };
        si.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
        let mut pi: PROCESS_INFORMATION = unsafe {
            // SAFETY: PROCESS_INFORMATION is a plain Win32 struct safe to
            // zero-initialize; populated by CreateProcessW on success.
            std::mem::zeroed()
        };
        let created = unsafe {
            // SAFETY: `cmd_buf` is null-terminated UTF-16; `si`/`pi` are
            // valid mutable references. CREATE_SUSPENDED means no
            // instruction runs before this test explicitly probes/terminates.
            CreateProcessW(
                std::ptr::null(),
                cmd_buf.as_mut_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                0,
                CREATE_SUSPENDED,
                std::ptr::null(),
                std::ptr::null(),
                &si,
                &mut pi,
            )
        };
        assert_ne!(
            created,
            0,
            "CreateProcessW(cmd.exe) failed; GetLastError={}",
            unsafe {
                // SAFETY: GetLastError is a thread-local lookup with no
                // safety preconditions.
                GetLastError()
            }
        );
        SuspendedTestProcess {
            process: pi.hProcess,
            thread: pi.hThread,
        }
    }

    /// Phase 126.1 plan 18: a suspended `cmd.exe /c exit 0` on the REAL
    /// `WriteRestricted` arm token — `create_restricted_token_with_sid`, the
    /// same constructor `spawn_windows_child` uses — so agent-gate tests drive
    /// the one arm an agent session may run on (`AGENT_SESSION_MEASURED_ARMS`)
    /// and the gate's `RestrictedToken` live probe sees `session_sid` among the
    /// child's restricting SIDs.
    pub(super) fn spawn_suspended_cmd_write_restricted(session_sid: &str) -> SuspendedTestProcess {
        let token = super::restricted_token::create_restricted_token_with_sid(session_sid)
            .expect("create_restricted_token_with_sid");
        let mut cmd_buf: Vec<u16> = std::ffi::OsStr::new("cmd.exe /c exit 0")
            .encode_wide()
            .chain(Some(0))
            .collect();
        let mut si: STARTUPINFOW = unsafe {
            // SAFETY: STARTUPINFOW is a plain Win32 struct safe to
            // zero-initialize; `cb` is set immediately below.
            std::mem::zeroed()
        };
        si.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
        let mut pi: PROCESS_INFORMATION = unsafe {
            // SAFETY: PROCESS_INFORMATION is a plain Win32 struct safe to
            // zero-initialize; populated by CreateProcessAsUserW on success.
            std::mem::zeroed()
        };
        let created = unsafe {
            // SAFETY: `token.h_token` is a valid primary token owned by
            // `token` for the duration of the call; `cmd_buf` is
            // null-terminated UTF-16; `si`/`pi` are valid mutable references.
            // CREATE_SUSPENDED means no instruction runs before this test
            // explicitly probes/terminates.
            CreateProcessAsUserW(
                token.h_token,
                std::ptr::null(),
                cmd_buf.as_mut_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                0,
                CREATE_SUSPENDED,
                std::ptr::null(),
                std::ptr::null(),
                &si,
                &mut pi,
            )
        };
        assert_ne!(
            created,
            0,
            "CreateProcessAsUserW(cmd.exe, WRITE_RESTRICTED) failed; GetLastError={}",
            unsafe {
                // SAFETY: GetLastError is a thread-local lookup with no
                // safety preconditions.
                GetLastError()
            }
        );
        SuspendedTestProcess {
            process: pi.hProcess,
            thread: pi.hThread,
        }
    }

    /// Behavior 1: an `Abort`-outcome layer that cannot be independently
    /// confirmed causes `apply_startup_attestation_gate` to return
    /// `Err(NonoError::LayerAttestationFailed)` naming
    /// `JobObjectContainment`, the first `LiveTokenOrJobQuery`-probed
    /// `Abort`-outcome row `decide_from_entries` reaches for `(DirectCli,
    /// Null)` — the caller terminates the suspended child on `Err`,
    /// mirroring the existing containment/resource-limit gate idiom this
    /// function is inserted alongside.
    ///
    /// (Phase 117 review CR-01 moved `MandatoryIntegrityLabel` off the live
    /// probe, so `JobObjectContainment` is now the first such row.)
    ///
    /// Deterministic (not host-dependent): a null process handle, exactly
    /// like `crates/nono/src/attestation.rs`'s own
    /// `integrity_level_probe_on_invalid_handle_returns_layer_attestation_failed`
    /// test — `OpenProcessToken` always fails against an invalid handle.
    #[test]
    fn unconfirmed_abort_outcome_layer_returns_layer_attestation_failed() {
        let job: HANDLE = unsafe {
            // SAFETY: CreateJobObjectW with null name + null security
            // attributes is documented to succeed unless out-of-memory.
            CreateJobObjectW(std::ptr::null(), std::ptr::null())
        };
        assert!(!job.is_null(), "CreateJobObjectW failed");
        // Phase 118 Plan 07: an isolated tempdir sink, not the real, shared
        // `%PROGRAMDATA%\nono\receipts` directory (see
        // `apply_startup_attestation_gate_with_sink_dir`'s doc).
        let sink_dir = tempfile::tempdir().expect("tempdir");
        let result = apply_startup_attestation_gate_with_sink_dir(
            std::ptr::null_mut(),
            job,
            layer_registry::EntryPath::DirectCli,
            Some(WindowsTokenArm::Null),
            false,
            fully_applied_layers(),
            None,
            None,
            sink_dir.path(),
            None,
        );
        unsafe {
            // SAFETY: `job` is a valid HANDLE this test owns.
            CloseHandle(job);
        }
        match result {
            Err(NonoError::LayerAttestationFailed { layer, .. }) => {
                assert_eq!(layer, "JobObjectContainment");
            }
            other => panic!("expected Err(LayerAttestationFailed), got {other:?}"),
        }
    }

    /// Phase 117 review CR-02 non-vacuity proof at the GATE level: a real,
    /// live suspended child that was never assigned to the supervisor's
    /// containment job must abort naming `JobObjectContainment`.
    ///
    /// The pre-fix probe passed a null job handle ("is this process in ANY
    /// job") and — as the executor's own removed comment recorded — a
    /// spawned-but-unassigned child silently inherits the test runner's job
    /// membership on Win8+ nested-job hosts, so this abort was structurally
    /// unreachable. It is reachable now because the probe names the job.
    #[test]
    fn live_child_not_in_the_containment_job_aborts_naming_job_object_containment() {
        let child = spawn_suspended_cmd();
        let job: HANDLE = unsafe {
            // SAFETY: see above.
            CreateJobObjectW(std::ptr::null(), std::ptr::null())
        };
        assert!(!job.is_null(), "CreateJobObjectW failed");
        // NOTE: deliberately NOT calling AssignProcessToJobObject.
        let sink_dir = tempfile::tempdir().expect("tempdir");
        let result = apply_startup_attestation_gate_with_sink_dir(
            child.process,
            job,
            layer_registry::EntryPath::DirectCli,
            Some(WindowsTokenArm::Null),
            false,
            fully_applied_layers(),
            None,
            None,
            sink_dir.path(),
            None,
        );
        unsafe {
            // SAFETY: `job` is a valid HANDLE this test owns.
            CloseHandle(job);
        }
        match result {
            Err(NonoError::LayerAttestationFailed { layer, .. }) => {
                assert_eq!(
                    layer, "JobObjectContainment",
                    "a live child outside the named containment job must fail THIS layer"
                );
            }
            other => panic!(
                "expected Err(LayerAttestationFailed{{JobObjectContainment}}) for a child that \
                 was never assigned to the named job, got {other:?}"
            ),
        }
    }

    /// Behavior 2, rewritten for Phase 117 review CR-09: a real process
    /// assigned to the real containment job, with every expected
    /// `ConfiguredOnly` row reported as applied, passes the gate.
    ///
    /// The point of the rewrite is what the companion test below proves:
    /// this `Ok` is now *earned*. Before CR-09 the same call returned `Ok`
    /// with a permanently non-empty `downgraded` set no matter what the
    /// supervisor had actually applied — `Proceed` was unreachable and the
    /// D-27 banner fired on every session.
    #[test]
    fn fully_applied_launch_passes_the_gate() {
        let child = spawn_suspended_cmd();
        let job: HANDLE = unsafe {
            // SAFETY: CreateJobObjectW with null name + null security
            // attributes is documented to succeed unless out-of-memory.
            CreateJobObjectW(std::ptr::null(), std::ptr::null())
        };
        assert!(!job.is_null(), "CreateJobObjectW failed");
        let assigned = unsafe {
            // SAFETY: both `job` and `child.process` are valid HANDLEs owned
            // by this test for the duration of this call.
            AssignProcessToJobObject(job, child.process)
        };
        assert_ne!(
            assigned,
            0,
            "AssignProcessToJobObject failed; GetLastError={}",
            unsafe {
                // SAFETY: GetLastError is a thread-local lookup.
                GetLastError()
            }
        );

        let sink_dir = tempfile::tempdir().expect("tempdir");
        let result = apply_startup_attestation_gate_with_sink_dir(
            child.process,
            job,
            layer_registry::EntryPath::DirectCli,
            Some(WindowsTokenArm::Null),
            false,
            fully_applied_layers(),
            None,
            Some("117-10-attestation-gate-test-session"),
            sink_dir.path(),
            None,
        );
        assert!(
            result.is_ok(),
            "a fully-applied, job-contained launch must pass the gate, got {result:?}"
        );

        unsafe {
            // SAFETY: `job` is a valid HANDLE this test owns.
            CloseHandle(job);
        }
    }

    /// Phase 117 review CR-09 non-vacuity proof at the GATE level: the SAME
    /// real, job-contained child, with the caller reporting that it did NOT
    /// apply the mandatory-label layer, is refused.
    ///
    /// Before CR-09 `ProbeKind::ConfiguredOnly` rows classified
    /// `EstablishedNotIndependentlyObservable` unconditionally, so no
    /// caller-side state could ever make this gate say no.
    #[test]
    fn launch_missing_an_expected_configured_only_layer_is_refused() {
        let child = spawn_suspended_cmd();
        let job: HANDLE = unsafe {
            // SAFETY: see above.
            CreateJobObjectW(std::ptr::null(), std::ptr::null())
        };
        assert!(!job.is_null(), "CreateJobObjectW failed");
        let assigned = unsafe {
            // SAFETY: both handles are owned by this test.
            AssignProcessToJobObject(job, child.process)
        };
        assert_ne!(assigned, 0, "AssignProcessToJobObject failed");

        let mut applied = fully_applied_layers();
        applied.mandatory_integrity_label = layer_registry::LayerApplication::NotApplied;

        let sink_dir = tempfile::tempdir().expect("tempdir");
        let result = apply_startup_attestation_gate_with_sink_dir(
            child.process,
            job,
            layer_registry::EntryPath::DirectCli,
            Some(WindowsTokenArm::Null),
            false,
            applied,
            None,
            None,
            sink_dir.path(),
            None,
        );
        unsafe {
            // SAFETY: `job` is a valid HANDLE this test owns.
            CloseHandle(job);
        }
        match result {
            Err(NonoError::LayerAttestationFailed { layer, reason }) => {
                assert_eq!(layer, "MandatoryIntegrityLabel");
                assert_eq!(reason, "Unconfirmed");
            }
            other => panic!(
                "a launch that did not apply an expected ConfiguredOnly layer must be refused, \
                 got {other:?}"
            ),
        }
    }

    /// Phase 117 review NR-02 at the GATE level, against the REAL registry:
    /// a launch that established the mandatory-label layer on only some of
    /// its policy paths reaches `AttestationDecision::ProceedDowngraded` —
    /// the state that drives the D-27 banner, the per-session dedup marker
    /// and the `LayerAttestationDowngraded` audit event.
    ///
    /// After the CR-09 fix, `downgraded` was pushed to only from
    /// `DegradeWithVisibleClaim` / `FailOpenDefect`, which no registry row
    /// uses, and the single `FailOpen` row is deliberately excluded — so
    /// `ProceedDowngraded` was unreachable in a shipped build and every
    /// operator-visible downgrade channel was dead code. This test pins the
    /// live path; `labels_guard::coverage_distinguishes_full_partial_and_
    /// zero_ace_launches` pins that a real guard produces the input.
    #[test]
    fn partially_applied_launch_is_downgraded_not_silently_passed() {
        let child = spawn_suspended_cmd();
        let job: HANDLE = unsafe {
            // SAFETY: see above.
            CreateJobObjectW(std::ptr::null(), std::ptr::null())
        };
        assert!(!job.is_null(), "CreateJobObjectW failed");
        let assigned = unsafe {
            // SAFETY: both handles are owned by this test.
            AssignProcessToJobObject(job, child.process)
        };
        assert_ne!(assigned, 0, "AssignProcessToJobObject failed");

        let mut applied = fully_applied_layers();
        applied.mandatory_integrity_label = layer_registry::LayerApplication::PartiallyApplied;

        let decision = attestation::attest_and_decide(attestation::AttestationInput {
            child_process: child.process,
            containment_job: job,
            entry_path: layer_registry::EntryPath::DirectCli,
            token_arm: Some(WindowsTokenArm::Null),
            wfp_preconfirmed: false,
            agent_key_confirmed: false,
            applied,
            expected_session_sid: None,
            required_layers_override: &[],
            machine_required_layers: &[],
        });

        // The gate itself must still proceed — the layer IS partly in
        // effect, so refusing the launch would be wrong.
        let sink_dir = tempfile::tempdir().expect("tempdir");
        let gate = apply_startup_attestation_gate_with_sink_dir(
            child.process,
            job,
            layer_registry::EntryPath::DirectCli,
            Some(WindowsTokenArm::Null),
            false,
            applied,
            None,
            Some("117-nr02-downgrade-test-session"),
            sink_dir.path(),
            None,
        );

        unsafe {
            // SAFETY: `job` is a valid HANDLE this test owns.
            CloseHandle(job);
        }

        match decision {
            Ok(attestation::AttestationDecision::ProceedDowngraded { downgraded }) => {
                assert_eq!(
                    downgraded,
                    vec![layer_registry::LayerId::MandatoryIntegrityLabel]
                );
            }
            other => panic!(
                "a partially established layer must reach ProceedDowngraded through the REAL \
                 registry — otherwise the D-27 banner, dedup marker and audit event are dead \
                 code; got {other:?}"
            ),
        }
        assert!(
            gate.is_ok(),
            "a partially established layer must not refuse the launch, got {gate:?}"
        );
    }

    /// Minimal capturing `tracing::Subscriber` — mirrors the field-visiting
    /// idiom of `telemetry::mod.rs`'s `SecurityEventLayer` `on_event`, but
    /// captures every event's structured fields as `(name, value)` pairs
    /// instead of forwarding to Windows Event Log.
    #[derive(Default)]
    struct CapturingSubscriber {
        events: std::sync::Mutex<Vec<Vec<(String, String)>>>,
    }

    #[derive(Default)]
    struct FieldCapture {
        fields: Vec<(String, String)>,
    }

    impl tracing::field::Visit for FieldCapture {
        fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
            self.fields
                .push((field.name().to_string(), value.to_string()));
        }

        fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
            self.fields
                .push((field.name().to_string(), format!("{value:?}")));
        }
    }

    impl tracing::Subscriber for CapturingSubscriber {
        fn enabled(&self, _metadata: &tracing::Metadata<'_>) -> bool {
            true
        }

        fn new_span(&self, _span: &tracing::span::Attributes<'_>) -> tracing::span::Id {
            tracing::span::Id::from_u64(1)
        }

        fn record(&self, _span: &tracing::span::Id, _values: &tracing::span::Record<'_>) {}

        fn record_follows_from(&self, _span: &tracing::span::Id, _follows: &tracing::span::Id) {}

        fn event(&self, event: &tracing::Event<'_>) {
            let mut visitor = FieldCapture::default();
            event.record(&mut visitor);
            if let Ok(mut events) = self.events.lock() {
                events.push(visitor.fields);
            }
        }

        fn enter(&self, _span: &tracing::span::Id) {}

        fn exit(&self, _span: &tracing::span::Id) {}
    }

    /// Phase 117 NR3-04, widened Phase 117-27 CR-03: the D-27 banner and
    /// operator warn point the operator at layer-level detail on a
    /// downgraded launch. This test proves that claim is actually true on
    /// the SUCCESS path (not only when audit-event emission itself fails)
    /// by capturing every `tracing` event emitted while driving
    /// `apply_startup_attestation_gate` through the REAL registry with a
    /// `PartiallyApplied` layer (same scenario as
    /// `partially_applied_launch_is_downgraded_not_silently_passed` above),
    /// and asserting some captured event's rendered output — scanning every
    /// `(name, value)` pair, not a hardcoded field name, per the D-16
    /// discovery discipline — contains the specific downgraded `LayerId`'s
    /// `Debug`-format name, when the private (file-log) channel is active
    /// (`log_target_is_private() == true`); the sibling test below proves
    /// the opposite (no site, no field, no message) on the shared-console
    /// arms.
    #[test]
    fn proceed_downgraded_success_path_logs_downgraded_layers_field_on_private_log_channel() {
        // Held for the whole test: serializes against the sibling
        // withholds-layer-names test below, which also mutates the same
        // process-global `TRACING_LOG_TARGET_IS_PRIVATE` static.
        let _test_lock = crate::cli_bootstrap::lock_log_target_is_private_test();
        crate::cli_bootstrap::set_log_target_is_private_for_test(true);

        let child = spawn_suspended_cmd();
        let job: HANDLE = unsafe {
            // SAFETY: see above.
            CreateJobObjectW(std::ptr::null(), std::ptr::null())
        };
        assert!(!job.is_null(), "CreateJobObjectW failed");
        let assigned = unsafe {
            // SAFETY: both handles are owned by this test.
            AssignProcessToJobObject(job, child.process)
        };
        assert_ne!(assigned, 0, "AssignProcessToJobObject failed");

        let mut applied = fully_applied_layers();
        applied.mandatory_integrity_label = layer_registry::LayerApplication::PartiallyApplied;

        // `with_default` takes ownership of the subscriber for the closure's
        // duration; wrap in `Arc` so a handle survives to inspect captures
        // after the closure returns.
        let subscriber = std::sync::Arc::new(CapturingSubscriber::default());
        let dispatch = tracing::Dispatch::from(std::sync::Arc::clone(&subscriber));
        let sink_dir = tempfile::tempdir().expect("tempdir");
        let gate = tracing::dispatcher::with_default(&dispatch, || {
            apply_startup_attestation_gate_with_sink_dir(
                child.process,
                job,
                layer_registry::EntryPath::DirectCli,
                Some(WindowsTokenArm::Null),
                false,
                applied,
                None,
                Some("117-nr3-04-unconditional-warn-test-session"),
                sink_dir.path(),
                None,
            )
        });

        unsafe {
            // SAFETY: `job` is a valid HANDLE this test owns.
            CloseHandle(job);
        }

        // Reset the shared test seam immediately after driving the gate and
        // BEFORE any assertion, mirroring `labels_guard.rs`'s
        // `snapshot_and_apply_fails_when_forced_unavailable` pattern — all
        // subsequent panics operate only on already-captured local data
        // (`gate`, `events`), never on the shared static, so a failing
        // assertion below cannot leak `true` into other tests in this
        // binary.
        crate::cli_bootstrap::set_log_target_is_private_for_test(false);

        assert!(
            gate.is_ok(),
            "downgraded launch must still proceed, got {gate:?}"
        );

        let events = subscriber.events.lock().expect("capture mutex poisoned");
        // Discovery-based (D-16): scan every captured (name, value) pair's
        // rendered TEXT for the downgraded LayerId's Debug-format name,
        // rather than assuming a specific field name — tracing's own
        // "message" field carries interpolated text, not a hand-named field,
        // and a future rewrite that moves the detail between a structured
        // field and message text must not silently defeat this assertion.
        // WR-22 (Phase 117-44): this assertion must be satisfiable ONLY by
        // site 3 (the unconditional operator warn). It previously scanned every
        // captured event for the LayerId name anywhere, which site 1 alone
        // satisfies: `SECURITY_LAYER` is never `set` in this test binary, so
        // the "not initialized" arm always fires and its message already
        // interpolates `layer_detail`. Deleting the detail from site 3 left the
        // test green.
        //
        // Site 3 is the only site carrying a structured `downgraded_count`
        // field. Requiring BOTH in the SAME captured event pins site 3
        // specifically.
        let found = events.iter().any(|fields| {
            let has_site3_marker = fields.iter().any(|(name, _v)| name == "downgraded_count");
            let has_layer_name = fields
                .iter()
                .any(|(_name, value)| value.contains("MandatoryIntegrityLabel"));
            has_site3_marker && has_layer_name
        });
        assert!(
            found,
            "the ProceedDowngraded success path must surface the specific downgraded \
             LayerId somewhere in its rendered output when the private log channel is \
             active (not only inside the audit-emission-failure arms), so the D-27 \
             banner's operator-detail claim is truthful; captured events: \
             {events:?}"
        );
    }

    /// WR-22 (Phase 117-44): site 2 — `emit_attestation_event` returns `Err`,
    /// so the audit record was NOT committed.
    ///
    /// This arm had ZERO coverage on any path before this plan. It is
    /// unreachable through `apply_startup_attestation_gate` in a test binary
    /// because `crate::telemetry::SECURITY_LAYER` is never `set` there — the
    /// only `set` call sites are `cli_bootstrap.rs` and
    /// `agent_daemon/telemetry_init.rs`, neither reachable from a unit test.
    /// Driving `emit_downgrade_diagnostics` directly sidesteps the
    /// process-global `OnceLock` entirely.
    #[test]
    fn emit_downgrade_diagnostics_site_2_emission_error_reports_no_channel() {
        use crate::telemetry::SecurityEventLayer;
        use nono::{TelemetryConfig, TelemetrySeverity};

        let layer = SecurityEventLayer::new(
            TelemetryConfig {
                enabled: true,
                channel: "Application".to_string(),
                min_severity: TelemetrySeverity::Warning,
            },
            "test-wr22-site2".to_string(),
        );
        // Force `emit_attestation_event` to return Err.
        layer.poison_for_test();

        // Shared console (layer_detail empty): nothing received the detail.
        let channel = emit_downgrade_diagnostics(Some(&layer), &["MandatoryIntegrityLabel"], "");
        assert_eq!(
            channel,
            attestation_downgrade_event::DowngradeDetailChannel::None,
            "site 2: a failed audit emission on a shared console means NO channel holds the \
             layer detail — the operator must not be pointed at the event log"
        );

        // Private log active: the names are in the operator's own log even
        // though the audit emission failed.
        let channel_private =
            emit_downgrade_diagnostics(Some(&layer), &["MandatoryIntegrityLabel"], "; detail");
        assert_eq!(
            channel_private,
            attestation_downgrade_event::DowngradeDetailChannel::PrivateLogFile,
            "site 2 with a private log: the detail is in the operator's --log-file target"
        );
    }

    /// WR-22 (Phase 117-44): site 3 — `emit_attestation_event` returns `Ok`,
    /// the success path. Also previously uncovered.
    ///
    /// The shared-console assertion is a disjunction because the answer depends
    /// on whether this host's `nono` event source is registered: an
    /// unregistered source (this dev host, and any machine before
    /// `nono setup`) yields `Stderr`, a registered one yields `EventLog`.
    /// Encoding one host's configuration as the expected value would make this
    /// test assert the environment rather than the behaviour.
    #[test]
    fn emit_downgrade_diagnostics_site_3_success_reports_the_real_channel() {
        use crate::telemetry::SecurityEventLayer;
        use attestation_downgrade_event::DowngradeDetailChannel;
        use nono::{TelemetryConfig, TelemetrySeverity};

        let layer = SecurityEventLayer::new(
            TelemetryConfig {
                enabled: true,
                channel: "Application".to_string(),
                min_severity: TelemetrySeverity::Warning,
            },
            "test-wr22-site3".to_string(),
        );

        let channel = emit_downgrade_diagnostics(Some(&layer), &["MandatoryIntegrityLabel"], "");
        assert!(
            matches!(
                channel,
                DowngradeDetailChannel::EventLog | DowngradeDetailChannel::Stderr
            ),
            "site 3: a successful emission lands in the Application Event Log, or in the \
             redacted stderr fallback when the source is unregistered — got {channel:?}"
        );

        // The private log takes precedence: it is the channel the operator
        // asked for and the only one permitted to carry LayerId names (D-28).
        let channel_private =
            emit_downgrade_diagnostics(Some(&layer), &["MandatoryIntegrityLabel"], "; detail");
        assert_eq!(
            channel_private,
            DowngradeDetailChannel::PrivateLogFile,
            "the private log wins over the audit channel when both received the downgrade"
        );
    }

    /// WR-22 (Phase 117-44): site 1 — no layer initialised at all.
    #[test]
    fn emit_downgrade_diagnostics_site_1_absent_layer_reports_no_channel() {
        let channel = emit_downgrade_diagnostics(None, &["MandatoryIntegrityLabel"], "");
        assert_eq!(
            channel,
            attestation_downgrade_event::DowngradeDetailChannel::None,
            "site 1: with no SecurityEventLayer no audit record is emitted anywhere"
        );
    }

    /// Discovery-based D-28 withholding assertion (Phase 117-27 CR-03): scans
    /// every captured event's every `(name, value)` pair — not a hardcoded
    /// field name — and fails if ANY value contains any downgraded LayerId's
    /// `Debug`-format name as a substring. Shared by both the
    /// SECURITY_LAYER-present and SECURITY_LAYER-absent withholding
    /// scenarios below, so ONE predicate governs both of CR-03's
    /// previously-inconsistent sites (the field-name-only version of this
    /// check was structurally blind to a leak in message text, by
    /// construction).
    fn assert_no_downgraded_layer_name_leaked(
        events: &[Vec<(String, String)>],
        downgraded: &[layer_registry::LayerId],
    ) {
        for id in downgraded {
            let needle = format!("{id:?}");
            let leaked = events
                .iter()
                .any(|fields| fields.iter().any(|(_name, value)| value.contains(&needle)));
            assert!(
                !leaked,
                "on the shared-console (non-private) channel, no captured event's \
                 rendered output (field or message text) may contain the downgraded \
                 LayerId {needle:?} (D-28) — captured events: {events:?}"
            );
        }
    }

    /// Sibling to the test above (Phase 117-21 CR-02, widened Phase 117-27
    /// CR-03): with `log_target_is_private() == false` (the default no-
    /// `--log-file` arm and the file-open-failure fallback arm both leave it
    /// false — the common case), NONE of the ProceedDowngraded arm's three
    /// D-28 emission sites may put a downgraded LayerId's name — as a field
    /// OR as message text — on the shared console. `downgraded_count` alone
    /// may still appear.
    ///
    /// # WR-22 correction (Phase 117-44)
    ///
    /// This doc comment used to claim "This drives the SECURITY_LAYER-present
    /// arm (the audit-emission success path, the third site)". **It does
    /// not.** `crate::telemetry::SECURITY_LAYER` is never `set` in this test
    /// binary — the only `set` call sites are `cli_bootstrap.rs` and
    /// `agent_daemon/telemetry_init.rs`, neither reachable from a unit test —
    /// so this test and the sibling below drive the IDENTICAL
    /// `SECURITY_LAYER`-absent arm. The claim was false for two rounds.
    ///
    /// Both are kept: they exercise the same arm through the full
    /// `apply_startup_attestation_gate` entry point, which is worth pinning.
    /// The `SECURITY_LAYER`-PRESENT arms (sites 2 and 3) are covered directly
    /// by `emit_downgrade_diagnostics_site_2_emission_error_reports_no_channel`
    /// and `emit_downgrade_diagnostics_site_3_success_reports_the_real_channel`,
    /// which take `Option<&SecurityEventLayer>` and so need no `OnceLock`.
    #[test]
    fn proceed_downgraded_success_path_withholds_layer_names_on_the_shared_console_channel() {
        // Held for the whole test: serializes against the sibling
        // private-channel test above, which also mutates the same
        // process-global `TRACING_LOG_TARGET_IS_PRIVATE` static.
        let _test_lock = crate::cli_bootstrap::lock_log_target_is_private_test();
        // Explicit, not relying on the module default: proves the withheld
        // behavior under test isolation regardless of test execution order.
        crate::cli_bootstrap::set_log_target_is_private_for_test(false);

        let child = spawn_suspended_cmd();
        let job: HANDLE = unsafe {
            // SAFETY: see above.
            CreateJobObjectW(std::ptr::null(), std::ptr::null())
        };
        assert!(!job.is_null(), "CreateJobObjectW failed");
        let assigned = unsafe {
            // SAFETY: both handles are owned by this test.
            AssignProcessToJobObject(job, child.process)
        };
        assert_ne!(assigned, 0, "AssignProcessToJobObject failed");

        let mut applied = fully_applied_layers();
        applied.mandatory_integrity_label = layer_registry::LayerApplication::PartiallyApplied;

        let subscriber = std::sync::Arc::new(CapturingSubscriber::default());
        let dispatch = tracing::Dispatch::from(std::sync::Arc::clone(&subscriber));
        let sink_dir = tempfile::tempdir().expect("tempdir");
        let gate = tracing::dispatcher::with_default(&dispatch, || {
            apply_startup_attestation_gate_with_sink_dir(
                child.process,
                job,
                layer_registry::EntryPath::DirectCli,
                Some(WindowsTokenArm::Null),
                false,
                applied,
                None,
                Some("117-21-cr-02-withheld-test-session"),
                sink_dir.path(),
                None,
            )
        });

        unsafe {
            // SAFETY: `job` is a valid HANDLE this test owns.
            CloseHandle(job);
        }

        // Static is already `false` and this test never set it `true`, so no
        // reset is required before asserting — but the assignment above
        // keeps the precondition explicit rather than order-dependent.

        assert!(
            gate.is_ok(),
            "downgraded launch must still proceed, got {gate:?}"
        );

        let events = subscriber.events.lock().expect("capture mutex poisoned");
        assert_no_downgraded_layer_name_leaked(
            &events,
            &[layer_registry::LayerId::MandatoryIntegrityLabel],
        );
        let has_count = events
            .iter()
            .any(|fields| fields.iter().any(|(name, _)| name == "downgraded_count"));
        assert!(
            has_count,
            "the shared-console warn must still carry a `downgraded_count` field — \
             captured events: {events:?}"
        );
    }

    /// Phase 117-27 CR-03: the SECURITY_LAYER-ABSENT D-28 emission site
    /// (`SECURITY_LAYER.get() == None`, the FIRST of the three sites in the
    /// `ProceedDowngraded` arm) was the specific site CR-03's finding named
    /// as ungated — it interpolated `downgraded_layers={dedup_key}` into
    /// message TEXT unconditionally, on the default no-`--log-file` arm
    /// where `init_tracing_with_security` writes to `std::io::stderr`, a
    /// channel the confined child shares. The pre-widening version of the
    /// sibling test above asserted only on a *field name*, so it was
    /// structurally blind to this leak. This test drives that exact arm by
    /// never calling `crate::telemetry::SECURITY_LAYER.set(...)` — the
    /// process-global `OnceLock` is left unset — and asserts the same
    /// withholding property.
    #[test]
    fn proceed_downgraded_security_layer_absent_arm_withholds_layer_names_on_the_shared_console_channel(
    ) {
        let _test_lock = crate::cli_bootstrap::lock_log_target_is_private_test();
        crate::cli_bootstrap::set_log_target_is_private_for_test(false);

        // Precondition, not an assumption: this test's whole point is
        // exercising the `SECURITY_LAYER.get() == None` arm. If some other
        // test already initialized the OnceLock in this process, fail
        // loudly here instead of silently testing the wrong arm.
        assert!(
            crate::telemetry::SECURITY_LAYER.get().is_none(),
            "SECURITY_LAYER must be unset for this test to exercise the \
             SECURITY_LAYER-absent D-28 emission site; another test in this \
             binary already initialized it"
        );

        let child = spawn_suspended_cmd();
        let job: HANDLE = unsafe {
            // SAFETY: see above.
            CreateJobObjectW(std::ptr::null(), std::ptr::null())
        };
        assert!(!job.is_null(), "CreateJobObjectW failed");
        let assigned = unsafe {
            // SAFETY: both handles are owned by this test.
            AssignProcessToJobObject(job, child.process)
        };
        assert_ne!(assigned, 0, "AssignProcessToJobObject failed");

        let mut applied = fully_applied_layers();
        applied.mandatory_integrity_label = layer_registry::LayerApplication::PartiallyApplied;

        let subscriber = std::sync::Arc::new(CapturingSubscriber::default());
        let dispatch = tracing::Dispatch::from(std::sync::Arc::clone(&subscriber));
        let sink_dir = tempfile::tempdir().expect("tempdir");
        let gate = tracing::dispatcher::with_default(&dispatch, || {
            apply_startup_attestation_gate_with_sink_dir(
                child.process,
                job,
                layer_registry::EntryPath::DirectCli,
                Some(WindowsTokenArm::Null),
                false,
                applied,
                None,
                Some("117-27-cr-03-security-layer-absent-withheld-test-session"),
                sink_dir.path(),
                None,
            )
        });

        unsafe {
            // SAFETY: `job` is a valid HANDLE this test owns.
            CloseHandle(job);
        }

        assert!(
            gate.is_ok(),
            "downgraded launch must still proceed, got {gate:?}"
        );

        let events = subscriber.events.lock().expect("capture mutex poisoned");
        assert_no_downgraded_layer_name_leaked(
            &events,
            &[layer_registry::LayerId::MandatoryIntegrityLabel],
        );
    }

    fn wfp_service_managed_guard() -> NetworkEnforcementGuard {
        wfp_service_managed_guard_with_filter_count(8)
    }

    fn wfp_service_managed_guard_with_filter_count(
        installed_filter_count: u32,
    ) -> NetworkEnforcementGuard {
        NetworkEnforcementGuard::WfpServiceManaged {
            policy: Box::new(nono::WindowsNetworkPolicy {
                mode: nono::WindowsNetworkPolicyMode::Blocked,
                tcp_connect_ports: vec![],
                tcp_bind_ports: vec![],
                localhost_ports: vec![],
                localhost_port_ranges: vec![],
                unsupported: vec![],
                preferred_backend: nono::WindowsNetworkBackendKind::Wfp,
                active_backend: nono::WindowsNetworkBackendKind::Wfp,
            }),
            probe_config: WfpProbeConfig {
                platform_service: "test-platform-service",
                backend_service: "test-backend-service",
                backend_driver: "test-backend-driver",
                backend_binary_path: PathBuf::from("test-backend.exe"),
                backend_driver_binary_path: PathBuf::from("test-backend-driver.sys"),
                backend_service_args: &[],
            },
            target_program: PathBuf::from("test.exe"),
            inbound_rule: "test-inbound".to_string(),
            outbound_rule: "test-outbound".to_string(),
            installed_filter_count,
        }
    }

    /// NOTE: `staged_dir` must NEVER be a real directory this process cares
    /// about. `NetworkEnforcementGuard::Drop` recursively deletes it. This
    /// fixture used to pass `PathBuf::from(".")`, which deleted the whole
    /// `crates/nono-cli` package directory every time the test ran (cargo
    /// runs tests with the package root as CWD). `cleanup_network_
    /// enforcement_staging` now also refuses any path outside the staging
    /// root, so this is belt-and-braces.
    fn firewall_rules_guard() -> NetworkEnforcementGuard {
        firewall_rules_guard_with_rule_count(2)
    }

    fn firewall_rules_guard_with_rule_count(installed_rule_count: u8) -> NetworkEnforcementGuard {
        let staged_dir = std::env::temp_dir()
            .join("nono-net-block")
            .join("attestation-gate-test-fixture-never-created");
        NetworkEnforcementGuard::FirewallRules {
            staged_program: staged_dir.join("test.exe"),
            staged_dir,
            inbound_rule: "test-inbound".to_string(),
            outbound_rule: "test-outbound".to_string(),
            installed_rule_count,
        }
    }

    /// Phase 117 review NR-04, non-vacuity proof: the WFP row's two facts
    /// are sourced INDEPENDENTLY, so `(backend selected, enforcement not
    /// confirmed)` is a representable state produced from the same
    /// `NetworkEnforcementGuard` type the production caller passes — not
    /// from a hand-written `AppliedLayers` value no caller can produce.
    ///
    /// Both `AppliedLayers::wfp_egress_filters` and `wfp_preconfirmed` used
    /// to be `matches!(guard, WfpServiceManaged { .. })`, so they moved in
    /// lockstep and the `Unconfirmed` cell was unreachable.
    #[test]
    fn wfp_row_can_be_selected_and_unconfirmed_from_a_real_guard_value() {
        // A guard whose enforcing component reported ZERO installed filters.
        let regressed = wfp_service_managed_guard_with_filter_count(0);
        assert_eq!(
            super::super::wfp_composition_report(Some(&regressed)),
            Some(true),
            "the WFP backend IS this launch's composition"
        );
        assert!(
            !derive_wfp_preconfirmed(Some(&regressed)),
            "zero installed filters is not enforcement evidence"
        );

        // Same guard type, real reported count: both facts positive.
        let healthy = wfp_service_managed_guard_with_filter_count(8);
        assert_eq!(
            super::super::wfp_composition_report(Some(&healthy)),
            Some(true)
        );
        assert!(derive_wfp_preconfirmed(Some(&healthy)));

        // The (selected, unconfirmed) pair aborts at the real gate.
        let child = spawn_suspended_cmd();
        let job: HANDLE = unsafe {
            // SAFETY: see above.
            CreateJobObjectW(std::ptr::null(), std::ptr::null())
        };
        assert!(!job.is_null(), "CreateJobObjectW failed");
        let assigned = unsafe {
            // SAFETY: both handles are owned by this test.
            AssignProcessToJobObject(job, child.process)
        };
        assert_ne!(assigned, 0, "AssignProcessToJobObject failed");

        let mut applied = fully_applied_layers();
        applied.wfp_egress_filters = super::super::wfp_composition_report(Some(&regressed));

        let sink_dir = tempfile::tempdir().expect("tempdir");
        let result = apply_startup_attestation_gate_with_sink_dir(
            child.process,
            job,
            layer_registry::EntryPath::DirectCli,
            Some(WindowsTokenArm::Null),
            derive_wfp_preconfirmed(Some(&regressed)),
            applied,
            None,
            None,
            sink_dir.path(),
            None,
        );
        unsafe {
            // SAFETY: `job` is a valid HANDLE this test owns.
            CloseHandle(job);
        }
        match result {
            Err(NonoError::LayerAttestationFailed { layer, reason }) => {
                assert_eq!(layer, "WfpEgressFilters");
                assert_eq!(reason, "Unconfirmed");
            }
            other => panic!(
                "a launch whose WFP backend was selected but reported zero installed filters \
                 must be refused, got {other:?}"
            ),
        }
    }

    /// Phase 117 NR3-04 / SC3: `FirewallRulesEgress`'s gate-level analog of
    /// `wfp_row_can_be_selected_and_unconfirmed_from_a_real_guard_value`
    /// above. Previously this row was `MANUALLY_VERIFIED` on the (invalid)
    /// premise that "no force-unavailable seam was shipped for this row" —
    /// but `firewall_rules_guard_with_rule_count()` and
    /// `firewall_rules_report()` already provide exactly that seam, with no
    /// new production code and no live `netsh` call required. Drives the
    /// REAL registry + `apply_startup_attestation_gate` in both directions:
    /// 1-of-2 required block rules installed aborts naming
    /// `FirewallRulesEgress`/`Unconfirmed`; 2-of-2 proceeds `Ok`, proving the
    /// abort assertion is non-vacuous.
    #[test]
    fn firewall_rules_row_can_be_selected_and_unconfirmed_from_a_real_gate() {
        // One of the two required block rules installed — not the claim.
        let regressed = firewall_rules_guard_with_rule_count(1);
        assert_eq!(
            super::super::firewall_rules_report(Some(&regressed)),
            Some(false),
            "one of two required block rules is not the FirewallRulesEgress claim"
        );

        let child = spawn_suspended_cmd();
        let job: HANDLE = unsafe {
            // SAFETY: see above.
            CreateJobObjectW(std::ptr::null(), std::ptr::null())
        };
        assert!(!job.is_null(), "CreateJobObjectW failed");
        let assigned = unsafe {
            // SAFETY: both handles are owned by this test.
            AssignProcessToJobObject(job, child.process)
        };
        assert_ne!(assigned, 0, "AssignProcessToJobObject failed");

        let mut applied = fully_applied_layers();
        applied.firewall_rules_egress = super::super::firewall_rules_report(Some(&regressed));
        // The `FirewallRules` backend was selected for this launch, not
        // WFP — that row stays `NotApplicable` (`None`), never a reason to
        // abort a launch that did not select WFP.
        applied.wfp_egress_filters = None;

        let sink_dir = tempfile::tempdir().expect("tempdir");
        let result = apply_startup_attestation_gate_with_sink_dir(
            child.process,
            job,
            layer_registry::EntryPath::DirectCli,
            Some(WindowsTokenArm::Null),
            false, // wfp_preconfirmed is irrelevant — WFP row is NotApplicable here
            applied,
            None,
            None,
            sink_dir.path(),
            None,
        );
        unsafe {
            // SAFETY: `job` is a valid HANDLE this test owns.
            CloseHandle(job);
        }
        match result {
            Err(NonoError::LayerAttestationFailed { layer, reason }) => {
                assert_eq!(layer, "FirewallRulesEgress");
                assert_eq!(reason, "Unconfirmed");
            }
            other => panic!(
                "a launch whose FirewallRules backend was selected but reported only 1 of 2 \
                 required block rules must be refused, got {other:?}"
            ),
        }

        // Non-vacuity companion: both required rules installed proceeds Ok.
        let healthy = firewall_rules_guard_with_rule_count(2);
        assert_eq!(
            super::super::firewall_rules_report(Some(&healthy)),
            Some(true)
        );

        let child2 = spawn_suspended_cmd();
        let job2: HANDLE = unsafe {
            // SAFETY: see above.
            CreateJobObjectW(std::ptr::null(), std::ptr::null())
        };
        assert!(!job2.is_null(), "CreateJobObjectW failed");
        let assigned2 = unsafe {
            // SAFETY: both handles are owned by this test.
            AssignProcessToJobObject(job2, child2.process)
        };
        assert_ne!(assigned2, 0, "AssignProcessToJobObject failed");

        let mut applied2 = fully_applied_layers();
        applied2.firewall_rules_egress = super::super::firewall_rules_report(Some(&healthy));
        applied2.wfp_egress_filters = None;

        let sink_dir2 = tempfile::tempdir().expect("tempdir");
        let result2 = apply_startup_attestation_gate_with_sink_dir(
            child2.process,
            job2,
            layer_registry::EntryPath::DirectCli,
            Some(WindowsTokenArm::Null),
            false,
            applied2,
            None,
            None,
            sink_dir2.path(),
            None,
        );
        unsafe {
            // SAFETY: `job2` is a valid HANDLE this test owns.
            CloseHandle(job2);
        }
        assert!(
            result2.is_ok(),
            "both required block rules installed must proceed, got {result2:?}"
        );
    }

    /// WR-07 (Phase 117-23) gate-level regression, mirroring
    /// `partially_applied_launch_is_downgraded_not_silently_passed` above but
    /// for `DaclAncestorTraverse`: before Task 1's fix,
    /// `AppliedAncestorTraverseGuard::application()` could only ever return
    /// `NotApplicable` or `Applied` for a walk that ran but granted zero
    /// owned ancestors — so this exact scenario (a real, non-vacuous
    /// coverage gap on an `expected: true` row) would have classified
    /// `NotApplicable` and dropped OUT of the decision entirely,
    /// indistinguishable from a fully-confirmed row. Task 1's `walked`
    /// tracking is what makes this scenario reach `PartiallyApplied`
    /// (instead of `NotApplicable`) upstream of this gate; this test proves
    /// that once it does, the REAL registry routes it through
    /// `ProceedDowngraded` naming `DaclAncestorTraverse` specifically — the
    /// row participates in (does not vanish from) the decision.
    #[test]
    fn dacl_ancestor_traverse_row_reports_partially_applied_from_a_real_gate() {
        let child = spawn_suspended_cmd();
        let job: HANDLE = unsafe {
            // SAFETY: see above.
            CreateJobObjectW(std::ptr::null(), std::ptr::null())
        };
        assert!(!job.is_null(), "CreateJobObjectW failed");
        let assigned = unsafe {
            // SAFETY: both handles are owned by this test.
            AssignProcessToJobObject(job, child.process)
        };
        assert_ne!(assigned, 0, "AssignProcessToJobObject failed");

        let mut applied = fully_applied_layers();
        applied.dacl_ancestor_traverse = layer_registry::LayerApplication::PartiallyApplied;

        let decision = attestation::attest_and_decide(attestation::AttestationInput {
            child_process: child.process,
            containment_job: job,
            entry_path: layer_registry::EntryPath::DirectCli,
            token_arm: Some(WindowsTokenArm::Null),
            wfp_preconfirmed: false,
            agent_key_confirmed: false,
            applied,
            expected_session_sid: None,
            required_layers_override: &[],
            machine_required_layers: &[],
        });

        // The gate itself must proceed (never abort) — a `PartiallyApplied`
        // ancestor-traverse walk is genuinely in effect on some of its
        // targets, so refusing the launch would be wrong.
        let sink_dir = tempfile::tempdir().expect("tempdir");
        let gate = apply_startup_attestation_gate_with_sink_dir(
            child.process,
            job,
            layer_registry::EntryPath::DirectCli,
            Some(WindowsTokenArm::Null),
            false,
            applied,
            None,
            Some("117-23-dacl-ancestor-traverse-partial-test-session"),
            sink_dir.path(),
            None,
        );

        unsafe {
            // SAFETY: `job` is a valid HANDLE this test owns.
            CloseHandle(job);
        }

        match decision {
            Ok(attestation::AttestationDecision::ProceedDowngraded { downgraded }) => {
                assert_eq!(
                    downgraded,
                    vec![layer_registry::LayerId::DaclAncestorTraverse],
                    "PartiallyApplied must name DaclAncestorTraverse in the downgrade set — the \
                     row must be visible, not silently absorbed into Proceed"
                );
            }
            other => panic!(
                "a PartiallyApplied DaclAncestorTraverse row must reach ProceedDowngraded through \
                 the REAL registry (WR-07) — before Task 1's fix this scenario classified \
                 NotApplicable and vanished from the decision entirely; got {other:?}"
            ),
        }
        assert!(
            gate.is_ok(),
            "a PartiallyApplied ancestor-traverse walk must not refuse the launch, got {gate:?}"
        );
    }

    /// Phase 117 review NR-04, the `netsh` half: `FirewallRulesEgress`'s
    /// report is the recorded rule count, so a guard that installed fewer
    /// than both block rules classifies `Unconfirmed` instead of being
    /// indistinguishable from a healthy one.
    #[test]
    fn firewall_rules_row_reports_installation_evidence_not_the_discriminant() {
        assert_eq!(
            super::super::firewall_rules_report(Some(&firewall_rules_guard_with_rule_count(2))),
            Some(true)
        );
        assert_eq!(
            super::super::firewall_rules_report(Some(&firewall_rules_guard_with_rule_count(1))),
            Some(false),
            "one of two block rules installed is not the FirewallRulesEgress claim"
        );
        assert_eq!(
            super::super::firewall_rules_report(Some(&firewall_rules_guard_with_rule_count(0))),
            Some(false)
        );
        assert_eq!(
            super::super::firewall_rules_report(Some(&wfp_service_managed_guard())),
            None,
            "a different backend is not part of this row's composition"
        );
        assert_eq!(super::super::firewall_rules_report(None), None);
    }

    /// Behavior 3: `WfpServiceManaged` yields `wfp_preconfirmed: true`.
    #[test]
    fn wfp_service_managed_yields_preconfirmed_true() {
        let guard = wfp_service_managed_guard();
        assert!(derive_wfp_preconfirmed(Some(&guard)));
    }

    /// Behavior 3: `FirewallRules` — a different network backend, not a WFP
    /// enforcing-component report — yields `wfp_preconfirmed: false`.
    #[test]
    fn firewall_rules_guard_yields_preconfirmed_false() {
        let guard = firewall_rules_guard();
        assert!(!derive_wfp_preconfirmed(Some(&guard)));
    }

    /// Behavior 3: `None` (no network restriction requested) yields
    /// `wfp_preconfirmed: false`.
    #[test]
    fn no_network_enforcement_yields_preconfirmed_false() {
        assert!(!derive_wfp_preconfirmed(None));
    }

    /// CR-01/WR-04 injectivity over the **REAL** layer vocabulary — the
    /// reachable key space, not a stand-in for it (round-6 WR-07).
    ///
    /// `output.rs`'s sibling sweep enumerates all 2^13 subsets of a SYNTHETIC
    /// 13-name vocabulary (`Layer00`…`Layer12`), because that file must not
    /// learn the layer identity type (D-28's structural half). Its record
    /// claimed that covered "the WHOLE reachable key space … every one of the
    /// 2^13 reachable keys" — but the reachable keys are subsets of the real
    /// `LayerId` `Debug` names, a disjoint input set, and injectivity of a hash
    /// over one input set says nothing about another.
    ///
    /// This test closes that gap on the side of the boundary where importing
    /// the registry is already legal, so the claim is made TRUE rather than
    /// narrowed. It builds each key exactly as the production site does —
    /// sorted, comma-joined — over every subset of `layer_registry::ALL`.
    ///
    /// Non-vacuity is asserted three ways: the vocabulary must be the real one
    /// and at least 13 names long, the enumeration must produce exactly
    /// `2^len` keys, and the distinct-content count must equal that.
    #[test]
    fn marker_content_is_injective_over_the_real_layer_vocabulary() {
        let mut names: Vec<String> = super::super::layer_registry::ALL
            .iter()
            .map(|id| format!("{id:?}"))
            .collect();
        names.sort();
        assert!(
            names.len() >= 13,
            "WR-07 non-vacuity: LayerId::ALL yielded only {} name(s); this sweep must run over \
             the REAL vocabulary, not a stale or empty list",
            names.len()
        );
        // Guard the enumeration against an unreasonably large enum rather than
        // silently taking minutes; 2^20 keys is already far past anything this
        // registry will hold.
        assert!(
            names.len() <= 20,
            "WR-07: LayerId::ALL has grown to {} names, so 2^{} subsets is no longer a cheap \
             exhaustive sweep. Decide deliberately whether to sample instead of enumerating — \
             and if you sample, say so in the record.",
            names.len(),
            names.len()
        );

        let mut seen: std::collections::HashMap<String, String> = std::collections::HashMap::new();
        let mut enumerated = 0usize;
        for mask in 0u32..(1u32 << names.len()) {
            let key = names
                .iter()
                .enumerate()
                .filter(|(i, _)| mask & (1u32 << i) != 0)
                .map(|(_, n)| n.as_str())
                .collect::<Vec<_>>()
                .join(",");
            enumerated = enumerated.saturating_add(1);
            let content = crate::output::attestation_downgrade_marker_content(&key);
            if let Some(prev) = seen.insert(content.clone(), key.clone()) {
                panic!(
                    "WR-07: marker-content collision between {prev:?} and {key:?} -> {content}. \
                     Two DIFFERENT downgraded-layer sets would share one marker, silently \
                     suppressing the second announcement — the collision hole WR-04's content \
                     check exists to close, here over the REAL reachable key space."
                );
            }
        }
        assert_eq!(
            enumerated,
            1usize << names.len(),
            "WR-07 non-vacuity: the enumeration produced {} key(s) for a {}-name vocabulary, \
             so the sweep itself is broken and the injectivity claim rests on nothing",
            enumerated,
            names.len()
        );
        assert_eq!(seen.len(), enumerated);
    }

    /// CR-01/D-28 end to end: nothing the downgrade banner leaves under the
    /// sessions tree may name a layer.
    ///
    /// The banner's per-session dedup marker is an ordinary user file under
    /// `%LOCALAPPDATA%\nono\sessions\…` — no DACL hardening, no mandatory
    /// label. The confined child can read it on the `Null` arm (same token),
    /// the `WriteRestricted` arm (`WRITE_RESTRICTED` restricts WRITE checks
    /// only) and the Low-IL arms (MIC defaults to `NO_WRITE_UP`; reads up are
    /// allowed). A round-2 fix wrote the plaintext `dedup_key` there, which
    /// made the marker the ONLY durable plaintext record of the downgraded
    /// layer set on exactly the two detail channels (`Stderr`, `None`) where
    /// every other surface deliberately withholds it.
    ///
    /// This drives the REAL writer, over a dedup key built from the REAL
    /// `LayerId::ALL` vocabulary, and then reads back every byte the call
    /// left on disk. It is deliberately not a unit test of the digest helper:
    /// the defect was in what the writer chose to persist, so the assertion
    /// has to be made against the filesystem.
    ///
    /// Non-vacuity is asserted explicitly — a run that wrote nothing would
    /// otherwise "pass" while proving nothing at all.
    #[test]
    fn downgrade_marker_files_never_contain_a_layer_name() {
        use crate::exec_strategy::attestation_downgrade_event::DowngradeDetailChannel;

        // Serialize against `output.rs`'s cold/warm latency measurement, which
        // writes under the same real sessions root; see
        // `crate::output::SESSIONS_ROOT_TEST_LOCK`.
        let _guard = crate::output::SESSIONS_ROOT_TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        // FAIL SECURE, in the ENUMERATION as well as in the read.
        //
        // Round 5 closed `let Ok(bytes) = fs::read(..) else { continue }`
        // below and left the identical shape in the function that PRODUCES
        // `files`. An unreadable file hides one file; an unreadable
        // DIRECTORY hides a whole subtree, and `entries.flatten()` hides
        // individual entries — and `assert_eq!(files.len(), 1)` cannot see
        // either, because a nested unreadable subdirectory still leaves the
        // one top-level marker in `files`. Both are now reported to the
        // caller so they land in `violations` with the same "this guard
        // cannot prove the subtree does not name a layer" wording.
        fn collect_files(
            dir: &std::path::Path,
            out: &mut Vec<std::path::PathBuf>,
            unreadable: &mut Vec<String>,
        ) {
            let entries = match std::fs::read_dir(dir) {
                Ok(entries) => entries,
                Err(e) => {
                    unreadable.push(format!(
                        "{}: UNREADABLE DIR ({e}) — this guard cannot prove the subtree below \
                         it does not name a layer, and an unscannable directory hides every \
                         file under it from the D-28 scan",
                        dir.display()
                    ));
                    return;
                }
            };
            for entry in entries {
                match entry {
                    Ok(entry) => {
                        let path = entry.path();
                        if path.is_dir() {
                            collect_files(&path, out, unreadable);
                        } else {
                            out.push(path);
                        }
                    }
                    Err(e) => unreadable.push(format!(
                        "{}: UNREADABLE ENTRY ({e}) — this guard cannot prove the entry it \
                         could not name does not name a layer",
                        dir.display()
                    )),
                }
            }
        }

        // Every layer this code can report as downgraded, in the exact
        // sorted comma-joined shape the production site builds.
        let mut names: Vec<String> = super::super::layer_registry::ALL
            .iter()
            .map(|id| format!("{id:?}"))
            .collect();
        names.sort();
        assert!(
            names.len() >= 13,
            "D-28 non-vacuity: LayerId::ALL yielded only {} name(s); the needle set must be \
             the real vocabulary, not a stale hand-written list",
            names.len()
        );
        let dedup_key = names.join(",");

        let session_id = format!(
            "test-d28-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("unix epoch")
                .as_nanos()
        );

        crate::output::print_attestation_downgrade_banner(
            names.len(),
            Some(&session_id),
            &dedup_key,
            // The worst case for disclosure: the channel that records
            // NOTHING anywhere else, so the marker would be the sole record.
            DowngradeDetailChannel::None,
        );

        let sessions_root = crate::state_paths::sessions_dir().expect("sessions dir");
        let session_dir = sessions_root.join(&session_id);

        let mut files = Vec::new();
        let mut unreadable: Vec<String> = Vec::new();
        collect_files(&session_dir, &mut files, &mut unreadable);

        // Non-vacuity FIRST: if the banner wrote nothing, the scan below is
        // trivially satisfied and would hide a restored plaintext write the
        // moment the marker path resolved again.
        //
        // ROUND-4 (requirement 1 sweep): `!files.is_empty()` is monotone in
        // the WRONG direction — it is more satisfied the more files exist, so
        // it could not distinguish "the one expected marker" from "one of two
        // expected files still being written". This announcement writes
        // EXACTLY one file (the dedup marker), so assert that, not a floor. A
        // second file appearing here is a D-28 event that must be reviewed,
        // not absorbed.
        assert_eq!(
            files.len(),
            1,
            "D-28 non-vacuity: the downgrade banner wrote {} file(s) under {}, expected \
             exactly 1 (the dedup marker). Zero means this scan proves nothing — the marker \
             path stopped resolving, fix that before trusting this guard. More than one means \
             a NEW artefact is being written to a child-readable path and needs its own D-28 \
             review, not a silently widened floor. Files: {files:?}. Unreadable during \
             enumeration: {unreadable:?}",
            files.len(),
            session_dir.display()
        );

        // FAIL SECURE: seed the violations from the enumeration. Anything the
        // walk could not open is a subtree or an entry this guard did not
        // scan, which is exactly the place a plaintext layer set could sit.
        let mut violations: Vec<String> = unreadable;
        for file in &files {
            // FAIL SECURE: an unreadable file is precisely the one that could
            // be hiding the plaintext, so it is a violation of this guard's
            // premise, not something to skip. The previous `else { continue }`
            // was silently fail-open in the phase's most security-relevant
            // gate.
            match std::fs::read(file) {
                Ok(bytes) => {
                    let text = String::from_utf8_lossy(&bytes).to_ascii_lowercase();
                    for name in &names {
                        if text.contains(&name.to_ascii_lowercase()) {
                            violations.push(format!("{}: contains {name:?}", file.display()));
                        }
                    }
                }
                Err(e) => violations.push(format!(
                    "{}: UNREADABLE ({e}) — this guard cannot prove the file does not name a \
                     layer, and an unscannable file is the one most likely to be hiding one",
                    file.display()
                )),
            }
        }

        let _ = std::fs::remove_dir_all(&session_dir);

        assert!(
            violations.is_empty(),
            "CR-01/D-28: {} violation(s) of this guard's premise — either a file written by \
             the downgrade banner names a confinement layer in plaintext, or a path under the \
             session tree could not be enumerated or read and so was never scanned at all. \
             Both are disqualifying: this tree sits under a sessions path the confined child \
             can read on the Null, WriteRestricted and Low-IL token arms:\n  {}",
            violations.len(),
            violations.join("\n  ")
        );
    }

    // ── Phase 118 Plan 07 (RCPT-01/D-02/D-03/D-04): receipt-wiring tests ──

    /// Reads back the single JSONL line this test's `sink_dir`/`session_id`
    /// combination should hold and returns the deserialized
    /// `nono::EnforcementReceipt` embedded in its `"receipt"` field. Parses
    /// generically (`serde_json::Value`) rather than depending on
    /// `receipt_sink.rs`'s private `ReceiptRecord` envelope type, which is
    /// not reachable from this file.
    fn read_last_receipt(sink_dir: &Path, session_id: &str) -> nono::EnforcementReceipt {
        let file_path = sink_dir.join(format!("{session_id}.jsonl"));
        let contents = std::fs::read_to_string(&file_path)
            .unwrap_or_else(|e| panic!("failed to read {}: {e}", file_path.display()));
        let last_line = contents
            .lines()
            .next_back()
            .unwrap_or_else(|| panic!("no lines in {}", file_path.display()));
        let value: serde_json::Value =
            serde_json::from_str(last_line).expect("parse JSONL receipt record");
        serde_json::from_value(value["receipt"].clone()).expect("parse EnforcementReceipt")
    }

    /// Test 1 (Task 1 behavior 1): `Proceed` writes a `Ran` receipt with a
    /// full 13-row census, before the gate returns `Ok`.
    #[test]
    fn proceed_branch_writes_a_ran_receipt_with_full_census() {
        let child = spawn_suspended_cmd();
        let job: HANDLE = unsafe {
            // SAFETY: see other tests in this module.
            CreateJobObjectW(std::ptr::null(), std::ptr::null())
        };
        assert!(!job.is_null(), "CreateJobObjectW failed");
        let assigned = unsafe {
            // SAFETY: both handles are owned by this test.
            AssignProcessToJobObject(job, child.process)
        };
        assert_ne!(assigned, 0, "AssignProcessToJobObject failed");

        let sink_dir = tempfile::tempdir().expect("tempdir");
        let session_id = "118-07-test-proceed-session";

        let result = apply_startup_attestation_gate_with_sink_dir(
            child.process,
            job,
            layer_registry::EntryPath::DirectCli,
            Some(WindowsTokenArm::Null),
            false,
            fully_applied_layers(),
            None,
            Some(session_id),
            sink_dir.path(),
            None,
        );
        unsafe {
            // SAFETY: `job` is a valid HANDLE this test owns.
            CloseHandle(job);
        }
        assert!(result.is_ok(), "expected Proceed, got {result:?}");

        let receipt = read_last_receipt(sink_dir.path(), session_id);
        assert_eq!(receipt.outcome, nono::SessionOutcome::Ran);
        assert_eq!(receipt.session_id, session_id);
        assert_eq!(
            receipt.layers.len(),
            nono::LayerId::ALL.len(),
            "receipt must carry a full 13-row census"
        );
    }

    /// Test 2 (Task 1 behavior 2): `Abort` still writes a `Refused` receipt
    /// with a full 13-row census — including the aborting layer's real
    /// status — before the gate returns `Err`. Mirrors
    /// `unconfirmed_abort_outcome_layer_returns_layer_attestation_failed`'s
    /// deterministic null-handle setup.
    #[test]
    fn abort_branch_writes_a_refused_receipt_with_full_census() {
        let job: HANDLE = unsafe {
            // SAFETY: see other tests in this module.
            CreateJobObjectW(std::ptr::null(), std::ptr::null())
        };
        assert!(!job.is_null(), "CreateJobObjectW failed");

        let sink_dir = tempfile::tempdir().expect("tempdir");
        let session_id = "118-07-test-abort-session";

        let result = apply_startup_attestation_gate_with_sink_dir(
            std::ptr::null_mut(),
            job,
            layer_registry::EntryPath::DirectCli,
            Some(WindowsTokenArm::Null),
            false,
            fully_applied_layers(),
            None,
            Some(session_id),
            sink_dir.path(),
            None,
        );
        unsafe {
            // SAFETY: `job` is a valid HANDLE this test owns.
            CloseHandle(job);
        }
        match result {
            Err(NonoError::LayerAttestationFailed { layer, .. }) => {
                assert_eq!(layer, "JobObjectContainment");
            }
            other => panic!("expected Err(LayerAttestationFailed), got {other:?}"),
        }

        let receipt = read_last_receipt(sink_dir.path(), session_id);
        assert_eq!(receipt.outcome, nono::SessionOutcome::Refused);
        assert_eq!(
            receipt.layers.len(),
            nono::LayerId::ALL.len(),
            "a Refused receipt must still carry the full 13-row census"
        );
        let containment_row = receipt
            .layers
            .iter()
            .find(|row| row.id == nono::LayerId::JobObjectContainment)
            .expect("census must include the aborting layer's own row");
        assert_eq!(
            containment_row.status,
            nono::LayerAttestationStatus::Unconfirmed,
            "the aborting layer's row must carry its real (Unconfirmed) status, not a \
             placeholder"
        );
    }

    /// Test 3 (Task 1 behavior 3): `ProceedDowngraded` writes a `Ran`
    /// receipt (the session DID run) whose census independently
    /// cross-checks against a freshly-computed `census_from_entries` call
    /// over the SAME input — the non-vacuity pattern this file's own
    /// `every_census_row_matches_an_independent_classify_row_call` (Plan
    /// 118-03) established, applied at the gate level.
    #[test]
    fn proceed_downgraded_branch_writes_a_ran_receipt_with_real_downgraded_status() {
        let child = spawn_suspended_cmd();
        let job: HANDLE = unsafe {
            // SAFETY: see other tests in this module.
            CreateJobObjectW(std::ptr::null(), std::ptr::null())
        };
        assert!(!job.is_null(), "CreateJobObjectW failed");
        let assigned = unsafe {
            // SAFETY: both handles are owned by this test.
            AssignProcessToJobObject(job, child.process)
        };
        assert_ne!(assigned, 0, "AssignProcessToJobObject failed");

        let mut applied = fully_applied_layers();
        applied.dacl_ancestor_traverse = layer_registry::LayerApplication::PartiallyApplied;

        // Independently-computed expected census, over the SAME shape of
        // input the gate itself builds — the non-vacuity cross-check.
        let expected_input = attestation::AttestationInput {
            child_process: child.process,
            containment_job: job,
            entry_path: layer_registry::EntryPath::DirectCli,
            token_arm: Some(WindowsTokenArm::Null),
            wfp_preconfirmed: false,
            agent_key_confirmed: false,
            applied,
            expected_session_sid: None,
            required_layers_override: &[],
            machine_required_layers: &[],
        };
        let expected_census =
            attestation::census_from_entries(layer_registry::all_entries(), &expected_input);
        let expected_traverse_row = expected_census
            .iter()
            .find(|row| row.id == nono::LayerId::DaclAncestorTraverse)
            .expect("expected census must include DaclAncestorTraverse")
            .status;

        let sink_dir = tempfile::tempdir().expect("tempdir");
        let session_id = "118-07-test-proceed-downgraded-session";

        let result = apply_startup_attestation_gate_with_sink_dir(
            child.process,
            job,
            layer_registry::EntryPath::DirectCli,
            Some(WindowsTokenArm::Null),
            false,
            applied,
            None,
            Some(session_id),
            sink_dir.path(),
            None,
        );
        unsafe {
            // SAFETY: `job` is a valid HANDLE this test owns.
            CloseHandle(job);
        }
        assert!(result.is_ok(), "expected ProceedDowngraded, got {result:?}");

        let receipt = read_last_receipt(sink_dir.path(), session_id);
        assert_eq!(
            receipt.outcome,
            nono::SessionOutcome::Ran,
            "ProceedDowngraded still RAN the session"
        );
        let receipt_traverse_row = receipt
            .layers
            .iter()
            .find(|row| row.id == nono::LayerId::DaclAncestorTraverse)
            .expect("receipt census must include DaclAncestorTraverse");
        assert_eq!(
            receipt_traverse_row.status, expected_traverse_row,
            "the downgraded row's status in the WRITTEN receipt must match an independently \
             computed census over the same input — not a stale or placeholder value"
        );
    }

    /// Test 4 (Task 1 behavior 4): a simulated `write_receipt` failure —
    /// forced by pointing `sink_dir` at a path where a plain FILE (not a
    /// directory) already exists, so `ensure_sink_guarded`'s
    /// `create_dir_all` cannot succeed — degrades (session proceeds) by
    /// default, and aborts when `require_receipts_override` simulates the
    /// machine-policy-required posture. Both directions driven from the SAME
    /// forced failure, so the assertion is non-vacuous both ways.
    #[test]
    fn write_failure_degrades_by_default_and_aborts_under_require_receipts() {
        // A path that cannot be `create_dir_all`'d: `<tempdir>/blocking-file`
        // exists as a FILE, and `<tempdir>/blocking-file/receipts` (this
        // test's `sink_dir`) therefore can never be created as a directory.
        let tmp = tempfile::tempdir().expect("tempdir");
        let blocking_file = tmp.path().join("blocking-file");
        std::fs::write(&blocking_file, b"not a directory").expect("write blocking file");
        let unwritable_sink_dir = blocking_file.join("receipts");

        // Direction 1: default posture (no override) degrades — the launch
        // still PROCEEDS despite the forced write failure.
        {
            let child = spawn_suspended_cmd();
            let job: HANDLE = unsafe {
                // SAFETY: see other tests in this module.
                CreateJobObjectW(std::ptr::null(), std::ptr::null())
            };
            assert!(!job.is_null(), "CreateJobObjectW failed");
            let assigned = unsafe {
                // SAFETY: both handles are owned by this test.
                AssignProcessToJobObject(job, child.process)
            };
            assert_ne!(assigned, 0, "AssignProcessToJobObject failed");

            let result = apply_startup_attestation_gate_with_sink_dir(
                child.process,
                job,
                layer_registry::EntryPath::DirectCli,
                Some(WindowsTokenArm::Null),
                false,
                fully_applied_layers(),
                None,
                Some("118-07-test-write-failure-degrade-session"),
                &unwritable_sink_dir,
                Some(false),
            );
            unsafe {
                // SAFETY: `job` is a valid HANDLE this test owns.
                CloseHandle(job);
            }
            assert!(
                result.is_ok(),
                "a receipt-write failure must degrade (session proceeds) by default, got \
                 {result:?}"
            );
            assert!(
                !unwritable_sink_dir
                    .join("118-07-test-write-failure-degrade-session.jsonl")
                    .exists(),
                "the forced failure must mean no receipt file was actually written"
            );
        }

        // Direction 2 (fail_closed / require_receipts): the SAME forced
        // write failure, with the machine-policy posture simulated as
        // `require_receipts=true`, must abort the launch instead.
        {
            let child = spawn_suspended_cmd();
            let job: HANDLE = unsafe {
                // SAFETY: see other tests in this module.
                CreateJobObjectW(std::ptr::null(), std::ptr::null())
            };
            assert!(!job.is_null(), "CreateJobObjectW failed");
            let assigned = unsafe {
                // SAFETY: both handles are owned by this test.
                AssignProcessToJobObject(job, child.process)
            };
            assert_ne!(assigned, 0, "AssignProcessToJobObject failed");

            let result = apply_startup_attestation_gate_with_sink_dir(
                child.process,
                job,
                layer_registry::EntryPath::DirectCli,
                Some(WindowsTokenArm::Null),
                false,
                fully_applied_layers(),
                None,
                Some("118-07-test-write-failure-require-receipts-session"),
                &unwritable_sink_dir,
                Some(true),
            );
            unsafe {
                // SAFETY: `job` is a valid HANDLE this test owns.
                CloseHandle(job);
            }
            match result {
                Err(NonoError::LayerAttestationFailed { layer, .. }) => {
                    assert_eq!(layer, "EnforcementReceiptEmitter");
                }
                other => panic!(
                    "require_receipts=true combined with a forced write failure must abort \
                     the launch, got {other:?}"
                ),
            }
        }
    }

    // -----------------------------------------------------------------------
    // Phase 126.1 plan 11: agent projections at the attestation gate
    // -----------------------------------------------------------------------

    const AGENT_SCHEMA: &str = include_str!("../../tests/fixtures/agent-record.schema.json");
    const AGENT_SID: &str = "126-11-agent-record-session";
    /// The WriteRestricted arm's synthetic per-session restricting SID.
    const AGENT_RESTRICTING_SID: &str = "S-1-5-117-126-18-11-1";
    const NOW: u64 = 1_700_000_123;

    // Field order is drop order: the context (and the record hold it may
    // carry, plan 19) drops before the sink tempdir is removed.
    struct AgentRun {
        ctx: super::super::agent_session::AgentSessionContext,
        sink: tempfile::TempDir,
        result: Result<()>,
    }

    fn chain_records(sink: &Path, sid: &str) -> Vec<serde_json::Value> {
        let text = std::fs::read_to_string(sink.join(format!("{sid}.jsonl"))).unwrap();
        text.lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    fn agent_row_status(receipt: &nono::EnforcementReceipt) -> nono::LayerAttestationStatus {
        receipt
            .layers
            .iter()
            .find(|r| r.id == nono::LayerId::AgentKeyInjection)
            .unwrap()
            .status
    }

    /// Drive the real gate for an agent session against a real suspended,
    /// job-contained child. `pre` runs after the session directory exists and
    /// before the gate (failure injection).
    fn run_agent_gate(
        applied: layer_registry::AppliedLayers,
        child_read_sids: Vec<String>,
        gate_session_id: &str,
        pre: impl FnOnce(&super::super::agent_session::AgentSessionContext),
    ) -> AgentRun {
        run_agent_gate_with(
            applied,
            child_read_sids,
            gate_session_id,
            |sink| sink.to_path_buf(),
            None,
            |ctx| pre(ctx),
        )
    }

    /// [`run_agent_gate`] with the gate's sink directory derived from the
    /// session tempdir (`gate_sink`), an explicit `require_receipts` override,
    /// and a mutable view of the context before the gate (plan 20).
    fn run_agent_gate_with(
        applied: layer_registry::AppliedLayers,
        child_read_sids: Vec<String>,
        gate_session_id: &str,
        gate_sink: impl FnOnce(&Path) -> std::path::PathBuf,
        require_receipts_override: Option<bool>,
        pre: impl FnOnce(&mut super::super::agent_session::AgentSessionContext),
    ) -> AgentRun {
        // Phase 126.1 plan 18: agent sessions run only on the measured
        // WriteRestricted arm (`AGENT_SESSION_MEASURED_ARMS`), so the gate is
        // driven on that arm with a child that really carries the token.
        let child = spawn_suspended_cmd_write_restricted(AGENT_RESTRICTING_SID);
        let job: HANDLE = unsafe {
            // SAFETY: CreateJobObjectW with null name + attributes.
            CreateJobObjectW(std::ptr::null(), std::ptr::null())
        };
        assert!(!job.is_null(), "CreateJobObjectW failed");
        let assigned = unsafe {
            // SAFETY: both handles are owned by this test.
            AssignProcessToJobObject(job, child.process)
        };
        assert_ne!(assigned, 0, "AssignProcessToJobObject failed");

        let sink = tempfile::tempdir().unwrap();
        let dir = SessionDir::create_in(sink.path(), AGENT_SID).unwrap();
        let mut ctx = super::super::agent_session::AgentSessionContext::for_test(
            dir,
            AGENT_SID,
            vec!["USERKEY_VAR".to_string()],
        );
        pre(&mut ctx);
        let gate_sink_dir = gate_sink(sink.path());
        let gate = AgentGate {
            ctx: &ctx,
            child_read_sids,
            now_unix: NOW,
        };
        let result = apply_startup_attestation_gate_for_agent_with_sink_dir(
            child.process,
            job,
            layer_registry::EntryPath::DirectCli,
            Some(WindowsTokenArm::WriteRestricted),
            false,
            applied,
            Some(AGENT_RESTRICTING_SID),
            Some(gate_session_id),
            &gate_sink_dir,
            require_receipts_override,
            Some(&gate),
        );
        unsafe {
            // SAFETY: `job` is a valid HANDLE this test owns.
            CloseHandle(job);
        }
        AgentRun { sink, ctx, result }
    }

    /// The production child read SID set for the WriteRestricted arm: the
    /// launch's own restricting SID (plan 19: an empty set is refused).
    fn gate_sids() -> Vec<String> {
        vec![AGENT_RESTRICTING_SID.to_string()]
    }

    fn proceed_run() -> AgentRun {
        run_agent_gate(fully_applied_layers(), gate_sids(), AGENT_SID, |_| {})
    }

    fn abort_run() -> AgentRun {
        let mut applied = fully_applied_layers();
        applied.mandatory_integrity_label = layer_registry::LayerApplication::NotApplied;
        run_agent_gate(applied, gate_sids(), AGENT_SID, |_| {})
    }

    /// REQ-END-20 predicate: no agent record is visible for the session.
    fn agent_record_absent(ctx: &super::super::agent_session::AgentSessionContext) -> bool {
        !ctx.paths.agent.exists()
    }

    fn read_receipt_json(
        ctx: &super::super::agent_session::AgentSessionContext,
    ) -> nono::EnforcementReceipt {
        serde_json::from_slice(&std::fs::read(&ctx.paths.receipt).unwrap()).unwrap()
    }

    #[test]
    fn agent_record_proceed_confirms_census_and_writes_both_files() {
        let run = proceed_run();
        assert!(run.result.is_ok(), "{:?}", run.result);
        let receipt = read_receipt_json(&run.ctx);
        assert_eq!(receipt.outcome, nono::SessionOutcome::Ran);
        assert_eq!(
            agent_row_status(&receipt),
            nono::LayerAttestationStatus::Confirmed
        );
        assert!(run.ctx.paths.agent.exists());
        // Phase 126.1 plan 18: the session ran on the measured arm, and the
        // RestrictedToken live probe confirmed this launch's own restricting
        // SID on the child (not a Null-arm stand-in).
        assert_eq!(receipt.token_arm, Some(nono::TokenArm::WriteRestricted));
        let restricted = receipt
            .layers
            .iter()
            .find(|r| r.id == nono::LayerId::RestrictedToken)
            .unwrap();
        assert_eq!(restricted.status, nono::LayerAttestationStatus::Confirmed);
    }

    #[test]
    fn agent_record_receipt_json_hash_equals_chain_leaf_hash() {
        let run = proceed_run();
        assert!(run.result.is_ok(), "{:?}", run.result);
        let bytes = std::fs::read(&run.ctx.paths.receipt).unwrap();
        let leaf = nono::hash_receipt_event(&bytes);
        let records = chain_records(run.sink.path(), AGENT_SID);
        let last = records.last().unwrap();
        assert_eq!(last["leaf_hash"], serde_json::to_value(leaf).unwrap());
    }

    #[test]
    fn agent_record_json_validates_against_the_schema_and_matches_the_context() {
        let run = proceed_run();
        assert!(run.result.is_ok(), "{:?}", run.result);
        let value: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&run.ctx.paths.agent).unwrap()).unwrap();
        let schema: serde_json::Value = serde_json::from_str(AGENT_SCHEMA).unwrap();
        let validator = jsonschema::validator_for(&schema).unwrap();
        assert!(validator.is_valid(&value), "schema rejected {value}");
        let rec: nono::AgentSessionRecord = serde_json::from_value(value).unwrap();
        let receipt = read_receipt_json(&run.ctx);
        assert_eq!(rec.session_id, receipt.session_id);
        assert_eq!(rec.key_id, run.ctx.key_id);
        assert_eq!(rec.key_expires_at_unix, run.ctx.key_expires_at_unix);
        assert_eq!(rec.injected_on, run.ctx.injected_on);
        assert_eq!(rec.direct_gateway, run.ctx.direct_gateway);
        assert_eq!(rec.profile_version, run.ctx.profile_version);
        assert_eq!(rec.proxy_port, run.ctx.proxy_port);
        assert_eq!(rec.proxy_port, 49152);
    }

    #[test]
    fn agent_record_written_at_comes_from_the_supervisor_clock() {
        let run = proceed_run();
        let rec: nono::AgentSessionRecord =
            serde_json::from_slice(&std::fs::read(&run.ctx.paths.agent).unwrap()).unwrap();
        assert_eq!(rec.written_at_unix, NOW);
    }

    #[test]
    fn agent_record_abort_writes_refused_receipt_and_no_agent_record() {
        let run = abort_run();
        assert!(run.result.is_err());
        let receipt = read_receipt_json(&run.ctx);
        assert_eq!(receipt.outcome, nono::SessionOutcome::Refused);
        assert!(
            agent_record_absent(&run.ctx),
            "REQ-END-20: a refused gate decision must not leave an agent record"
        );
        let records = chain_records(run.sink.path(), AGENT_SID);
        assert_eq!(records.last().unwrap()["receipt"]["outcome"], "Refused");
    }

    /// Perturbation proof for REQ-END-20: if the record were written
    /// unconditionally (even on the Abort path) the predicate the Abort test
    /// relies on trips. A scratch edit of the Abort arm was also checked by hand.
    #[test]
    fn agent_record_unconditional_write_would_fail_req_end_20() {
        let run = abort_run();
        assert!(agent_record_absent(&run.ctx));
        let rec = nono::AgentSessionRecord {
            schema_version: nono::AGENT_RECORD_SCHEMA_VERSION,
            session_id: AGENT_SID.to_string(),
            agent_id: run.ctx.agent_id,
            purpose: run.ctx.purpose,
            key_id: run.ctx.key_id,
            key_expires_at_unix: run.ctx.key_expires_at_unix,
            injected_on: run.ctx.injected_on.clone(),
            direct_gateway: run.ctx.direct_gateway,
            profile_version: run.ctx.profile_version,
            proxy_port: run.ctx.proxy_port,
            written_at_unix: NOW,
        };
        run.ctx.dir.write_agent_json(&rec).unwrap();
        assert!(
            !agent_record_absent(&run.ctx),
            "the REQ-END-20 predicate must detect an unconditionally written record"
        );
    }

    #[test]
    fn agent_record_non_agent_session_is_not_applicable_and_writes_nothing() {
        let child = spawn_suspended_cmd();
        let job: HANDLE = unsafe {
            // SAFETY: see other tests in this module.
            CreateJobObjectW(std::ptr::null(), std::ptr::null())
        };
        assert!(!job.is_null());
        assert_ne!(unsafe { AssignProcessToJobObject(job, child.process) }, 0);
        let sink = tempfile::tempdir().unwrap();
        let result = apply_startup_attestation_gate_with_sink_dir(
            child.process,
            job,
            layer_registry::EntryPath::DirectCli,
            Some(WindowsTokenArm::Null),
            false,
            fully_applied_layers(),
            None,
            Some(AGENT_SID),
            sink.path(),
            None,
        );
        unsafe {
            // SAFETY: `job` is a valid HANDLE this test owns.
            CloseHandle(job);
        }
        assert!(result.is_ok(), "{result:?}");
        let records = chain_records(sink.path(), AGENT_SID);
        let receipt: nono::EnforcementReceipt =
            serde_json::from_value(records.last().unwrap()["receipt"].clone()).unwrap();
        assert_eq!(
            agent_row_status(&receipt),
            nono::LayerAttestationStatus::NotApplicable
        );
        assert!(!sink.path().join(AGENT_SID).exists());
    }

    #[test]
    fn agent_record_write_failure_refuses_and_reconciles() {
        // A pre-existing agent record makes the create_new write fail.
        let run = run_agent_gate(fully_applied_layers(), gate_sids(), AGENT_SID, |ctx| {
            std::fs::write(&ctx.paths.agent, b"planted").unwrap();
        });
        assert!(
            matches!(&run.result, Err(NonoError::LayerAttestationFailed { layer, .. }) if layer == "AgentSessionFiles"),
            "{:?}",
            run.result
        );
        assert!(agent_record_absent(&run.ctx));
        assert_eq!(
            read_receipt_json(&run.ctx).outcome,
            nono::SessionOutcome::Refused
        );
        let records = chain_records(run.sink.path(), AGENT_SID);
        assert_eq!(records.last().unwrap()["receipt"]["outcome"], "Refused");
    }

    #[test]
    fn agent_record_grant_failure_refuses_and_reconciles() {
        let run = run_agent_gate(
            fully_applied_layers(),
            vec!["not-a-sid".to_string()],
            AGENT_SID,
            |_| {},
        );
        assert!(run.result.is_err());
        assert!(agent_record_absent(&run.ctx));
        assert_eq!(
            read_receipt_json(&run.ctx).outcome,
            nono::SessionOutcome::Refused
        );
    }

    #[test]
    fn agent_record_receipt_write_failure_refuses() {
        // A pre-existing receipt projection makes the first create_new fail.
        let run = run_agent_gate(fully_applied_layers(), gate_sids(), AGENT_SID, |ctx| {
            std::fs::write(&ctx.paths.receipt, b"planted").unwrap();
        });
        assert!(run.result.is_err());
        assert!(agent_record_absent(&run.ctx));
    }

    #[test]
    fn agent_record_session_id_mismatch_refuses() {
        let run = run_agent_gate(
            fully_applied_layers(),
            gate_sids(),
            "126-11-some-other-session",
            |_| {},
        );
        assert!(run.result.is_err());
        assert!(agent_record_absent(&run.ctx));
    }

    #[test]
    fn agent_record_resume_failure_reconcile_deletes_record_and_rewrites_refused() {
        let run = proceed_run();
        assert!(run.result.is_ok());
        assert!(run.ctx.paths.agent.exists());
        let mut refused_receipt = read_receipt_json(&run.ctx);
        refused_receipt.outcome = nono::SessionOutcome::Refused;
        let refused = serde_json::to_vec(&refused_receipt).unwrap();
        reconcile_agent_projections(&run.ctx, Some(&refused));
        assert!(agent_record_absent(&run.ctx));
        assert_eq!(
            read_receipt_json(&run.ctx).outcome,
            nono::SessionOutcome::Refused
        );
    }

    #[test]
    fn agent_record_child_sid_gets_read_only_never_write() {
        let package_sid = "S-1-15-2-1-2-3-4-5-6-7".to_string();
        let run = run_agent_gate(
            fully_applied_layers(),
            vec![package_sid.clone()],
            AGENT_SID,
            |_| {},
        );
        assert!(run.result.is_ok(), "{:?}", run.result);
        for file in [&run.ctx.paths.receipt, &run.ctx.paths.agent] {
            let sddl = nono::dacl_to_sddl(file).unwrap();
            assert!(
                sddl.contains(&package_sid),
                "child read ACE missing: {sddl}"
            );
        }
        crate::agent_session_files::check_record_dacls(
            &run.ctx.paths,
            &nono::current_user_sid_string().unwrap(),
            &[package_sid],
            true,
        )
        .unwrap();
    }

    /// Phase 126.1 plan 19: the gate seals the directory (OWNER RIGHTS ACE)
    /// and an empty child SID set is refused rather than checked vacuously.
    #[test]
    fn agent_record_gate_seals_dir_and_refuses_empty_child_sids() {
        let run = proceed_run();
        assert!(run.result.is_ok(), "{:?}", run.result);
        let dir_sddl = nono::dacl_to_sddl(&run.ctx.paths.dir).unwrap();
        assert!(dir_sddl.contains(";;;OW)"), "sealed: {dir_sddl}");
        for file in [&run.ctx.paths.receipt, &run.ctx.paths.agent] {
            let sddl = nono::dacl_to_sddl(file).unwrap();
            assert!(sddl.contains("(A;;FR;;;OW)"), "{sddl}");
            assert!(sddl.contains(AGENT_RESTRICTING_SID), "{sddl}");
        }

        let empty = run_agent_gate(fully_applied_layers(), Vec::new(), AGENT_SID, |_| {});
        assert!(
            matches!(&empty.result, Err(NonoError::LayerAttestationFailed { layer, .. }) if layer == "AgentSessionFiles"),
            "{:?}",
            empty.result
        );
        assert!(agent_record_absent(&empty.ctx));
    }

    // -----------------------------------------------------------------------
    // Phase 126.1 plan 30: refusal records state what actually happened,
    // exactly once (R2-B-WR-02, R2-B-IN-05, R2-B-IN-06)
    // -----------------------------------------------------------------------

    /// What `run_post_spawn_refusal` leaves behind.
    struct RefusedRun {
        ctx: super::super::agent_session::AgentSessionContext,
        sink: tempfile::TempDir,
        result: Result<()>,
        pid: u32,
    }

    /// Drive the real gate (with the attestation decision injected) against a
    /// real suspended WriteRestricted child, then do exactly what
    /// `refuse_spawned_child` does on an `Err`: the stage-aware real-pid
    /// refusal emission, into the test sink.
    fn run_post_spawn_refusal(
        decide: impl FnOnce(
            attestation::AttestationInput<'_>,
        ) -> Result<attestation::AttestationDecision>,
        gate_sink: impl FnOnce(&Path) -> std::path::PathBuf,
        stage: PostSpawnStage,
    ) -> RefusedRun {
        let child = spawn_suspended_cmd_write_restricted(AGENT_RESTRICTING_SID);
        let job: HANDLE = unsafe {
            // SAFETY: CreateJobObjectW with null name + attributes.
            CreateJobObjectW(std::ptr::null(), std::ptr::null())
        };
        assert!(!job.is_null(), "CreateJobObjectW failed");
        let assigned = unsafe {
            // SAFETY: both handles are owned by this test.
            AssignProcessToJobObject(job, child.process)
        };
        assert_ne!(assigned, 0, "AssignProcessToJobObject failed");
        let sink = tempfile::tempdir().unwrap();
        let dir = SessionDir::create_in(sink.path(), AGENT_SID).unwrap();
        let ctx = super::super::agent_session::AgentSessionContext::for_test(
            dir,
            AGENT_SID,
            vec!["USERKEY_VAR".to_string()],
        );
        let gate_sink_dir = gate_sink(sink.path());
        let gate = AgentGate {
            ctx: &ctx,
            child_read_sids: gate_sids(),
            now_unix: NOW,
        };
        let result = apply_startup_attestation_gate_with_decider(
            child.process,
            job,
            layer_registry::EntryPath::DirectCli,
            Some(WindowsTokenArm::WriteRestricted),
            false,
            fully_applied_layers(),
            Some(AGENT_RESTRICTING_SID),
            Some(AGENT_SID),
            &gate_sink_dir,
            None,
            Some(&gate),
            decide,
        );
        // SAFETY: `child.process` is a live process handle this test owns.
        let pid = unsafe { GetProcessId(child.process) };
        if result.is_err() {
            emit_post_spawn_refusal_parts(
                sink.path(),
                child.process,
                job,
                WindowsTokenArm::WriteRestricted,
                false,
                fully_applied_layers(),
                Some(AGENT_RESTRICTING_SID),
                Some(AGENT_SID),
                Some(&ctx),
                stage,
            );
        }
        unsafe {
            // SAFETY: `job` is a valid HANDLE this test owns.
            CloseHandle(job);
        }
        RefusedRun {
            ctx,
            sink,
            result,
            pid,
        }
    }

    fn refused_records(run: &RefusedRun) -> Vec<serde_json::Value> {
        chain_records(run.sink.path(), AGENT_SID)
    }

    fn assert_one_refused_with_real_pid(run: &RefusedRun) {
        assert_ne!(run.pid, 0, "the test process has a real pid");
        let records = refused_records(run);
        let refused: Vec<&serde_json::Value> = records
            .iter()
            .filter(|r| r["receipt"]["outcome"] == "Refused")
            .collect();
        assert_eq!(refused.len(), 1, "exactly one Refused record: {records:?}");
        assert_eq!(
            records.len(),
            1,
            "no Ran or second record in the chain: {records:?}"
        );
        let receipt = &refused[0]["receipt"];
        assert_eq!(receipt["pid"], run.pid, "the REAL pid, never 0");
        assert_eq!(receipt["token_arm"], "WriteRestricted");
        // The projection is the same record.
        let projection = read_receipt_json(&run.ctx);
        assert_eq!(projection.outcome, nono::SessionOutcome::Refused);
        assert_eq!(projection.pid, run.pid);
        assert!(run.ctx.refused_chained(), "the context records the chain");
    }

    #[test]
    fn agent_refusal_truth_attest_err_real_pid() {
        let run = run_post_spawn_refusal(
            |_| {
                Err(NonoError::LayerAttestationFailed {
                    layer: "InjectedLayer".to_string(),
                    reason: "injected attest_and_decide failure".to_string(),
                })
            },
            |sink| sink.to_path_buf(),
            PostSpawnStage::Gate,
        );
        assert!(
            matches!(&run.result, Err(NonoError::LayerAttestationFailed { layer, .. }) if layer == "InjectedLayer"),
            "{:?}",
            run.result
        );
        assert_one_refused_with_real_pid(&run);
        assert!(
            !run.ctx.paths.agent.exists(),
            "no agent record (REQ-END-20)"
        );
    }

    #[test]
    fn agent_refusal_truth_ran_write_err_real_pid() {
        // The gate's chain write fails (the sink is a file) after the real
        // decision said Proceed; the refusal then goes to the working sink.
        let run = run_post_spawn_refusal(
            attestation::attest_and_decide,
            blocked_sink,
            PostSpawnStage::Gate,
        );
        assert!(
            matches!(&run.result, Err(NonoError::LayerAttestationFailed { layer, .. }) if layer == "EnforcementReceiptEmitter"),
            "{:?}",
            run.result
        );
        assert_one_refused_with_real_pid(&run);
        assert!(!run.ctx.paths.agent.exists());
    }

    #[test]
    fn agent_refusal_truth_gate_abort_not_duplicated() {
        // The gate's own Abort arm already chained a Refused record with the
        // real pid; the post-spawn handler must add nothing.
        let mut applied = fully_applied_layers();
        applied.mandatory_integrity_label = layer_registry::LayerApplication::NotApplied;
        let run = run_agent_gate(applied, gate_sids(), AGENT_SID, |_| {});
        assert!(run.result.is_err());
        assert!(run.ctx.refused_chained(), "the Abort arm marks the chain");
        let records = chain_records(run.sink.path(), AGENT_SID);
        assert_eq!(records.len(), 1, "{records:?}");
        assert_ne!(records[0]["receipt"]["pid"], 0);
        assert!(!post_spawn_refusal_owed(
            true,
            run.ctx.refused_chained(),
            PostSpawnStage::Gate
        ));
    }

    #[test]
    fn agent_refusal_truth_owed_rule() {
        // Agent session: owed unless already chained, whatever the stage.
        for stage in [
            PostSpawnStage::Containment,
            PostSpawnStage::Limits,
            PostSpawnStage::Gate,
            PostSpawnStage::ChainHold,
            PostSpawnStage::HoldMissing,
            PostSpawnStage::Resume,
        ] {
            assert!(post_spawn_refusal_owed(true, false, stage), "{stage:?}");
            assert!(!post_spawn_refusal_owed(true, true, stage), "{stage:?}");
        }
        // Non-agent session: unchanged (the gate wrote its own record).
        assert!(post_spawn_refusal_owed(
            false,
            false,
            PostSpawnStage::Resume
        ));
        assert!(post_spawn_refusal_owed(
            false,
            false,
            PostSpawnStage::Containment
        ));
        assert!(!post_spawn_refusal_owed(false, false, PostSpawnStage::Gate));
    }

    #[test]
    fn agent_refusal_truth_never_spawned_stays_pid0() {
        // No process was created: the unspawned writer is the right record,
        // and it is the only one that may carry pid 0.
        let sink = tempfile::tempdir().unwrap();
        let dir = SessionDir::create_in(sink.path(), "126-30-never-spawned").unwrap();
        emit_unspawned_refusal_receipt_after_mint_in(
            sink.path(),
            "126-30-never-spawned",
            Some(&dir),
            None,
        );
        let records = chain_records(sink.path(), "126-30-never-spawned");
        assert_eq!(records.len(), 1, "{records:?}");
        assert_eq!(records[0]["receipt"]["outcome"], "Refused");
        assert_eq!(records[0]["receipt"]["pid"], 0);
        assert!(records[0]["receipt"]["token_arm"].is_null());
        assert!(!dir.paths().agent.exists());
    }

    #[test]
    fn agent_refusal_truth_rewrite_fail_no_second_record() {
        // The chain write of the Refused record succeeds; the projection
        // rewrite fails (a pre-created temp file blocks `create_new`). The
        // context must still record that a Refused record is chained, so the
        // guard (agent_session.rs half of this test) emits no second one.
        let child = spawn_suspended_cmd_write_restricted(AGENT_RESTRICTING_SID);
        let sink = tempfile::tempdir().unwrap();
        let dir = SessionDir::create_in(sink.path(), AGENT_SID).unwrap();
        let ctx =
            super::super::agent_session::AgentSessionContext::for_test(dir, AGENT_SID, Vec::new());
        std::fs::write(
            ctx.paths.dir.join(format!("{AGENT_SID}.receipt.json.tmp")),
            b"blocker",
        )
        .unwrap();
        emit_pre_gate_refusal_receipt_in(
            sink.path(),
            child.process,
            std::ptr::null_mut(),
            layer_registry::EntryPath::DirectCli,
            Some(WindowsTokenArm::WriteRestricted),
            false,
            fully_applied_layers(),
            Some(AGENT_RESTRICTING_SID),
            Some(AGENT_SID),
            Some(&ctx),
        );
        // Plan 126.1-66 (R5-C-IN-02): the rewrite failed, the (absent) stale
        // projection counts as removed, and the Refused projection is then
        // written directly (CREATE_NEW): the session is not left without one.
        assert_eq!(
            read_receipt_json(&ctx).outcome,
            nono::SessionOutcome::Refused,
            "the Refused projection is written after the failed rewrite"
        );
        assert!(!ctx.projection_stale());
        assert!(ctx.refused_chained());
        let records = chain_records(sink.path(), AGENT_SID);
        assert_eq!(records.len(), 1, "{records:?}");
        assert_eq!(records[0]["receipt"]["outcome"], "Refused");
        assert_ne!(records[0]["receipt"]["pid"], 0);
    }

    /// Plan 41 (R3-B-WR-01): a gate that wrote the `Ran` projections, then a
    /// refusal whose corrective chain write fails (the sink is unusable).
    /// Returns the run and the (suspended) process the refusal is about.
    fn refused_with_sink_down() -> (AgentRun, SuspendedTestProcess) {
        let run = proceed_run();
        assert!(run.result.is_ok(), "{:?}", run.result);
        assert!(run.ctx.paths.receipt.exists(), "Ran projection written");
        assert!(run.ctx.paths.agent.exists(), "agent record written");
        assert_eq!(
            read_receipt_json(&run.ctx).outcome,
            nono::SessionOutcome::Ran
        );
        let child = spawn_suspended_cmd_write_restricted(AGENT_RESTRICTING_SID);
        let broken = blocked_sink(run.sink.path());
        emit_post_spawn_refusal_parts(
            &broken,
            child.process,
            std::ptr::null_mut(),
            WindowsTokenArm::WriteRestricted,
            false,
            fully_applied_layers(),
            Some(AGENT_RESTRICTING_SID),
            Some(AGENT_SID),
            Some(&run.ctx),
            PostSpawnStage::Resume,
        );
        (run, child)
    }

    /// R3-B-WR-01: the corrective chain write failed, so no `Ran` projection
    /// may outlive the refusal.
    #[test]
    fn agent_refusal_no_stale_ran_projection() {
        let (run, _child) = refused_with_sink_down();
        assert!(!run.ctx.refused_chained(), "no Refused record was chained");
        assert!(
            !run.ctx.paths.receipt.exists(),
            "a stale Ran receipt projection survived the refusal"
        );
        assert!(!run.ctx.paths.agent.exists(), "the agent record survived");
    }

    /// R3-B-WR-01: the sink recovers before the guard's finish. The fallback
    /// record names the real pid of the process that existed.
    #[test]
    fn agent_refusal_fallback_carries_real_pid() {
        let (run, child) = refused_with_sink_down();
        // SAFETY: `child.process` is a live process handle this test owns.
        let pid = unsafe { GetProcessId(child.process) };
        assert_ne!(pid, 0);
        assert_eq!(run.ctx.post_spawn_pid(), Some(pid), "the pid was recorded");

        // The guard's fallback (receipt absent): emits through the working sink.
        emit_unspawned_refusal_receipt_after_mint_in(
            run.sink.path(),
            AGENT_SID,
            Some(&run.ctx.dir),
            run.ctx.post_spawn_pid(),
        );
        let records = chain_records(run.sink.path(), AGENT_SID);
        let refused: Vec<&serde_json::Value> = records
            .iter()
            .filter(|r| r["receipt"]["outcome"] == "Refused")
            .collect();
        assert_eq!(refused.len(), 1, "exactly one Refused record: {records:?}");
        assert_eq!(refused[0]["receipt"]["pid"], pid, "the real pid, not 0");
        let projection = read_receipt_json(&run.ctx);
        assert_eq!(projection.outcome, nono::SessionOutcome::Refused);
        assert_eq!(projection.pid, pid);
    }

    /// R3-B-WR-01: the sink is still down at finish. No projection claims
    /// anything; the last chain record is the (earlier) Ran record, which
    /// plan 126.1-44 states in the contract table.
    #[test]
    fn agent_refusal_fallback_sink_still_down() {
        let (run, _child) = refused_with_sink_down();
        let broken = run.sink.path().join("sink-is-a-file");
        emit_unspawned_refusal_receipt_after_mint_in(
            &broken,
            AGENT_SID,
            Some(&run.ctx.dir),
            run.ctx.post_spawn_pid(),
        );
        assert!(
            !run.ctx.paths.receipt.exists(),
            "a failed chain write must leave no projection"
        );
        let records = chain_records(run.sink.path(), AGENT_SID);
        assert_eq!(
            records.last().unwrap()["receipt"]["outcome"],
            "Ran",
            "the Ran record stays the last chain record: {records:?}"
        );
    }

    // -----------------------------------------------------------------------
    // Phase 126.1 plan 52 (R4-B-WR-04): no `Ran` projection outlives a refusal
    // while a third party holds the file
    // -----------------------------------------------------------------------

    /// After `proceed_run`: chain the corrective `Refused` record (the test
    /// sink is the gate's), mark it chained, and return its projection bytes.
    fn chain_refused_record(run: &AgentRun) -> Vec<u8> {
        let mut refused = read_receipt_json(&run.ctx);
        refused.outcome = nono::SessionOutcome::Refused;
        crate::receipt_sink::ReceiptWriter::new(AGENT_SID.to_string(), run.sink.path())
            .unwrap()
            .write_receipt(&refused)
            .unwrap();
        run.ctx.mark_refused_chained();
        serde_json::to_vec(&refused).unwrap()
    }

    /// Plan 126.1-66 (R5-C-IN-11): `holder` is released by the first-failure
    /// hook of `remove_stale_projection_bounded`, never on a timer. The
    /// returned flag says whether the hook fired (a failed attempt happened,
    /// so the file really was contended). The hook is cleared when the
    /// returned guard drops; an unfired hook releases the holder then.
    fn release_on_first_failure(
        holder: crate::agent_session_files::ScannerHold,
    ) -> (
        stale_removal_test_hook::Installed,
        std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) {
        let fired = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = std::sync::Arc::clone(&fired);
        let installed = stale_removal_test_hook::install(Box::new(move || {
            flag.store(true, std::sync::atomic::Ordering::SeqCst);
            holder.release();
        }));
        (installed, fired)
    }

    fn hook_fired(fired: &std::sync::atomic::AtomicBool) -> bool {
        fired.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Plan 126.1-66 (R5-C-IN-06): the tests that reach a stale-projection
    /// `nono_security` callsite serialise on the shared lock and reach it
    /// inside `capture_logs` (plan 52 deviation 6: callsite-interest caching).
    fn stale_serial() -> std::sync::MutexGuard<'static, ()> {
        stale_removal_test_hook::STALE_WARNING_SERIAL
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The fixed reconcile warning lines in `logs`.
    fn stale_warning_lines(logs: &str) -> Vec<&str> {
        logs.lines()
            .filter(|l| l.contains(STALE_PROJECTION_WARNING))
            .collect()
    }

    /// The JSON value of the projection's leaf hash (the contract's validity
    /// rule compares it with the chain's last record).
    fn projection_leaf(path: &Path) -> serde_json::Value {
        serde_json::to_value(nono::hash_receipt_event(&std::fs::read(path).unwrap())).unwrap()
    }

    /// The rewrite fails (rename over a held file); the fall-through removal
    /// retries, the hook releases the holder after the first failed attempt
    /// and the removal wins. No `Ran` projection is left.
    #[test]
    fn agent_refusal_rewrite_blocked_falls_through() {
        let run = proceed_run();
        assert!(run.result.is_ok(), "{:?}", run.result);
        let refused = chain_refused_record(&run);
        let holder = crate::agent_session_files::scanner_hold(&run.ctx.paths.receipt);
        let (_hook, fired) = release_on_first_failure(holder);
        reconcile_agent_projections(&run.ctx, Some(&refused));
        assert!(hook_fired(&fired), "the removal must have met the holder");
        assert!(
            !run.ctx.paths.receipt.exists()
                || read_receipt_json(&run.ctx).outcome != nono::SessionOutcome::Ran,
            "a stale Ran projection outlived the refusal (rewrite blocked, no fall-through)"
        );
        assert!(!run.ctx.projection_stale(), "removed within the window");
        assert!(!run.ctx.paths.agent.exists());
        let records = chain_records(run.sink.path(), AGENT_SID);
        assert_eq!(
            records.last().unwrap()["receipt"]["outcome"],
            "Refused",
            "{records:?}"
        );
    }

    /// The `None` arm (both chain writes failed): the same holder, and the
    /// projection is removed once it lets go inside the retry window.
    #[test]
    fn agent_refusal_none_arm_retries_delete() {
        let run = proceed_run();
        assert!(run.result.is_ok(), "{:?}", run.result);
        let holder = crate::agent_session_files::scanner_hold(&run.ctx.paths.receipt);
        let (_hook, fired) = release_on_first_failure(holder);
        reconcile_agent_projections(&run.ctx, None);
        assert!(hook_fired(&fired), "the removal must have met the holder");
        assert!(
            !run.ctx.paths.receipt.exists(),
            "the stale Ran projection survived the None arm"
        );
        assert!(!run.ctx.projection_stale());
        assert!(!run.ctx.refused_chained());
        assert!(run.ctx.stored_refused_projection().is_none());
    }

    /// Plan 126.1-66 (R5-C-WR-01): a holder on `.agent.json`, released by the
    /// hook after the first failed attempt. The agent record is removed, the
    /// session is not stale, and the receipt projection is the Refused one.
    #[test]
    fn agent_refusal_agent_json_held_falls_through() {
        let run = proceed_run();
        assert!(run.result.is_ok(), "{:?}", run.result);
        assert!(
            run.ctx.paths.agent.exists(),
            "the gate wrote the agent record"
        );
        let refused = chain_refused_record(&run);
        let holder = crate::agent_session_files::scanner_hold(&run.ctx.paths.agent);
        let (_hook, fired) = release_on_first_failure(holder);
        reconcile_agent_projections(&run.ctx, Some(&refused));
        assert!(hook_fired(&fired), "the removal must have met the holder");
        assert!(
            !run.ctx.paths.agent.exists(),
            "a stale agent record outlived the refusal (held, no bounded removal)"
        );
        assert!(!run.ctx.projection_stale(), "removed within the window");
        assert_eq!(
            read_receipt_json(&run.ctx).outcome,
            nono::SessionOutcome::Refused
        );
    }

    /// Plan 126.1-66 (R5-C-WR-01, R5-C-IN-06): the holder on `.agent.json`
    /// outlives the window: `projection_stale` is set and exactly ONE fixed
    /// `nono_security` line is logged, naming neither file's contents.
    #[test]
    fn agent_refusal_agent_json_held_past_retries() {
        let _serial = stale_serial();
        let run = proceed_run();
        assert!(run.result.is_ok(), "{:?}", run.result);
        let refused = chain_refused_record(&run);
        let holder = crate::agent_session_files::scanner_hold(&run.ctx.paths.agent);
        let logs = crate::test_links::capture_logs(|| {
            reconcile_agent_projections(&run.ctx, Some(&refused));
        });
        assert!(run.ctx.projection_stale(), "{logs}");
        assert!(run.ctx.paths.agent.exists(), "still held, so still present");
        let warnings = stale_warning_lines(&logs);
        assert_eq!(warnings.len(), 1, "exactly one warning: {logs}");
        assert!(warnings[0].contains("nono_security"), "{logs}");
        assert_eq!(
            logs.matches("nono_security").count(),
            1,
            "exactly one nono_security line: {logs}"
        );
        let key_id = run.ctx.key_id.to_string();
        let port = run.ctx.proxy_port.to_string();
        for secret in [
            key_id.as_str(),
            port.as_str(),
            "key_id",
            "proxy_port",
            "\"outcome\"",
            "\"pid\"",
        ] {
            assert!(
                !logs.contains(secret),
                "no contents in the logs ({secret}): {logs}"
            );
        }
        // The receipt projection itself was corrected; no bytes are pending.
        assert_eq!(
            read_receipt_json(&run.ctx).outcome,
            nono::SessionOutcome::Refused
        );
        assert!(run.ctx.stored_refused_projection().is_none());
        holder.release();
    }

    /// Plan 126.1-66 (R5-C-IN-02): the rewrite of `.receipt.json` fails
    /// (held), the hook releases it after the first removal attempt and the
    /// removal wins; the Refused projection is then written into the freed
    /// name and hashes to the chain's last record.
    #[test]
    fn agent_refusal_refused_projection_written_after_removal() {
        let run = proceed_run();
        assert!(run.result.is_ok(), "{:?}", run.result);
        let refused = chain_refused_record(&run);
        let holder = crate::agent_session_files::scanner_hold(&run.ctx.paths.receipt);
        let (_hook, fired) = release_on_first_failure(holder);
        reconcile_agent_projections(&run.ctx, Some(&refused));
        assert!(hook_fired(&fired), "the rewrite and removal met the holder");
        assert!(
            run.ctx.paths.receipt.exists(),
            "no Refused projection was written after the removal"
        );
        assert_eq!(std::fs::read(&run.ctx.paths.receipt).unwrap(), refused);
        let records = chain_records(run.sink.path(), AGENT_SID);
        assert_eq!(
            records.last().unwrap()["leaf_hash"],
            projection_leaf(&run.ctx.paths.receipt),
            "the projection hashes to the chain's last record: {records:?}"
        );
        assert!(!run.ctx.projection_stale());
        assert!(run.ctx.stored_refused_projection().is_none());
        // CREATE_NEW with the final DACL: the structural check still passes.
        run.ctx.dir.verify_record_dacls().unwrap();
    }

    /// Plan 126.1-66 (R5-C-IN-02): the receipt projection is still held past
    /// the window with Refused bytes available: the bytes are stored on the
    /// context for the guard, and `projection_stale` is set.
    #[test]
    fn agent_refusal_stores_refused_bytes_when_stale() {
        let _serial = stale_serial();
        let run = proceed_run();
        assert!(run.result.is_ok(), "{:?}", run.result);
        let refused = chain_refused_record(&run);
        let holder = crate::agent_session_files::scanner_hold(&run.ctx.paths.receipt);
        let logs = crate::test_links::capture_logs(|| {
            reconcile_agent_projections(&run.ctx, Some(&refused));
        });
        assert!(run.ctx.projection_stale(), "{logs}");
        assert_eq!(
            run.ctx.stored_refused_projection().as_deref(),
            Some(refused.as_slice()),
            "the Refused bytes are stored for the guard"
        );
        assert_eq!(stale_warning_lines(&logs).len(), 1, "{logs}");
        assert!(!run.ctx.paths.agent.exists());
        holder.release();
    }

    /// R2-B-IN-05: the gate's grants and seal are visible through the
    /// context's own directory, and a reconcile after the seal rewrites the
    /// projection with the final DACL.
    #[test]
    fn agent_refusal_truth_single_dir_state() {
        let run = proceed_run();
        assert!(run.result.is_ok(), "{:?}", run.result);
        assert!(
            run.ctx.dir.is_sealed(),
            "the seal reached the context's dir"
        );
        assert_eq!(
            run.ctx.dir.granted_child_sids(),
            vec![AGENT_RESTRICTING_SID.to_string()]
        );

        let mut refused_receipt = read_receipt_json(&run.ctx);
        refused_receipt.outcome = nono::SessionOutcome::Refused;
        let refused = serde_json::to_vec(&refused_receipt).unwrap();
        reconcile_agent_projections(&run.ctx, Some(&refused));
        assert_eq!(
            read_receipt_json(&run.ctx).outcome,
            nono::SessionOutcome::Refused
        );
        // The rewritten projection passes the structural check against the
        // SAME directory state, and still carries the child's read ACE.
        run.ctx.dir.verify_record_dacls().unwrap();
        let sddl = nono::dacl_to_sddl(&run.ctx.paths.receipt).unwrap();
        assert!(sddl.contains(AGENT_RESTRICTING_SID), "{sddl}");
        assert!(sddl.contains("(A;;FR;;;OW)"), "{sddl}");
    }

    /// DISCOVERY (R2-B-WR-02): every exit of the post-`CreateProcess` span of
    /// `spawn_windows_child` goes through ONE handler. The span's steps live in
    /// `finish_spawned_child`, whose every `?` carries a stage and which has no
    /// bare `return Err`; `spawn_windows_child` itself has no `?` or
    /// `return Err` after the process handle is wrapped except the handler arm.
    #[test]
    fn agent_refusal_truth_exit_discovery() {
        let scan = crate::cfg_test_regions::scan_production(include_str!("launch.rs"));
        scan.assert_split_is_correct("exec_strategy_windows/launch.rs");
        let lines: Vec<&str> = scan.lines.iter().map(|(_, l)| l.as_str()).collect();

        let body_of = |name: &str| -> Vec<String> {
            let header = format!("fn {name}(");
            let start = lines
                .iter()
                .position(|l| {
                    let t = l.trim_start();
                    (t.starts_with("fn ") || t.starts_with("pub(super) fn ")) && t.contains(&header)
                })
                .unwrap_or_else(|| panic!("vacuous scan: fn {name} not found"));
            let mut body = Vec::new();
            for l in &lines[start + 1..] {
                if l.starts_with('\x7d') {
                    break;
                }
                body.push((*l).to_string());
            }
            assert!(!body.is_empty(), "vacuous scan: empty body for {name}");
            body
        };

        // (1) the span's steps: every `?` is on a statement that tags a stage.
        let finish = body_of("finish_spawned_child");
        let joined = finish.join("\n");
        assert!(
            !joined.contains(concat!("return ", "Err")),
            "finish_spawned_child must not return early with a bare Err"
        );
        let statements: Vec<&str> = joined.split(';').collect();
        let mut question_marks = 0usize;
        for stmt in &statements {
            let n = stmt.matches('?').count();
            if n > 0 {
                question_marks += n;
                assert!(
                    stmt.contains("PostSpawnStage::"),
                    "a `?` in finish_spawned_child without a stage: {stmt}"
                );
            }
        }
        assert!(
            question_marks >= 5,
            "non-vacuity: expected the five stage exits, found {question_marks}"
        );
        for stage in ["Containment", "Limits", "Gate", "HoldMissing", "Resume"] {
            assert!(
                joined.contains(&format!("PostSpawnStage::{stage}")),
                "stage {stage} must be tagged"
            );
        }

        // (2) the handler is the only consumer and does the real-pid emit.
        let refuse = body_of("refuse_spawned_child").join("\n");
        assert!(refuse.contains("emit_post_spawn_refusal_in("), "{refuse}");
        assert!(refuse.contains("terminate_suspended_process("), "{refuse}");
        // Plan 41 (R3-B-WR-01): the handler names the real process on the
        // session before it reconciles, even if the sink cannot be resolved.
        let pid_at = refuse.find("set_post_spawn_pid(").unwrap_or(usize::MAX);
        let emit_at = refuse.find("emit_post_spawn_refusal_in(").unwrap_or(0);
        assert!(
            pid_at < emit_at,
            "refuse_spawned_child must record the pid before any emission: {refuse}"
        );
        let emit = body_of("emit_post_spawn_refusal_parts").join("\n");
        assert!(emit.contains("emit_pre_gate_refusal_receipt_in("), "{emit}");
        assert!(emit.contains("post_spawn_refusal_owed("), "{emit}");

        // (3) spawn_windows_child after the process handle is wrapped: no `?`,
        // no `return Err` except the single handler arm.
        let spawn = body_of("spawn_windows_child");
        let wrapped_at = spawn
            .iter()
            .position(|l| l.contains("let process = OwnedHandle(process_info.hProcess)"))
            .expect("the process handle wrap is in the scan");
        let after: Vec<&String> = spawn[wrapped_at..].iter().collect();
        let early: Vec<&&String> = after
            .iter()
            .filter(|l| l.contains(concat!("return ", "Err")) || l.contains('?'))
            .collect();
        assert_eq!(
            early.len(),
            1,
            "only the handler arm may exit after the process exists: {early:?}"
        );
        assert!(early[0].contains("return Err(err)"), "{early:?}");
        let call_at = after
            .iter()
            .position(|l| l.contains("finish_spawned_child(&post_spawn)"))
            .expect("the span is wrapped by finish_spawned_child");
        assert!(
            after[call_at].contains("refuse_spawned_child") || {
                after[call_at + 1..call_at + 3]
                    .iter()
                    .any(|l| l.contains("refuse_spawned_child("))
            },
            "the Err arm must call refuse_spawned_child"
        );
    }

    // -----------------------------------------------------------------------
    // Phase 126.1 plan 20: fail-closed receipt bytes (B-CR-02) and one
    // census rule for every agent refusal (B-WR-04, B-IN-06)
    // -----------------------------------------------------------------------

    /// A regular FILE where the sink directory should be: `create_dir_all`
    /// fails, so every chain write fails.
    fn blocked_sink(session_root: &Path) -> std::path::PathBuf {
        let blocker = session_root.join("sink-is-a-file");
        std::fs::write(&blocker, b"x").unwrap();
        blocker
    }

    #[test]
    fn agent_receipt_fail_chain_write_refuses_agent() {
        // `Some(false)` is the degrade posture; an agent session must refuse anyway.
        let run = run_agent_gate_with(
            fully_applied_layers(),
            gate_sids(),
            AGENT_SID,
            blocked_sink,
            Some(false),
            |_| {},
        );
        assert!(
            matches!(&run.result, Err(NonoError::LayerAttestationFailed { layer, .. }) if layer == "EnforcementReceiptEmitter"),
            "a failed chain write must refuse an agent session: {:?}",
            run.result
        );
        assert!(
            !run.ctx.paths.receipt.exists(),
            "no .receipt.json may claim a chain record that does not exist"
        );
        assert!(agent_record_absent(&run.ctx), "no .agent.json");
        assert!(run.ctx.take_record_hold().is_none(), "nothing was held");
    }

    #[test]
    fn agent_receipt_fail_non_agent_posture_unchanged() {
        let root = tempfile::tempdir().unwrap();
        let sink = blocked_sink(root.path());
        let sid = "126-20-non-agent-degrade";

        // The emitter itself: Ok (degrade) but never bytes for a failed write.
        let census = census_for_pre_gate_refusal(
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            layer_registry::EntryPath::DirectCli,
            None,
            false,
            fully_applied_layers(),
            None,
            None,
        );
        let bytes = emit_enforcement_receipt_bytes(
            &sink,
            census,
            Some(sid),
            None,
            0,
            layer_registry::EntryPath::DirectCli,
            None,
            nono::SessionOutcome::Refused,
            Some(false),
        );
        assert!(
            matches!(bytes, Ok(None)),
            "a failed write returns no bytes: {:?}",
            bytes.as_ref().map(|b| b.as_ref().map(Vec::len))
        );

        // The gate for an ordinary session keeps the D-04 degrade posture.
        let child = spawn_suspended_cmd();
        let job: HANDLE = unsafe {
            // SAFETY: CreateJobObjectW with null name + attributes.
            CreateJobObjectW(std::ptr::null(), std::ptr::null())
        };
        assert!(!job.is_null());
        // SAFETY: both handles are owned by this test.
        assert_ne!(unsafe { AssignProcessToJobObject(job, child.process) }, 0);
        let result = apply_startup_attestation_gate_with_sink_dir(
            child.process,
            job,
            layer_registry::EntryPath::DirectCli,
            Some(WindowsTokenArm::Null),
            false,
            fully_applied_layers(),
            None,
            Some(sid),
            &sink,
            Some(false),
        );
        unsafe {
            // SAFETY: `job` is a valid HANDLE this test owns.
            CloseHandle(job);
        }
        assert!(result.is_ok(), "non-agent degrade posture: {result:?}");
    }

    fn census_agent_row(rows: &[nono::LayerReceiptRow]) -> nono::LayerAttestationStatus {
        rows.iter()
            .find(|r| r.id == nono::LayerId::AgentKeyInjection)
            .map(|r| r.status)
            .unwrap()
    }

    fn pre_gate_census(
        agent: Option<&super::super::agent_session::AgentSessionContext>,
    ) -> Vec<nono::LayerReceiptRow> {
        // `applied` exactly as `PreparedWindowsLaunch` hands it to the three
        // pre-gate emitters: `agent_key_injection: None`.
        let mut applied = fully_applied_layers();
        applied.agent_key_injection = None;
        census_for_pre_gate_refusal(
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            layer_registry::EntryPath::DirectCli,
            Some(WindowsTokenArm::WriteRestricted),
            false,
            applied,
            Some(AGENT_RESTRICTING_SID),
            agent,
        )
    }

    #[test]
    fn agent_census_pre_gate_rows_never_not_applicable() {
        let sink = tempfile::tempdir().unwrap();
        let dir = SessionDir::create_in(sink.path(), AGENT_SID).unwrap();
        let mut ctx =
            super::super::agent_session::AgentSessionContext::for_test(dir, AGENT_SID, Vec::new());
        assert_eq!(
            census_agent_row(&pre_gate_census(Some(&ctx))),
            nono::LayerAttestationStatus::Confirmed,
            "bound port and every route installed"
        );
        ctx.routes_registered = ctx.injected_on.len() - 1;
        assert_eq!(
            census_agent_row(&pre_gate_census(Some(&ctx))),
            nono::LayerAttestationStatus::Unconfirmed,
            "fewer routes than inject_on"
        );
        assert_eq!(
            census_agent_row(&pre_gate_census(None)),
            nono::LayerAttestationStatus::NotApplicable,
            "an ordinary session stays NotApplicable"
        );
        // The two unspawned builders: Unconfirmed, never NotApplicable.
        for r in [
            build_unspawned_refusal_receipt("126-20-a"),
            build_unspawned_refusal_receipt_after_mint("126-20-b", None),
        ] {
            assert_eq!(
                agent_row_status(&r),
                nono::LayerAttestationStatus::Unconfirmed
            );
        }
    }

    #[test]
    fn agent_census_confirmed_needs_enforcing_facts() {
        type Ctx = super::super::agent_session::AgentSessionContext;
        type Mutate = fn(&mut Ctx);
        let cases: [(&str, Mutate); 3] = [
            ("proxy port 0", |c| c.proxy_port = 0),
            ("fewer routes", |c| c.routes_registered = 0),
            ("more routes", |c| c.routes_registered = 2),
        ];
        for (name, mutate) in cases {
            let run = run_agent_gate_with(
                fully_applied_layers(),
                gate_sids(),
                AGENT_SID,
                |sink| sink.to_path_buf(),
                None,
                mutate,
            );
            assert!(
                matches!(&run.result, Err(NonoError::LayerAttestationFailed { layer, .. }) if layer == "AgentKeyInjection"),
                "{name}: the launch aborts per the row default: {:?}",
                run.result
            );
            let receipt = read_receipt_json(&run.ctx);
            assert_eq!(receipt.outcome, nono::SessionOutcome::Refused, "{name}");
            assert_eq!(
                agent_row_status(&receipt),
                nono::LayerAttestationStatus::Unconfirmed,
                "{name}"
            );
            assert!(agent_record_absent(&run.ctx), "{name}");
        }
        // Control: the unmodified context confirms and proceeds.
        let ok = proceed_run();
        assert!(ok.result.is_ok(), "{:?}", ok.result);
    }

    #[test]
    fn agent_record_downgraded_proceed_also_publishes() {
        let mut applied = fully_applied_layers();
        applied.mandatory_integrity_label = layer_registry::LayerApplication::PartiallyApplied;
        let run = run_agent_gate(applied, gate_sids(), AGENT_SID, |_| {});
        assert!(run.result.is_ok(), "{:?}", run.result);
        assert!(run.ctx.paths.agent.exists());
        assert_eq!(
            read_receipt_json(&run.ctx).outcome,
            nono::SessionOutcome::Ran
        );
    }
}

#[cfg(all(test, target_os = "windows"))]
#[allow(clippy::unwrap_used)]
mod detached_stdio_tests {
    use super::DetachedStdioPipes;
    use windows_sys::Win32::Foundation::{
        GetHandleInformation, HANDLE, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE,
    };

    fn handle_inherit_flag(handle: HANDLE) -> u32 {
        let mut flags: u32 = 0;
        let ok = unsafe { GetHandleInformation(handle, &mut flags) };
        assert_ne!(ok, 0, "GetHandleInformation failed for handle {:?}", handle);
        flags & HANDLE_FLAG_INHERIT
    }

    #[test]
    fn detached_stdio_pipes_create_succeeds() {
        let pipes = DetachedStdioPipes::create().expect("create DetachedStdioPipes");
        for (label, h) in [
            ("stdin_read", pipes.stdin_read),
            ("stdin_write", pipes.stdin_write),
            ("stdout_read", pipes.stdout_read),
            ("stdout_write", pipes.stdout_write),
            ("stderr_read", pipes.stderr_read),
            ("stderr_write", pipes.stderr_write),
        ] {
            assert_ne!(h, INVALID_HANDLE_VALUE, "{label} should not be INVALID");
            assert!(!h.is_null(), "{label} should not be null");
        }
    }

    #[test]
    fn parent_ends_are_non_inheritable() {
        let pipes = DetachedStdioPipes::create().expect("create DetachedStdioPipes");
        assert_eq!(
            handle_inherit_flag(pipes.stdin_write),
            0,
            "parent stdin_write must NOT be inheritable"
        );
        assert_eq!(
            handle_inherit_flag(pipes.stdout_read),
            0,
            "parent stdout_read must NOT be inheritable"
        );
        assert_eq!(
            handle_inherit_flag(pipes.stderr_read),
            0,
            "parent stderr_read must NOT be inheritable"
        );
    }

    #[test]
    fn child_ends_are_inheritable() {
        let pipes = DetachedStdioPipes::create().expect("create DetachedStdioPipes");
        assert_ne!(
            handle_inherit_flag(pipes.stdin_read),
            0,
            "child stdin_read MUST be inheritable"
        );
        assert_ne!(
            handle_inherit_flag(pipes.stdout_write),
            0,
            "child stdout_write MUST be inheritable"
        );
        assert_ne!(
            handle_inherit_flag(pipes.stderr_write),
            0,
            "child stderr_write MUST be inheritable"
        );
    }

    #[test]
    fn close_child_ends_zeroes_them() {
        let mut pipes = DetachedStdioPipes::create().expect("create DetachedStdioPipes");
        unsafe { pipes.close_child_ends() };
        assert_eq!(pipes.stdin_read, INVALID_HANDLE_VALUE);
        assert_eq!(pipes.stdout_write, INVALID_HANDLE_VALUE);
        assert_eq!(pipes.stderr_write, INVALID_HANDLE_VALUE);
        // Idempotent — second call must not panic / double-close.
        unsafe { pipes.close_child_ends() };
        assert_eq!(pipes.stdin_read, INVALID_HANDLE_VALUE);
    }

    #[test]
    fn drop_closes_all_remaining_handles_without_panic() {
        // Construct + immediate drop must not panic and must not propagate any
        // CloseHandle errors. Drop always runs at scope exit.
        {
            let _pipes = DetachedStdioPipes::create().expect("create DetachedStdioPipes");
        }
        // Repeat to ensure no global state was corrupted.
        {
            let mut pipes2 =
                DetachedStdioPipes::create().expect("create second DetachedStdioPipes");
            unsafe { pipes2.close_child_ends() };
        }
    }
}

#[cfg(all(test, target_os = "windows"))]
#[allow(clippy::unwrap_used)]
mod broker_dispatch_tests {
    // `IsProcessInJob` is the runtime acceptance for Plan 31-03 D-04: the
    // broker process — and by Win32-cascade its spawned child — is contained
    // by the Job Object created by `nono.exe`. Plan 31-05 lifts the
    // `#[ignore]` and exercises the assertion against the production
    // `nono-shell-broker.exe` artifact built by Plan 31-04's release pipeline.
    use nono::NonoError;
    use std::os::windows::ffi::OsStrExt;
    use std::path::PathBuf;
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, BOOL, HANDLE};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, IsProcessInJob,
    };
    use windows_sys::Win32::System::Threading::{
        CreateProcessW, ResumeThread, TerminateProcess, CREATE_SUSPENDED, PROCESS_INFORMATION,
        STARTUPINFOW,
    };

    /// Phase 31 D-07: `NonoError::BrokerNotFound { path }` is the structured
    /// error variant returned when the sibling broker binary is absent. This
    /// test pins the variant's wire shape (display-formats the path payload,
    /// includes the literal "Broker binary not found" prefix) so future
    /// readers can rely on the exact error text in operator-facing diagnostics.
    ///
    /// The full end-to-end "dispatch fails fast when sibling broker.exe is
    /// missing" path is exercised by Plan 31-05 field-test against a real
    /// `nono shell` invocation; this unit test is the always-on guarantor
    /// that the variant is wired into the error chain and Plan 31-01's
    /// contract is satisfied for use by the cascade.
    #[test]
    fn broker_not_found_error_variant_is_constructible_and_displays_path() {
        let err = NonoError::BrokerNotFound {
            path: PathBuf::from(r"C:\does\not\exist\nono-shell-broker.exe"),
        };
        let s = err.to_string();
        assert!(
            s.contains("nono-shell-broker.exe"),
            "BrokerNotFound display should include the sibling filename; got: {s}"
        );
        assert!(
            s.contains("Broker binary not found"),
            "BrokerNotFound display should carry the canonical prefix; got: {s}"
        );
    }

    /// Phase 31 D-04 acceptance: the broker process — and via Win32 cascade
    /// its spawned shell child — is in the Job Object created by the supervisor.
    ///
    /// **Test shape (Plan 31-05 lift):** spawn the production
    /// `nono-shell-broker.exe` via `CreateProcessW` (Medium IL = caller's
    /// identity, mirroring the production `BrokerLaunch` dispatch in
    /// `spawn_windows_child`) with `CREATE_SUSPENDED` so we can call
    /// `AssignProcessToJobObject(job, broker.hProcess)` BEFORE the broker
    /// executes a single instruction (D-04 ordering). Then call
    /// `IsProcessInJob(broker.hProcess, job, &mut in_job)` and assert
    /// `in_job != 0`. The broker's spawned child inherits Job membership
    /// automatically because `JOB_OBJECT_LIMIT_*BREAKAWAY*` flags are unset
    /// per the Phase 16 RESL invariant in `create_process_containment` — the
    /// production dispatch verifies this same cascade in the field via Plan
    /// 31-05's Acceptance #1.
    ///
    /// **Synthetic vs. production scope:** this test exercises the Win32 Job
    /// Object containment call sequence against the production broker
    /// artifact. The full BrokerLaunch dispatch wiring (HANDLE_LIST + ConPTY
    /// pipe inheritance + sibling broker resolution + capability-pipe
    /// preservation) is exercised end-to-end by Plan 31-05's field-smoke
    /// Acceptance #1 (`.\nono.exe shell --profile claude-code --allow-cwd`)
    /// — that's the operator-attested acceptance gate per CONTEXT D-14.
    ///
    /// **Pre-condition:** `cargo build -p nono-shell-broker --release
    /// --target x86_64-pc-windows-msvc` (or the host default target) before
    /// running this test. If the broker artifact is absent the test prints a
    /// SKIP diagnostic and returns cleanly so the default `cargo test
    /// -p nono-cli` stays green for developers who haven't built the broker
    /// yet. The Plan 31-05 field-test runner has Plan 31-04's release
    /// pipeline guarantee that the artifact is present.
    #[test]
    fn broker_launch_assigns_child_to_job_object() {
        // Resolve the broker artifact relative to the workspace root. The
        // test binary lives at e.g.
        // `target/x86_64-pc-windows-msvc/debug/deps/<crate-hash>.exe`; the
        // broker is at `target/<triple>/release/nono-shell-broker.exe` per
        // Plan 31-04. CARGO_MANIFEST_DIR for `nono-cli` is
        // `crates/nono-cli`; workspace root is two levels up.
        let manifest =
            std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR set by cargo");
        let workspace_root = PathBuf::from(&manifest).join("..").join("..");
        // Try the cross-compile triple first (matches Plan 31-05 build
        // instructions); fall back to the host default target dir for
        // developer convenience.
        let candidate_triple = workspace_root
            .join("target")
            .join("x86_64-pc-windows-msvc")
            .join("release")
            .join("nono-shell-broker.exe");
        let candidate_default = workspace_root
            .join("target")
            .join("release")
            .join("nono-shell-broker.exe");
        let broker_path = if candidate_triple.exists() {
            candidate_triple
        } else if candidate_default.exists() {
            candidate_default
        } else {
            panic!(
                "nono-shell-broker.exe missing at {} and {}; pre-build with \
                 `cargo build -p nono-shell-broker --release` (or set the broker pre-build \
                 via crates/nono-cli/build.rs per Phase 41 D-14). This test asserts \
                 Job Object containment is enforced before ResumeThread and cannot be \
                 silently skipped — see Phase 41 CR-04 disposition.",
                candidate_triple.display(),
                candidate_default.display()
            );
        };

        // Create a fresh Job Object (no resource limits — pure containment
        // assertion). `JOB_OBJECT_LIMIT_*BREAKAWAY*` flags are NOT set, so a
        // process assigned here cannot escape via CreateProcess(BREAKAWAY)
        // and any child it spawns inherits Job membership.
        let job: HANDLE = unsafe {
            // SAFETY: CreateJobObjectW with null name + null security
            // attributes is documented to succeed unless out-of-memory.
            // Returns a valid HANDLE on success or null on failure.
            CreateJobObjectW(std::ptr::null(), std::ptr::null())
        };
        assert!(!job.is_null(), "CreateJobObjectW returned null handle");

        // Build a noop broker invocation. The broker's argv parser
        // (`crates/nono-shell-broker/src/main.rs::parse_args`) requires
        // `--shell <path> --cwd <path>` at minimum; `--shell-arg` is
        // optional and repeatable. `exit 0` makes the broker's spawned
        // PowerShell child exit immediately so the test does not hang.
        // Even if the broker hits an early failure path (e.g., its
        // Low-IL token construction fails on this CI runner), the Job
        // Object assertion is still valid — the broker is in the Job
        // BEFORE ResumeThread fires.
        let cwd = std::env::current_dir()
            .expect("current_dir")
            .to_string_lossy()
            .into_owned();
        let cmd = format!(
            "\"{broker}\" --shell C:\\Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe \
             --shell-arg -NoProfile --shell-arg -Command --shell-arg \"exit 0\" --cwd \"{cwd}\"",
            broker = broker_path.display(),
            cwd = cwd,
        );
        let mut cmd_buf: Vec<u16> = std::ffi::OsStr::new(&cmd)
            .encode_wide()
            .chain(Some(0))
            .collect();

        let mut si: STARTUPINFOW = unsafe {
            // SAFETY: STARTUPINFOW is a plain Win32 struct safe to
            // zero-initialize; cb is set immediately below.
            std::mem::zeroed()
        };
        si.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
        let mut pi: PROCESS_INFORMATION = unsafe {
            // SAFETY: PROCESS_INFORMATION is a plain Win32 struct safe to
            // zero-initialize; populated by CreateProcessW on success.
            std::mem::zeroed()
        };

        let created = unsafe {
            // SAFETY: cmd_buf is null-terminated UTF-16 (chained 0 above);
            // si and pi are valid mutable references; null lpApplicationName
            // means the executable is parsed from the first whitespace-
            // delimited token of cmd_buf (which we double-quote). Suspended
            // creation is required so we can assign to the Job Object before
            // any code runs.
            CreateProcessW(
                std::ptr::null(),
                cmd_buf.as_mut_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                0,
                CREATE_SUSPENDED,
                std::ptr::null(),
                std::ptr::null(),
                &si,
                &mut pi,
            )
        };
        if created == 0 {
            let err = unsafe {
                // SAFETY: GetLastError is a thread-local lookup with no
                // safety preconditions.
                GetLastError()
            };
            unsafe {
                // SAFETY: `job` is a valid HANDLE we just created; CloseHandle
                // releases the OS resource. We must clean up before panicking.
                CloseHandle(job);
            }
            panic!("CreateProcessW(broker) failed; GetLastError={err}; cmd was: {cmd}");
        }

        // D-04: assign to Job Object BEFORE ResumeThread so the broker is
        // contained from instruction zero.
        let assigned = unsafe {
            // SAFETY: `job` and `pi.hProcess` are both valid HANDLEs we own
            // for the duration of this call. AssignProcessToJobObject does
            // not consume either handle.
            AssignProcessToJobObject(job, pi.hProcess)
        };
        assert!(
            assigned != 0,
            "AssignProcessToJobObject failed; GetLastError={}",
            unsafe {
                // SAFETY: GetLastError is a thread-local lookup.
                GetLastError()
            }
        );

        // The acceptance assertion: the broker process is in the Job Object.
        let mut in_job: BOOL = 0;
        let probed = unsafe {
            // SAFETY: `pi.hProcess` and `job` are valid; `&mut in_job` is a
            // valid out-pointer to a stack-local BOOL.
            IsProcessInJob(pi.hProcess, job, &mut in_job)
        };
        assert!(
            probed != 0,
            "IsProcessInJob FFI call failed; GetLastError={}",
            unsafe {
                // SAFETY: GetLastError is a thread-local lookup.
                GetLastError()
            }
        );
        assert!(
            in_job != 0,
            "broker process must be in the Job Object after AssignProcessToJobObject (D-04)"
        );

        // Resume; broker exits quickly via `exit 0` in the PowerShell child.
        // We do NOT wait for the broker to exit — the assertion above is
        // sufficient. The broker may print a transient error to stderr if
        // its Low-IL token construction fails on this runner; that's
        // acceptable — the Job Object containment is the only invariant
        // this test pins.
        unsafe {
            // SAFETY: `pi.hThread` is a valid suspended thread handle. The
            // u32 return is the previous suspend count which we ignore.
            let _ = ResumeThread(pi.hThread);
        }

        // Cleanup: terminate broker (defensive — child may already have exited)
        // and close all four handles. `TerminateProcess` is safe to call on
        // an already-exited process; it's a no-op error in that case.
        unsafe {
            // SAFETY: All HANDLEs are valid for the duration of these calls.
            // CloseHandle on the Job Object releases the kernel object;
            // because the broker (and its child) are still members, they may
            // be terminated by the Job's KILL_ON_JOB_CLOSE policy if set —
            // but we did NOT set that policy on this synthetic Job, so the
            // processes remain runnable. The explicit TerminateProcess
            // ensures the broker doesn't outlive this test.
            let _ = TerminateProcess(pi.hProcess, 0);
            let _ = CloseHandle(pi.hThread);
            let _ = CloseHandle(pi.hProcess);
            let _ = CloseHandle(job);
        }
    }

    // ==================================================================
    // Phase 73 D-04 (MARK-01) — SC4 in-process integration tests.
    //
    // These are the AUTHORITATIVE proof of SC1/SC4: a real AppContainer-
    // confined child whose package SID was inserted into a fresh
    // AgentRegistry in the SAME process classifies as AiAgent, while a
    // self-made AppContainer absent from the registry classifies as
    // NotAnAgent (D-02: registry membership, not the AppContainer
    // namespace, is the authorization predicate). Both are #[ignore]'d —
    // they require a real Win11 host with CreateAppContainerProfile
    // permission and spawn live processes; the default `cargo test` skips
    // them so it stays green in CI / on non-host dev machines.
    // ==================================================================

    /// Spawn a real AppContainer-confined child (`cmd.exe /c ping -n 30
    /// 127.0.0.1` — long-lived so the caller can classify it before it
    /// exits) using the same `SECURITY_CAPABILITIES { AppContainerSid,
    /// CapabilityCount: 0 }` sequence the production broker uses (mirrors
    /// `examples/spike_wfp_appcontainer.rs::spawn_appcontainer_curl`).
    ///
    /// Returns the child `PROCESS_INFORMATION`; the caller MUST
    /// `TerminateProcess` + close both handles. The AppContainer PROFILE
    /// for `package_sid_psid` MUST already be registered (via
    /// `nono::create_app_container_profile`) or `CreateProcessW` fails
    /// `ERROR_FILE_NOT_FOUND` — see the AppContainer carve-out in CONTEXT.md.
    fn spawn_appcontainer_child(
        package_sid_psid: windows_sys::Win32::Security::PSID,
    ) -> PROCESS_INFORMATION {
        use windows_sys::Win32::Security::SECURITY_CAPABILITIES;
        use windows_sys::Win32::System::Threading::{
            DeleteProcThreadAttributeList, InitializeProcThreadAttributeList,
            UpdateProcThreadAttribute, EXTENDED_STARTUPINFO_PRESENT, LPPROC_THREAD_ATTRIBUTE_LIST,
            PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES, STARTUPINFOEXW,
        };

        // Probe the required attribute-list size for 1 slot, then initialize.
        let mut attr_size: usize = 0;
        unsafe {
            // SAFETY: documented probe idiom — null list returns required size.
            InitializeProcThreadAttributeList(std::ptr::null_mut(), 1, 0, &mut attr_size);
        }
        let mut attr_buf = vec![0u8; attr_size];
        let attr_list: LPPROC_THREAD_ATTRIBUTE_LIST =
            attr_buf.as_mut_ptr() as LPPROC_THREAD_ATTRIBUTE_LIST;
        let ok = unsafe {
            // SAFETY: attr_list points to attr_buf sized by the probe for 1 slot.
            InitializeProcThreadAttributeList(attr_list, 1, 0, &mut attr_size)
        };
        assert!(ok != 0, "InitializeProcThreadAttributeList failed");

        // Empty capability set: the most restrictive lowbox.
        let caps = SECURITY_CAPABILITIES {
            AppContainerSid: package_sid_psid,
            Capabilities: std::ptr::null_mut(),
            CapabilityCount: 0,
            Reserved: 0,
        };
        let ok = unsafe {
            // SAFETY: attr_list initialized for 1 slot; `caps` and its
            // AppContainerSid (owned by the caller's OwnedAppContainerSid)
            // outlive the CreateProcessW call below.
            UpdateProcThreadAttribute(
                attr_list,
                0,
                PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES as usize,
                &caps as *const SECURITY_CAPABILITIES as *mut _,
                std::mem::size_of::<SECURITY_CAPABILITIES>(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        assert!(
            ok != 0,
            "UpdateProcThreadAttribute(SECURITY_CAPABILITIES) failed; GetLastError={}",
            unsafe { GetLastError() }
        );

        let mut si: STARTUPINFOEXW = unsafe {
            // SAFETY: STARTUPINFOEXW is a plain Win32 struct safe to zero-init.
            std::mem::zeroed()
        };
        si.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
        si.lpAttributeList = attr_list;

        // Long-lived child so the caller can classify it before it exits.
        let mut cmdline: Vec<u16> = std::ffi::OsStr::new("cmd.exe /c ping -n 30 127.0.0.1")
            .encode_wide()
            .chain(Some(0))
            .collect();
        let cwd: Vec<u16> = std::ffi::OsStr::new("C:\\Windows\\System32")
            .encode_wide()
            .chain(Some(0))
            .collect();

        let mut pi: PROCESS_INFORMATION = unsafe {
            // SAFETY: PROCESS_INFORMATION is a plain struct safe to zero-init;
            // populated by CreateProcessW on success.
            std::mem::zeroed()
        };
        let lp_si = &si.StartupInfo as *const STARTUPINFOW;
        let created = unsafe {
            // SAFETY: cmdline/cwd are nul-terminated UTF-16; `si` carries the
            // EXTENDED_STARTUPINFO_PRESENT SECURITY_CAPABILITIES attribute that
            // places the child in the AppContainer identified by package_sid_psid.
            CreateProcessW(
                std::ptr::null(),
                cmdline.as_mut_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                0,
                EXTENDED_STARTUPINFO_PRESENT,
                std::ptr::null(),
                cwd.as_ptr(),
                lp_si,
                &mut pi,
            )
        };
        unsafe {
            // SAFETY: attr_list was initialized above and is no longer needed.
            DeleteProcThreadAttributeList(attr_list);
        }
        assert!(
            created != 0,
            "CreateProcessW (AppContainer child) failed; GetLastError={}",
            unsafe { GetLastError() }
        );
        pi
    }

    /// SC4 (AUTHORITATIVE in-process proof of SC1): a real AppContainer-
    /// confined child whose package SID was inserted into a fresh
    /// `AgentRegistry` in the SAME process classifies as `AiAgent`.
    ///
    /// requires: real Win11 host, dev-layout nono.exe at target/release/nono.exe,
    /// dev-layout nono-shell-broker.exe, CreateAppContainerProfile permission.
    #[test]
    #[ignore = "requires real Win11 host + CreateAppContainerProfile; run with --ignored on a real host"]
    fn sc4_classify_real_agent() {
        // 1. Fresh registry (single-threaded test — no Arc/Mutex needed).
        let mut registry = nono::AgentRegistry::new();
        // 2. Mint a per-run AppContainer name + register its profile (REQUIRED —
        //    derive-only → CreateProcess(SECURITY_CAPABILITIES) ERROR_FILE_NOT_FOUND).
        let name = crate::exec_strategy::generate_app_container_name();
        let _profile = nono::create_app_container_profile(&name)
            .expect("CreateAppContainerProfile (user-space) must succeed");
        // 3. Derive the package SID string — the marker value.
        let sid = nono::derive_app_container_sid(&name).expect("derive package SID");
        let sid_str = nono::package_sid_to_string(&sid).expect("package SID to string");
        // 4. Insert into the registry BEFORE spawning — the launcher mint step.
        registry.insert(sid_str.clone());
        // 5. Spawn a real confined child inside that AppContainer.
        let pi = spawn_appcontainer_child(sid.as_psid());
        // 6. Classify the live child by PID (the authoritative registry check).
        let result = registry.classify(pi.dwProcessId);
        // 7. Cleanup BEFORE asserting so a failed assert never leaks the child.
        unsafe {
            // SAFETY: handles are valid from CreateProcessW; closed exactly once.
            let _ = TerminateProcess(pi.hProcess, 0);
            let _ = CloseHandle(pi.hThread);
            let _ = CloseHandle(pi.hProcess);
        }
        // 8. The authoritative SC1/SC4 assertion.
        assert!(
            matches!(result, nono::AgentClassification::AiAgent { .. }),
            "a launched + registered confined child must classify as AiAgent; got {result:?}"
        );
    }

    /// SC4 spoof case: a real AppContainer process whose SID was NOT inserted
    /// into the registry classifies as `NotAnAgent` — proving registry
    /// membership (not the `nono.session.*`/AppContainer namespace) is the sole
    /// authorization predicate (D-02). A correct namespace alone is forgeable;
    /// only the minted-SID set is sound.
    ///
    /// requires: real Win11 host, CreateAppContainerProfile permission (user-space).
    #[test]
    #[ignore = "requires real Win11 host + CreateAppContainerProfile; run with --ignored on a real host"]
    fn sc4_classify_spoof_not_agent() {
        // 1. Fresh, EMPTY registry — nothing is ever inserted.
        let registry = nono::AgentRegistry::new();
        // 2. Mint + register a fresh AppContainer profile (the "spoof": a real
        //    AppContainer the launcher did NOT mint into its registry).
        let name = crate::exec_strategy::generate_app_container_name();
        let _profile = nono::create_app_container_profile(&name)
            .expect("CreateAppContainerProfile (user-space) must succeed");
        let sid = nono::derive_app_container_sid(&name).expect("derive package SID");
        // 3. Spawn a real AppContainer child — but DO NOT insert its SID.
        let pi = spawn_appcontainer_child(sid.as_psid());
        // 4. Classify.
        let result = registry.classify(pi.dwProcessId);
        // 5. Cleanup before asserting.
        unsafe {
            // SAFETY: handles are valid from CreateProcessW; closed exactly once.
            let _ = TerminateProcess(pi.hProcess, 0);
            let _ = CloseHandle(pi.hThread);
            let _ = CloseHandle(pi.hProcess);
        }
        // 6. A real AppContainer absent from the registry MUST be NotAnAgent (D-02).
        assert_eq!(
            result,
            nono::AgentClassification::NotAnAgent,
            "a self-made AppContainer absent from the registry must classify as NotAnAgent (D-02)"
        );
    }

    // ------------------------------------------------------------------
    // Phase 31 Plan 31-03 — Nyquist gap-fill: pin `build_broker_command_line`'s
    // quoting + UTF-16 encoding behavior. The end-to-end shape is exercised by
    // Plan 31-05's field-test; these tests guard against regressions at the
    // unit-test layer.
    //
    // `quote_windows_arg` only quotes args containing whitespace, tabs, or
    // quotes (and quotes empty strings). Non-whitespace paths pass through
    // unquoted — the broker path with spaces (`C:\Program Files\...`) IS
    // quoted, but the system32 powershell path is not.
    // ------------------------------------------------------------------

    /// Decode the trailing-null UTF-16 buffer back to a `String` for
    /// human-readable assertions. Drops the trailing 0 terminator.
    fn decode_wide(wide: &[u16]) -> String {
        assert!(
            !wide.is_empty(),
            "command line must have at least the null terminator"
        );
        String::from_utf16_lossy(&wide[..wide.len() - 1])
    }

    /// D-08: a broker path containing whitespace (typical Windows install
    /// location `C:\Program Files\...`) MUST be enclosed in literal
    /// double-quotes so `CreateProcessW` parses the executable token
    /// correctly. Without quoting, the path would be split at the first
    /// space, picking up the wrong executable.
    #[test]
    fn build_broker_command_line_emits_quoted_broker_path() {
        let broker = std::path::Path::new(r"C:\Program Files\nono\nono-shell-broker.exe");
        let wide = super::build_broker_command_line(broker, &[]);
        let s = decode_wide(&wide);
        assert!(
            s.starts_with("\"C:\\Program Files\\nono\\nono-shell-broker.exe\""),
            "whitespace-bearing broker path must be enclosed in literal quotes; got: {s}"
        );
    }

    /// D-08: argv values are appended in order, each independently quoted
    /// per `quote_windows_arg` rules. A `--cwd` value containing whitespace
    /// (e.g. `C:\Users\u name`) MUST be quoted; a `--shell` value without
    /// whitespace (e.g. `C:\Windows\System32\powershell.exe`) is appended
    /// raw. This pins both branches of the quoting policy in one assertion.
    #[test]
    fn build_broker_command_line_appends_argv_args_with_quoting() {
        let broker = std::path::Path::new(r"C:\Program Files\nono\nono-shell-broker.exe");
        let argv = vec![
            std::ffi::OsString::from("--shell"),
            std::ffi::OsString::from(r"C:\Windows\System32\powershell.exe"),
            std::ffi::OsString::from("--cwd"),
            std::ffi::OsString::from(r"C:\Users\u name"),
        ];
        let wide = super::build_broker_command_line(broker, &argv);
        let s = decode_wide(&wide);

        // The flag tokens themselves contain no whitespace — appended raw.
        assert!(
            s.contains(" --shell "),
            "--shell flag must be appended unquoted; got: {s}"
        );
        assert!(
            s.contains(" --cwd "),
            "--cwd flag must be appended unquoted; got: {s}"
        );
        // Whitespace-free shell path passes through unquoted per
        // `quote_windows_arg`'s policy.
        assert!(
            s.contains(r"C:\Windows\System32\powershell.exe"),
            "whitespace-free shell path must appear in command line; got: {s}"
        );
        assert!(
            !s.contains("\"C:\\Windows\\System32\\powershell.exe\""),
            "whitespace-free path MUST NOT be quoted by quote_windows_arg; got: {s}"
        );
        // Whitespace-bearing cwd MUST be quoted.
        assert!(
            s.contains("\"C:\\Users\\u name\""),
            "whitespace-bearing cwd value must be quoted; got: {s}"
        );
    }

    /// Regression: `Path::canonicalize` on Windows returns the NT verbatim
    /// form (`\\?\C:\...`), and `cmd.exe` rejects a `\\?\` current directory
    /// ("UNC paths are not supported. Defaulting to Windows directory."),
    /// silently relocating relative file operations into `C:\Windows` where a
    /// Low-IL grandchild's writes are denied. `normalize_windows_launch_path`
    /// MUST strip the verbatim prefix so the broker hands the Low-IL shell a
    /// plain cwd. An earlier single-backslash pattern (`\?`) never matched the
    /// real double-backslash prefix and let `\\?\` reach the shell.
    #[test]
    fn normalize_windows_launch_path_strips_verbatim_prefix() {
        // VerbatimDisk → plain drive path.
        assert_eq!(
            super::normalize_windows_launch_path(std::path::Path::new(
                r"\\?\C:\Users\OMack\.claude"
            )),
            std::path::PathBuf::from(r"C:\Users\OMack\.claude"),
            "\\\\?\\ verbatim prefix must be stripped from the cwd"
        );
        // VerbatimUNC → plain UNC path (`\\server\share`).
        assert_eq!(
            super::normalize_windows_launch_path(std::path::Path::new(r"\\?\UNC\server\share\dir")),
            std::path::PathBuf::from(r"\\server\share\dir"),
            "\\\\?\\UNC\\ verbatim prefix must collapse to a plain UNC path"
        );
        // A path already free of the verbatim prefix is returned unchanged.
        assert_eq!(
            super::normalize_windows_launch_path(std::path::Path::new(r"C:\Users\foo")),
            std::path::PathBuf::from(r"C:\Users\foo"),
            "non-verbatim path must pass through unchanged"
        );
    }

    /// Win32 CommandLine MUST be null-terminated UTF-16. Without the
    /// trailing null, `CreateProcessW` reads past the buffer end.
    #[test]
    fn build_broker_command_line_terminates_with_null() {
        let broker = std::path::Path::new(r"C:\nono\nono-shell-broker.exe");
        let wide = super::build_broker_command_line(broker, &[]);
        assert_eq!(
            wide.last(),
            Some(&0),
            "command line buffer must be null-terminated UTF-16"
        );
    }

    // ------------------------------------------------------------------
    // Phase 126 Plan 06 (D-14, #1521): the Windows command line is built
    // from `OsString` / UTF-16 with no UTF-8 round trip. These tests compare
    // the RAW u16 vector (never `decode_wide`, which is lossy) against an
    // argument holding an unpaired surrogate (0xD800).
    // ------------------------------------------------------------------

    use std::os::windows::ffi::OsStringExt;

    const LONE_SURROGATE_ARG: [u16; 3] = [0x61, 0xD800, 0x62];

    fn raw_units(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    #[test]
    fn command_line_direct_preserves_unpaired_surrogate() {
        let arg = std::ffi::OsString::from_wide(&LONE_SURROGATE_ARG);
        let wide = super::build_command_line(std::path::Path::new(r"C:\x\p.exe"), &[arg]);
        let mut expected = raw_units(r"C:\x\p.exe ");
        expected.extend_from_slice(&LONE_SURROGATE_ARG);
        expected.push(0);
        assert_eq!(
            wide, expected,
            "direct command line must carry the unpaired surrogate unchanged"
        );
    }

    #[test]
    fn command_line_direct_quotes_surrogate_arg_containing_space() {
        let units = [0x61, 0x20, 0xD800, 0x62];
        let arg = std::ffi::OsString::from_wide(&units);
        let wide = super::build_command_line(std::path::Path::new(r"C:\x\p.exe"), &[arg]);
        let mut expected = raw_units(r"C:\x\p.exe ");
        expected.push(0x22);
        expected.extend_from_slice(&units);
        expected.push(0x22);
        expected.push(0);
        assert_eq!(wide, expected);
    }

    #[test]
    fn command_line_broker_preserves_unpaired_surrogate() {
        let arg = std::ffi::OsString::from_wide(&LONE_SURROGATE_ARG);
        let argv = vec![std::ffi::OsString::from("--shell-arg"), arg];
        let wide = super::build_broker_command_line(
            std::path::Path::new(r"C:\nono\nono-shell-broker.exe"),
            &argv,
        );
        let mut expected = raw_units(r"C:\nono\nono-shell-broker.exe --shell-arg ");
        expected.extend_from_slice(&LONE_SURROGATE_ARG);
        expected.push(0);
        assert_eq!(
            wide, expected,
            "broker command line must carry the unpaired surrogate unchanged"
        );
    }

    #[test]
    fn command_line_program_name_preserves_surrogate() {
        let program = std::path::PathBuf::from(std::ffi::OsString::from_wide(&[
            0x43, 0x3A, 0x5C, 0xD800, 0x2E, 0x65, 0x78, 0x65,
        ]));
        let wide = super::build_command_line(&program, &[]);
        let expected: Vec<u16> = vec![0x43, 0x3A, 0x5C, 0xD800, 0x2E, 0x65, 0x78, 0x65, 0];
        assert_eq!(wide, expected);
    }

    #[test]
    fn command_line_path_buffers_preserve_surrogate() {
        let units = [0x43, 0x3A, 0x5C, 0xD800, 0x64];
        let path = std::path::PathBuf::from(std::ffi::OsString::from_wide(&units));
        let buf = super::path_to_u16_null_terminated(&path);
        let mut expected = units.to_vec();
        expected.push(0);
        assert_eq!(
            buf, expected,
            "application name / cwd buffer must not be corrupted"
        );
    }

    #[test]
    fn command_line_verbatim_prefix_strip_is_lossless() {
        let mut units = raw_units(r"\\?\C:\");
        units.push(0xD800);
        let path = std::path::PathBuf::from(std::ffi::OsString::from_wide(&units));
        let out = super::normalize_windows_launch_path(&path);
        let mut expected = raw_units(r"C:\");
        expected.push(0xD800);
        assert_eq!(
            out.as_os_str().encode_wide().collect::<Vec<u16>>(),
            expected
        );
    }

    /// The wide port must be byte-identical to the legacy `&str` algorithm for
    /// every valid-Unicode input.
    #[test]
    fn command_line_wide_quote_matches_legacy_for_valid_unicode() {
        let table = [
            "",
            "plain",
            "a b",
            "a\"b",
            "a\\",
            "a\\\\",
            "a\\\\\\\\b",
            "a\\\"b",
            "a\\\\\"b",
            "a\\\\\\\"b",
            r"C:\Program Files\x\",
            "tab\there",
            "caf\u{e9} \u{1F600}",
            "\"",
            "\\",
            " ",
            "trailing space \\",
        ];
        for input in table {
            let legacy: Vec<u16> = super::quote_windows_arg(input).encode_utf16().collect();
            let wide = super::quote_windows_arg_wide(std::ffi::OsStr::new(input));
            assert_eq!(wide, legacy, "quoting diverged for {input:?}");
        }
    }
}

/// Plan 35-01 (REQ-PORT-CLOSURE-01 / P34-DEFER-08a-1): Windows-gated regression
/// tests locking the empty-allow fail-closed invariant + deny/allow precedence +
/// nono-injected-credential bypass. All four tests mirror the Unix env-filter
/// behavior specified in exec_strategy.rs:435-457 (D-20 replay of upstream
/// 1b412a7 + 3657c935 + 780965d7).
///
/// Per CLAUDE.md "Environment variables in tests": each test that seeds a fixture
/// env var uses the project-wide `EnvVarGuard` RAII struct (crate::test_env) which
/// saves and restores the prior value on Drop, and acquires `ENV_LOCK` to prevent
/// data races between parallel test threads. Tests are parallel-safe.
#[cfg(all(test, target_os = "windows"))]
#[allow(clippy::unwrap_used)]
mod env_filter_tests {
    use super::{build_child_env, ExecConfig};
    use crate::test_env::{lock_env, EnvVarGuard};
    use nono::CapabilitySet;
    use std::path::Path;

    /// Construct a minimal `ExecConfig` for env-filter unit testing.
    /// Fields not relevant to `build_child_env`'s env-filter logic are
    /// set to safe sentinel values (empty command, stub resolved_program,
    /// empty CapabilitySet, no cap_file, no session state).
    fn make_minimal_exec_config<'a>(
        command: &'a [std::ffi::OsString],
        resolved_program: &'a Path,
        caps: &'a CapabilitySet,
        current_dir: &'a Path,
        allowed_env_vars: Option<Vec<String>>,
        denied_env_vars: Option<Vec<String>>,
        env_vars: Vec<(&'a str, &'a str)>,
    ) -> ExecConfig<'a> {
        ExecConfig {
            command,
            resolved_program,
            caps,
            env_vars,
            cap_file: None,
            current_dir,
            session_sid: None,
            app_container_name: None,
            package_sid: None,
            interactive_shell: false,
            session_token: None,
            cap_pipe_rendezvous_path: None,
            allowed_env_vars,
            denied_env_vars,
            prefers_low_il_broker: false,
            // Test helper: no interpreter coverage required for launch.rs unit tests.
            interpreters: Vec::new(),
            agent_session: None,
        }
    }

    /// Plan 35-01 T-35-01-01 mitigation: empty allow-list MUST fail closed —
    /// all inherited user env vars are stripped (the only vars that survive are
    /// the Windows runtime block from `append_windows_runtime_env` and
    /// nono-injected credentials, both of which bypass the filter by construction).
    ///
    /// Locks upstream 780965d7's fail-closed invariant on the Windows execution
    /// path (REQ-PORT-CLOSURE-01 Acceptance Criterion 3).
    #[test]
    fn test_windows_empty_allow_denies_all_env_vars() {
        let _lock = lock_env();
        let _guard =
            EnvVarGuard::set_all(&[("NONO_TEST_EMPTY_ALLOW_FIXTURE", "should_be_stripped")]);

        let command: Vec<std::ffi::OsString> = vec![];
        let resolved_program = Path::new(r"C:\tools\agent.exe");
        let caps = CapabilitySet::new();
        let current_dir = Path::new(r"C:\workspace");
        let config = make_minimal_exec_config(
            &command,
            resolved_program,
            &caps,
            current_dir,
            /* allowed */ Some(vec![]),
            /* denied */ None,
            /* env_vars */ vec![],
        );

        let env_pairs = build_child_env(&config).unwrap();

        // The runtime allowlist (PATH, SystemRoot, etc.) and
        // append_windows_runtime_env both bypass the new allow/deny filter,
        // but the fixture key (which is NOT in the runtime allowlist) MUST NOT
        // appear when the allow-list is empty.
        assert!(
            !env_pairs
                .iter()
                .any(|(k, _)| k == "NONO_TEST_EMPTY_ALLOW_FIXTURE"),
            "Empty allow-list MUST strip non-runtime inherited env vars \
             (fail-closed invariant from upstream 780965d7)"
        );
    }

    /// P1 (debug nono-shell-claude-hang, Issue B): a capability-granted READ-ONLY
    /// directory MUST be appended to the curated child PATH (after the System32
    /// baseline) so explicitly-granted user tools (e.g. `<home>\.local\bin\claude.exe`)
    /// resolve by bare name inside the sandbox. A WRITABLE (r+w) directory grant MUST
    /// NOT be added — a non-writable PATH dir cannot be used by the sandboxed agent to
    /// plant-and-execute an attacker-controlled binary, and appending after System32
    /// prevents shadowing of system commands.
    #[test]
    fn test_windows_read_only_granted_dir_appended_to_path() {
        let _lock = lock_env();

        let ro_dir = tempfile::tempdir().unwrap();
        let rw_dir = tempfile::tempdir().unwrap();
        let mut caps = CapabilitySet::new();
        caps.add_fs(nono::FsCapability::new_dir(ro_dir.path(), nono::AccessMode::Read).unwrap());
        caps.add_fs(
            nono::FsCapability::new_dir(rw_dir.path(), nono::AccessMode::ReadWrite).unwrap(),
        );

        let command: Vec<std::ffi::OsString> = vec![];
        let resolved_program = Path::new(r"C:\tools\agent.exe");
        let current_dir = Path::new(r"C:\workspace");
        let config = make_minimal_exec_config(
            &command,
            resolved_program,
            &caps,
            current_dir,
            /* allowed */ None,
            /* denied */ None,
            /* env_vars */ vec![],
        );

        let env_pairs = build_child_env(&config).unwrap();
        let path = env_pairs
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("PATH"))
            .map(|(_, v)| v.clone())
            .expect("curated PATH must be present");
        let path_lc = path.to_ascii_lowercase();

        // Capability paths are canonicalized (\\?\-prefixed); the PATH entry must
        // be the stripped plain form, never the verbatim prefix.
        let ro_plain = super::normalize_windows_launch_path(&ro_dir.path().canonicalize().unwrap());
        let ro_lc = ro_plain.to_string_lossy().to_ascii_lowercase();
        assert!(
            path_lc.contains(&ro_lc),
            "read-only granted dir must be appended to PATH; dir={ro_lc} path={path}"
        );
        assert!(
            !path.contains(r"\\?\"),
            "PATH entries must not carry the \\\\?\\ verbatim prefix; got: {path}"
        );

        // System32 baseline must precede the appended grant.
        let sys32_idx = path_lc.find("system32").expect("System32 in curated PATH");
        let ro_idx = path_lc.find(&ro_lc).unwrap();
        assert!(
            sys32_idx < ro_idx,
            "System32 must precede appended capability grants (no shadowing); path={path}"
        );

        // The writable (r+w) grant MUST NOT be added.
        let rw_plain = super::normalize_windows_launch_path(&rw_dir.path().canonicalize().unwrap());
        let rw_lc = rw_plain.to_string_lossy().to_ascii_lowercase();
        assert!(
            !path_lc.contains(&rw_lc),
            "writable (r+w) granted dir MUST NOT be added to PATH; dir={rw_lc} path={path}"
        );
    }

    /// Plan 35-01 T-35-01-02 mitigation (deny wins): a key matching the deny-list
    /// MUST be stripped from the child environment regardless of allow-list state.
    /// Locks the deny-before-allow precedence mirrored from exec_strategy.rs:443-456.
    #[test]
    fn test_windows_deny_strips_matching_env_vars() {
        let _lock = lock_env();
        let _guard = EnvVarGuard::set_all(&[("NONO_TEST_DENY_FIXTURE_A", "should_be_stripped")]);

        let command: Vec<std::ffi::OsString> = vec![];
        let resolved_program = Path::new(r"C:\tools\agent.exe");
        let caps = CapabilitySet::new();
        let current_dir = Path::new(r"C:\workspace");
        let config = make_minimal_exec_config(
            &command,
            resolved_program,
            &caps,
            current_dir,
            /* allowed */ None,
            /* denied */ Some(vec!["NONO_TEST_DENY_FIXTURE_*".to_string()]),
            /* env_vars */ vec![],
        );

        let env_pairs = build_child_env(&config).unwrap();

        assert!(
            !env_pairs
                .iter()
                .any(|(k, _)| k == "NONO_TEST_DENY_FIXTURE_A"),
            "deny_vars pattern 'NONO_TEST_DENY_FIXTURE_*' must strip \
             NONO_TEST_DENY_FIXTURE_A from the child env"
        );
    }

    /// Windows env names are case-insensitive: a deny pattern written in a
    /// different case than the inherited variable MUST still strip it.
    #[test]
    fn test_windows_deny_pattern_matches_case_insensitively() {
        let _lock = lock_env();
        let _guard = EnvVarGuard::set_all(&[("NONO_TEST_CASE_DENY_FIXTURE_A", "stripped")]);

        let command: Vec<std::ffi::OsString> = vec![];
        let resolved_program = Path::new(r"C:\tools\agent.exe");
        let caps = CapabilitySet::new();
        let current_dir = Path::new(r"C:\workspace");
        let config = make_minimal_exec_config(
            &command,
            resolved_program,
            &caps,
            current_dir,
            /* allowed */ None,
            /* denied */ Some(vec!["nono_test_case_deny_fixture_*".to_string()]),
            /* env_vars */ vec![],
        );

        let env_pairs = build_child_env(&config).unwrap();

        assert!(
            !env_pairs
                .iter()
                .any(|(k, _)| k == "NONO_TEST_CASE_DENY_FIXTURE_A"),
            "a differently-cased deny pattern must strip the variable on Windows"
        );
    }

    /// Windows env names are case-insensitive: an allow pattern written in a
    /// different case than the inherited variable MUST still admit it.
    #[test]
    fn test_windows_allow_pattern_matches_case_insensitively() {
        let _lock = lock_env();
        let _guard = EnvVarGuard::set_all(&[("NONO_TEST_CASE_ALLOW_FIXTURE_A", "kept")]);

        let command: Vec<std::ffi::OsString> = vec![];
        let resolved_program = Path::new(r"C:\tools\agent.exe");
        let caps = CapabilitySet::new();
        let current_dir = Path::new(r"C:\workspace");
        let config = make_minimal_exec_config(
            &command,
            resolved_program,
            &caps,
            current_dir,
            /* allowed */ Some(vec!["nono_test_case_allow_fixture_*".to_string()]),
            /* denied */ None,
            /* env_vars */ vec![],
        );

        let env_pairs = build_child_env(&config).unwrap();

        assert!(
            env_pairs
                .iter()
                .any(|(k, _)| k == "NONO_TEST_CASE_ALLOW_FIXTURE_A"),
            "a differently-cased allow pattern must admit the variable on Windows"
        );
    }

    /// Plan 35-01 (REQ-PORT-CLOSURE-01 Acceptance Criterion 2): allow-list with
    /// specific keys MUST pass through the matching key and strip unmatched keys.
    #[test]
    fn test_windows_allow_passes_only_matching_env_vars() {
        let _lock = lock_env();
        let _guard = EnvVarGuard::set_all(&[
            ("NONO_TEST_ALLOW_FIXTURE_KEEP", "passes"),
            ("NONO_TEST_ALLOW_FIXTURE_DROP", "stripped"),
        ]);

        let command: Vec<std::ffi::OsString> = vec![];
        let resolved_program = Path::new(r"C:\tools\agent.exe");
        let caps = CapabilitySet::new();
        let current_dir = Path::new(r"C:\workspace");
        let config = make_minimal_exec_config(
            &command,
            resolved_program,
            &caps,
            current_dir,
            /* allowed */ Some(vec!["NONO_TEST_ALLOW_FIXTURE_KEEP".to_string()]),
            /* denied */ None,
            /* env_vars */ vec![],
        );

        let env_pairs = build_child_env(&config).unwrap();

        assert!(
            env_pairs
                .iter()
                .any(|(k, v)| k == "NONO_TEST_ALLOW_FIXTURE_KEEP" && v == "passes"),
            "NONO_TEST_ALLOW_FIXTURE_KEEP must pass through the allow-list filter"
        );
        assert!(
            !env_pairs
                .iter()
                .any(|(k, _)| k == "NONO_TEST_ALLOW_FIXTURE_DROP"),
            "NONO_TEST_ALLOW_FIXTURE_DROP must be stripped when not in allow-list"
        );
    }

    /// Plan 35-01 T-35-01-04 mitigation: nono-injected credentials (config.env_vars)
    /// MUST bypass BOTH the deny-list and the allow-list. The credentials are
    /// appended unconditionally after the filter loop (launch.rs:672-674).
    ///
    /// This locks the documented invariant from exec_strategy.rs:465-467 on the
    /// Windows execution path. Operators relying on --env-deny to strip
    /// nono-injected secrets would be misled; by design, injected creds are
    /// always forwarded to the sandboxed child.
    #[test]
    fn test_windows_nono_injected_credentials_bypass_both() {
        let command: Vec<std::ffi::OsString> = vec![];
        let resolved_program = Path::new(r"C:\tools\agent.exe");
        let caps = CapabilitySet::new();
        let current_dir = Path::new(r"C:\workspace");
        let config = make_minimal_exec_config(
            &command,
            resolved_program,
            &caps,
            current_dir,
            /* allowed */ Some(vec![]),
            /* denied */ Some(vec!["NONO_INJECTED_CRED".to_string()]),
            /* env_vars */ vec![("NONO_INJECTED_CRED", "secret")],
        );

        let env_pairs = build_child_env(&config).unwrap();

        assert!(
            env_pairs
                .iter()
                .any(|(k, v)| k == "NONO_INJECTED_CRED" && v == "secret"),
            "Nono-injected credentials MUST bypass both allow-list and deny-list \
             filters (config.env_vars appended unconditionally per design)"
        );
    }

    /// Regression guard for debug session `broker-receipt-not-written`
    /// (RCPT-01).
    ///
    /// # The CLASS, not just the instance
    ///
    /// `nono-shell-broker.exe` is a SUPERVISOR, but both broker arms hand it a
    /// clone of the CONFINED CHILD's sanitized environment
    /// (`broker_env_pairs = env_pairs.clone()`). Any supervisor duty the broker
    /// performs using a PATH variable read from that environment therefore
    /// silently retargets into the sandbox. `PROGRAMDATA` is the instance that
    /// bit us: the broker resolved its receipt sink from it and wrote every
    /// `*.broker.jsonl` into `<workdir>\.nono-runtime\programdata\nono\receipts`
    /// instead of the machine-wide sink, where nothing looked for it, and no
    /// error was raised because the (redirected) write genuinely succeeded.
    ///
    /// This test pins the two facts that together caused it, so that removing
    /// either one fails loudly:
    ///
    /// 1. `build_child_env`'s `PROGRAMDATA` IS a redirect — it is not the
    ///    machine-wide root. (Perturbation: delete the redirect and this fails,
    ///    which is also a real sandbox regression.)
    /// 2. The broker argv therefore carries the real, validated base
    ///    out-of-band. (Perturbation: delete
    ///    `push_broker_receipt_sink_base_arg` and this fails.)
    ///
    /// Both branches of the `resolve_sink_base` result assert something, so a
    /// host whose `C:\ProgramData` does not validate cannot pass vacuously —
    /// on that path the argv must be EMPTY (visible degrade), never a silent
    /// fallback to the redirected value.
    #[test]
    fn broker_receipt_sink_base_travels_on_argv_not_through_the_redirected_child_env() {
        let command: Vec<std::ffi::OsString> = vec![];
        let resolved_program = Path::new(r"C:\tools\agent.exe");
        let caps = CapabilitySet::new();
        let current_dir = Path::new(r"C:\workspace");
        let config = make_minimal_exec_config(
            &command,
            resolved_program,
            &caps,
            current_dir,
            /* allowed */ None,
            /* denied */ None,
            /* env_vars */ vec![],
        );

        let env_pairs = build_child_env(&config).unwrap();
        let redirected = env_pairs
            .iter()
            .rev()
            .find(|(k, _)| k.eq_ignore_ascii_case("PROGRAMDATA"))
            .map(|(_, v)| v.clone());

        // Fact 1: the child env's PROGRAMDATA is a sandbox-local redirect.
        if let Some(ref redirected) = redirected {
            assert!(
                redirected.to_ascii_lowercase().ends_with("programdata")
                    && !redirected.eq_ignore_ascii_case(r"C:\ProgramData"),
                "build_child_env's PROGRAMDATA must be the sandbox-local redirect, not the \
                 machine-wide root — this is precisely why the broker must not read it: {redirected}"
            );
        }

        // Fact 2: the real base reaches the broker on argv instead.
        let mut broker_args: Vec<std::ffi::OsString> = Vec::new();
        super::push_broker_receipt_sink_base_arg(&mut broker_args);

        match crate::receipt_sink::resolve_sink_base() {
            Ok(base) => {
                assert_eq!(
                    broker_args,
                    vec![
                        std::ffi::OsString::from("--receipt-sink-base"),
                        base.clone().into_os_string(),
                    ],
                    "a validated base must be passed to the broker on argv"
                );
                if let Some(ref redirected) = redirected {
                    assert_ne!(
                        base.as_os_str().to_string_lossy().to_ascii_lowercase(),
                        redirected.to_ascii_lowercase(),
                        "the argv base must be the machine-wide root, NOT the child redirect"
                    );
                }
            }
            Err(_) => {
                assert!(
                    broker_args.is_empty(),
                    "an unvalidatable base must degrade visibly (no flag at all), never fall \
                     back to the redirected child value: {broker_args:?}"
                );
            }
        }
    }

    /// Regression guard for debug session `broker-appcontainer-spawn-203` — the
    /// bug itself.
    ///
    /// # What actually broke
    ///
    /// On the `BrokerLaunchNoPty` arm the broker spawns the lowbox child with
    /// `CreateProcessW` + `PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES` and
    /// `lpEnvironment = NULL`, so the child inherits the broker's environment —
    /// which is a clone of the CONFINED CHILD's sanitized environment. Windows
    /// refuses that spawn with `ERROR_ENVVAR_NOT_FOUND` (203) unless a
    /// `LOCALAPPDATA` entry is PRESENT in it. `build_child_env`'s skip-list
    /// drops the inherited copy, and `append_windows_runtime_env` used to
    /// re-add it only AFTER its `choose_windows_runtime_root` early return —
    /// which fires whenever the launch has NO user-intent writable directory
    /// grant. Read-only confinement, the strictest posture, was therefore the
    /// exact posture that could not launch at all.
    ///
    /// # This test pins the RIGHT gate
    ///
    /// A read grant on a SCRATCH directory does NOT reach `CreateProcessW`: it
    /// is stopped EARLIER, by the execution-directory allowlist
    /// (`Platform not supported: ... execution directory outside supported
    /// allowlist`). Only a read grant COVERING THE EXECUTION DIRECTORY reaches
    /// the 203. So the capability shape below grants read on `current_dir`
    /// itself, and the test asserts (fact 0) that this shape really does land
    /// in the no-writable-runtime-root branch — without that assertion the test
    /// could pass vacuously by exercising the granted-runtime-root path
    /// instead.
    ///
    /// # Perturbation
    ///
    /// Deleting the sentinel export fails fact 1 — and that same deletion
    /// reproduces `GetLastError=203` live. Replacing the sentinel with a fixed
    /// path fails fact 4. Adding it to the `create_dir_all` loop fails fact 2.
    /// Restoring a real user path instead fails facts 3 and 5.
    #[test]
    fn read_only_grant_still_defines_localappdata_so_the_lowbox_spawn_can_be_created() {
        let _lock = lock_env();

        // The EXECUTION DIRECTORY, granted READ-ONLY. Nothing writable.
        let exec_dir = tempfile::tempdir().unwrap();
        let exec_dir_path = exec_dir.path().canonicalize().unwrap();
        let mut caps = CapabilitySet::new();
        caps.add_fs(nono::FsCapability::new_dir(&exec_dir_path, nono::AccessMode::Read).unwrap());

        let command: Vec<std::ffi::OsString> = vec![];
        let resolved_program = exec_dir_path.join("agent.exe");
        let config = make_minimal_exec_config(
            &command,
            &resolved_program,
            &caps,
            &exec_dir_path,
            /* allowed */ None,
            /* denied */ None,
            /* env_vars */ vec![],
        );

        // Fact 0: this capability shape really is the no-writable-runtime-root
        // branch. If a future change makes a read-only grant resolve a runtime
        // root, the rest of this test would pass for the wrong reason.
        assert!(
            super::choose_windows_runtime_root(&config).is_none(),
            "test fixture must exercise the runtime_root == None branch; a read-only \
             grant must not resolve a writable runtime root"
        );

        let env_pairs = build_child_env(&config).unwrap();
        let localappdata: Vec<&String> = env_pairs
            .iter()
            .filter(|(k, _)| k.eq_ignore_ascii_case("LOCALAPPDATA"))
            .map(|(_, v)| v)
            .collect();

        // Fact 1: LOCALAPPDATA is DEFINED. This is the whole bug. Without it
        // the broker's AppContainer CreateProcessW fails GetLastError=203 and
        // no confined child is ever created.
        assert_eq!(
            localappdata.len(),
            1,
            "exactly one LOCALAPPDATA entry must reach the child env block; \
             absent => the AppContainer spawn fails ERROR_ENVVAR_NOT_FOUND (203). \
             got: {localappdata:?}"
        );
        let sentinel = localappdata[0].clone();
        assert!(
            !sentinel.trim().is_empty(),
            "LOCALAPPDATA must not be empty: {sentinel:?}"
        );

        // Fact 2: the sentinel is NEVER materialised. It grants nothing, and
        // `append_windows_runtime_env` must not pass it to the `create_dir_all`
        // loop that builds the granted-runtime-root tree.
        let sentinel_path = std::path::Path::new(&sentinel);
        assert!(
            !sentinel_path.exists(),
            "the sentinel must never be created on disk: {sentinel}"
        );
        let sentinel_root = sentinel_path
            .parent()
            .and_then(|p| p.parent())
            .expect("sentinel has <root>/<nonce>/local shape");
        assert!(
            !sentinel_root.exists(),
            "the sentinel's per-launch root must never be created on disk: {}",
            sentinel_root.display()
        );

        // Fact 3: no real user path is handed to the sandbox. The broker spawns
        // with lpEnvironment=NULL, so anything set here reaches the confined
        // child; un-redirecting a real path would weaken confinement.
        assert!(
            sentinel.contains(super::NO_WRITABLE_STORAGE_SENTINEL_DIR),
            "the sentinel must be the self-describing synthetic path, not a real \
             user location: {sentinel}"
        );
        for real in ["LOCALAPPDATA", "USERPROFILE", "APPDATA"] {
            if let Some(value) = std::env::var_os(real) {
                let value = value.to_string_lossy().to_ascii_lowercase();
                if value.is_empty() {
                    continue;
                }
                assert!(
                    !sentinel.to_ascii_lowercase().starts_with(&value),
                    "the sentinel must not be rooted at the real %{real}% ({value}): {sentinel}"
                );
            }
        }

        // Fact 4: UNPREDICTABILITY IS A SECURITY PROPERTY. A stable, shared
        // sentinel could be pre-created by an unrestricted Medium-IL sibling,
        // silently turning "grants nothing" into a real directory the confined
        // child's %LOCALAPPDATA% names. Two launches must never collide.
        let second = build_child_env(&config).unwrap();
        let second_sentinel = second
            .iter()
            .rev()
            .find(|(k, _)| k.eq_ignore_ascii_case("LOCALAPPDATA"))
            .map(|(_, v)| v.clone())
            .expect("second launch must also define LOCALAPPDATA");
        assert_ne!(
            sentinel, second_sentinel,
            "the sentinel MUST be per-launch and unpredictable — a predictable \
             shared path is squattable by a Medium-IL sibling"
        );

        // Fact 5: the sentinel's root is one a non-elevated Medium-IL sibling
        // cannot create into (defence 2 behind the entropy). It lives under
        // %SystemRoot%.
        let system_root = env_pairs
            .iter()
            .rev()
            .find(|(k, _)| k.eq_ignore_ascii_case("SystemRoot"))
            .map(|(_, v)| v.clone())
            .expect("SystemRoot must be present");
        assert!(
            sentinel
                .to_ascii_lowercase()
                .starts_with(&system_root.to_ascii_lowercase()),
            "the sentinel must be rooted under SystemRoot ({system_root}), which a \
             non-elevated Medium-IL process cannot write into: {sentinel}"
        );

        // Fact 6: the no-storage branch must not smuggle in the other
        // runtime-root redirects. Only the name Windows structurally requires
        // is defined; the child genuinely has no storage.
        for leaked in ["TEMP", "TMP", "APPDATA", "USERPROFILE", "HOME"] {
            assert!(
                !env_pairs
                    .iter()
                    .any(|(k, _)| k.eq_ignore_ascii_case(leaked)),
                "{leaked} must stay undefined in the no-writable-storage branch"
            );
        }
    }

    /// Regression guard for E12 of debug session `broker-appcontainer-spawn-203`
    /// — a PRE-EXISTING defect that is NOT the cause of that bug (it was equally
    /// present in the runs that succeeded and the runs that failed).
    ///
    /// `%SystemDrive%` names the VOLUME the system root lives on (`C:`).
    /// `append_windows_runtime_env` used to set it to `system_root.join("System32")`,
    /// which a live probe of the confined child's environment measured as
    /// `SystemDrive=C:\Windows\System32`. Any sandboxed tool composing
    /// `%SystemDrive%\<something>` therefore resolved it under System32.
    #[test]
    fn system_drive_is_the_volume_root_not_a_directory_under_it() {
        let _lock = lock_env();

        let command: Vec<std::ffi::OsString> = vec![];
        let resolved_program = Path::new(r"C:\tools\agent.exe");
        let caps = CapabilitySet::new();
        let current_dir = Path::new(r"C:\workspace");
        let config = make_minimal_exec_config(
            &command,
            resolved_program,
            &caps,
            current_dir,
            /* allowed */ None,
            /* denied */ None,
            /* env_vars */ vec![],
        );

        let env_pairs = build_child_env(&config).unwrap();
        let system_drive = env_pairs
            .iter()
            .rev()
            .find(|(k, _)| k.eq_ignore_ascii_case("SystemDrive"))
            .map(|(_, v)| v.clone())
            .expect("SystemDrive must be present in the curated child environment");

        assert!(
            !system_drive.to_ascii_lowercase().contains("system32"),
            "SystemDrive must be the volume root, never a directory under it \
             (E12 regression): {system_drive}"
        );
        // A drive prefix is exactly `X:` — no separator, no trailing component.
        assert!(
            system_drive.len() == 2
                && system_drive.ends_with(':')
                && system_drive.starts_with(|c: char| c.is_ascii_alphabetic()),
            "SystemDrive must be a bare `X:` drive prefix; got: {system_drive}"
        );

        // And it must agree with the SystemRoot this same call emitted.
        let system_root = env_pairs
            .iter()
            .rev()
            .find(|(k, _)| k.eq_ignore_ascii_case("SystemRoot"))
            .map(|(_, v)| v.clone())
            .expect("SystemRoot must be present in the curated child environment");
        assert!(
            system_root
                .to_ascii_lowercase()
                .starts_with(&system_drive.to_ascii_lowercase()),
            "SystemDrive ({system_drive}) must be the drive SystemRoot ({system_root}) lives on"
        );
    }

    fn cwd_config<'a>(
        command: &'a [std::ffi::OsString],
        program: &'a Path,
        caps: &'a CapabilitySet,
        dir: &'a Path,
    ) -> ExecConfig<'a> {
        make_minimal_exec_config(command, program, caps, dir, None, None, vec![])
    }

    fn os(s: &str) -> std::ffi::OsString {
        std::ffi::OsString::from(s)
    }

    /// D-15: inherited MSYS `PWD` and hidden `=X:` vars are rewritten/stripped.
    #[test]
    fn build_child_env_finalizes_pwd_and_drive_vars() {
        let command: Vec<std::ffi::OsString> = vec![];
        let program = Path::new(r"C:\tools\agent.exe");
        let caps = CapabilitySet::new();
        let dir = Path::new(r"C:\workspace");
        let config = cwd_config(&command, program, &caps, dir);
        let inherited = vec![
            (os("PWD"), os("/c/other")),
            (os("=C:"), os(r"C:\parent")),
            (os("=D:"), os(r"D:\x")),
            (os("NONO_TEST_KEEP"), os("kept")),
        ];
        let env_pairs = super::build_child_env_from(inherited, &config).unwrap();
        let get = |k: &str| {
            env_pairs
                .iter()
                .find(|(key, _)| key == k)
                .map(|(_, v)| v.as_str())
        };
        assert_eq!(get("PWD"), Some(r"C:\workspace"));
        assert_eq!(get("=C:"), Some(r"C:\workspace"));
        assert_eq!(get("=D:"), None);
        assert_eq!(get("NONO_TEST_KEEP"), Some("kept"));
    }

    /// D-15: PWD is never added when the parent did not have one.
    #[test]
    fn build_child_env_does_not_add_pwd() {
        let command: Vec<std::ffi::OsString> = vec![];
        let program = Path::new(r"C:\tools\agent.exe");
        let caps = CapabilitySet::new();
        let dir = Path::new(r"C:\workspace");
        let config = cwd_config(&command, program, &caps, dir);
        let env_pairs = super::build_child_env_from(vec![(os("A"), os("b"))], &config).unwrap();
        assert!(env_pairs
            .iter()
            .all(|(k, _)| !k.eq_ignore_ascii_case("PWD")));
    }

    /// F-3: non-Unicode key or value is dropped fail-closed, never a panic.
    #[test]
    fn build_child_env_drops_non_unicode_pairs_without_panic() {
        use std::os::windows::ffi::OsStringExt;
        let bad = std::ffi::OsString::from_wide(&[0x0062, 0xD800, 0x0063]);
        let command: Vec<std::ffi::OsString> = vec![];
        let program = Path::new(r"C:\tools\agent.exe");
        let caps = CapabilitySet::new();
        let dir = Path::new(r"C:\workspace");
        let config = cwd_config(&command, program, &caps, dir);
        let inherited = vec![
            (os("NONO_TEST_BADVAL"), bad.clone()),
            (bad, os("v")),
            (os("NONO_TEST_GOOD"), os("ok")),
        ];
        let env_pairs = super::build_child_env_from(inherited, &config).unwrap();
        assert!(env_pairs.iter().all(|(k, _)| k != "NONO_TEST_BADVAL"));
        assert!(env_pairs
            .iter()
            .any(|(k, v)| k == "NONO_TEST_GOOD" && v == "ok"));
    }

    // -----------------------------------------------------------------------
    // Phase 126.1 plan 11: agent child environment scrub
    // -----------------------------------------------------------------------

    fn os_pairs(pairs: &[(&str, &str)]) -> Vec<(std::ffi::OsString, std::ffi::OsString)> {
        pairs
            .iter()
            .map(|(k, v)| (std::ffi::OsString::from(k), std::ffi::OsString::from(v)))
            .collect()
    }

    fn spoofed_inherited() -> Vec<(std::ffi::OsString, std::ffi::OsString)> {
        os_pairs(&[
            ("NONO_RECEIPT_PATH", "spoof"),
            ("NONO_AGENT_RECORD_PATH", "spoof"),
            ("NONO_SERVICE_FOO_URL", "http://evil"),
            ("nono_service_foo_key", "http://evil"),
            ("NONO_SERVICE_HOMETOWN_URL", "spoof"),
            ("USERKEY_VAR", "sentinel"),
            ("UNRELATED_VAR", "kept"),
        ])
    }

    fn agent_env_block(agent: bool) -> Vec<(String, String)> {
        let sink = tempfile::tempdir().unwrap();
        let dir =
            crate::agent_session_files::SessionDir::create_in(sink.path(), "126-11-env").unwrap();
        let ctx = super::super::agent_session::AgentSessionContext::for_test(
            dir,
            "126-11-env",
            vec!["USERKEY_VAR".to_string()],
        );
        let command: Vec<std::ffi::OsString> = Vec::new();
        let program = std::path::PathBuf::from("stub.exe");
        let caps = CapabilitySet::new();
        let cwd = std::env::temp_dir();
        let mut config = make_minimal_exec_config(
            &command,
            &program,
            &caps,
            &cwd,
            None,
            None,
            vec![
                ("NONO_RECEIPT_PATH", "C:\\real\\r.json"),
                ("NONO_AGENT_RECORD_PATH", "C:\\real\\a.json"),
                ("NONO_SERVICE_GATEWAY_URL", "http://127.0.0.1:1/svc/gateway"),
            ],
        );
        if agent {
            config.agent_session = Some(ctx);
        }
        super::build_child_env_from(spoofed_inherited(), &config).unwrap()
    }

    // -----------------------------------------------------------------------
    // Phase 126.1 plan 28 (R2-B-CR-03, value half): the user key never reaches
    // the child under any name
    // -----------------------------------------------------------------------

    const THROWAWAY_USER_KEY: &str = "throwaway-user-key-0xA1B2C3";

    /// Build an agent child env whose user key is `THROWAWAY_USER_KEY`, with
    /// the given inherited and appended pairs and denied names.
    fn user_key_env(
        inherited: &[(&str, &str)],
        appended: Vec<(&str, &str)>,
        denied: &[&str],
    ) -> nono::Result<Vec<(String, String)>> {
        let sink = tempfile::tempdir().unwrap();
        let dir =
            crate::agent_session_files::SessionDir::create_in(sink.path(), "126-28-env").unwrap();
        let ctx = super::super::agent_session::AgentSessionContext::for_test(
            dir,
            "126-28-env",
            denied.iter().map(|d| (*d).to_string()).collect(),
        )
        .with_user_key(THROWAWAY_USER_KEY);
        let command: Vec<std::ffi::OsString> = Vec::new();
        let program = std::path::PathBuf::from("stub.exe");
        let caps = CapabilitySet::new();
        let cwd = std::env::temp_dir();
        let mut config =
            make_minimal_exec_config(&command, &program, &caps, &cwd, None, None, appended);
        config.agent_session = Some(ctx);
        super::build_child_env_from(os_pairs(inherited), &config)
    }

    fn assert_user_key_refusal(res: nono::Result<Vec<(String, String)>>) {
        match res {
            Err(nono::NonoError::SandboxInit(m)) => {
                assert!(m.contains("user key"), "{m}");
                assert!(!m.contains(THROWAWAY_USER_KEY), "value shown: {m}");
                assert!(!m.contains("TOOL_TOKEN"), "name shown: {m}");
            }
            other => panic!("expected the user-key refusal, got {:?}", other.err()),
        }
    }

    #[test]
    fn agent_user_key_value_appended_refused() {
        assert_user_key_refusal(user_key_env(
            &[],
            vec![("TOOL_TOKEN", THROWAWAY_USER_KEY)],
            &["NONO_USER_KEY"],
        ));
    }

    #[test]
    fn agent_user_key_value_inherited_refused() {
        assert_user_key_refusal(user_key_env(
            &[("SOME_PASSTHROUGH", THROWAWAY_USER_KEY)],
            vec![],
            &["NONO_USER_KEY"],
        ));
    }

    #[test]
    fn agent_user_key_value_denied_name_appended_refused() {
        assert_user_key_refusal(user_key_env(
            &[],
            vec![("nono_user_key", "anything")],
            &["NONO_USER_KEY"],
        ));
    }

    #[test]
    fn agent_user_key_value_inherited_denied_name_still_scrubbed() {
        let env = user_key_env(
            &[("NONO_USER_KEY", "anything"), ("KEPT", "ok")],
            vec![],
            &["NONO_USER_KEY"],
        )
        .unwrap();
        assert_eq!(count_ci(&env, "NONO_USER_KEY"), 0);
        assert!(env.iter().any(|(k, v)| k == "KEPT" && v == "ok"));
    }

    #[test]
    fn agent_user_key_value_controls() {
        // Unrelated values (including a near miss) succeed.
        let env = user_key_env(
            &[("A", "x")],
            vec![("TOOL_TOKEN", "throwaway-user-key-0xA1B2C4")],
            &["NONO_USER_KEY"],
        )
        .unwrap();
        assert!(env.iter().any(|(k, _)| k == "TOOL_TOKEN"));
        // A non-agent config never refuses, even for the same value.
        let command: Vec<std::ffi::OsString> = Vec::new();
        let program = std::path::PathBuf::from("stub.exe");
        let caps = CapabilitySet::new();
        let cwd = std::env::temp_dir();
        let config = make_minimal_exec_config(
            &command,
            &program,
            &caps,
            &cwd,
            None,
            None,
            vec![("TOOL_TOKEN", THROWAWAY_USER_KEY)],
        );
        assert!(super::build_child_env_from(Vec::new(), &config).is_ok());
    }

    /// The final sweep covers pushes made outside the three guarded sites
    /// (runtime env, cwd finalisation, broker env).
    #[test]
    fn agent_user_key_value_final_sweep_refuses_any_pushed_pair() {
        let sink = tempfile::tempdir().unwrap();
        let dir =
            crate::agent_session_files::SessionDir::create_in(sink.path(), "126-28-sweep").unwrap();
        let ctx = super::super::agent_session::AgentSessionContext::for_test(
            dir,
            "126-28-sweep",
            Vec::new(),
        )
        .with_user_key(THROWAWAY_USER_KEY);
        let ok = vec![("A".to_string(), "b".to_string())];
        assert!(super::check_agent_env_final(Some(&ctx), &ok).is_ok());
        let bad = vec![
            ("A".to_string(), "b".to_string()),
            ("LATE_PUSH".to_string(), THROWAWAY_USER_KEY.to_string()),
        ];
        assert!(super::check_agent_env_final(Some(&ctx), &bad).is_err());
        assert!(super::check_agent_env_final(None, &bad).is_ok());
    }

    /// DISCOVERY: every push into a child environment vector in production
    /// code is accounted for. A new push site changes a count and fails here;
    /// a guarded site loses its guard and fails here; the block builder must
    /// only ever see a vector that passed the final sweep.
    #[test]
    fn agent_user_key_value_push_discovery() {
        let scan = crate::cfg_test_regions::scan_production(include_str!("launch.rs"));
        scan.assert_split_is_correct("exec_strategy_windows/launch.rs");
        let push = concat!("env_pairs", ".push(");
        let extend = concat!("env_pairs", ".extend(");
        let block = concat!("build_windows_environment_block", "(");
        let guard = concat!("check_agent_env_pair", "(");
        let sweep = concat!("check_agent_env_final", "(");
        let lines: Vec<&str> = scan.lines.iter().map(|(_, l)| l.as_str()).collect();
        let mut current_fn = String::new();
        let mut pushes: std::collections::BTreeMap<String, usize> = Default::default();
        let mut block_calls: Vec<usize> = Vec::new();
        for (idx, line) in lines.iter().enumerate() {
            for prefix in ["pub(super) fn ", "pub(crate) fn ", "pub fn ", "fn "] {
                if let Some(rest) = line.strip_prefix(prefix) {
                    current_fn = rest
                        .split(['(', '<'])
                        .next()
                        .unwrap_or_default()
                        .to_string();
                }
            }
            if line.contains(push) || line.contains(extend) {
                *pushes.entry(current_fn.clone()).or_insert(0) += 1;
            }
            if line.contains(block)
                && !line.contains(concat!("fn ", "build_windows_environment_block"))
            {
                block_calls.push(idx);
            }
        }
        // Reviewed production push sites per function. A change here is a
        // new way to put a value into the child environment: it must be
        // reviewed against the user-key rule (the final sweep covers it, but
        // the reviewer must confirm that, then update this list).
        let reviewed: std::collections::BTreeMap<String, usize> = [
            ("build_child_env_from", 3usize),
            ("append_windows_runtime_env", 9),
            ("spawn_windows_child", 3),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect();
        assert!(!pushes.is_empty(), "non-vacuity: the scan found no pushes");
        assert_eq!(pushes, reviewed, "unreviewed child-environment push site");

        // Guard placement: each push in build_child_env_from follows a
        // `check_agent_env_pair(` call within 8 lines.
        let mut in_fn = false;
        let mut last_guard: Option<usize> = None;
        let mut guarded = 0usize;
        for (idx, line) in lines.iter().enumerate() {
            if line.starts_with("pub(super) fn build_child_env_from") {
                in_fn = true;
            } else if in_fn && line.starts_with("fn ") {
                in_fn = false;
            }
            if !in_fn {
                continue;
            }
            if line.contains(guard) {
                last_guard = Some(idx);
            }
            if line.contains(push) {
                assert!(
                    last_guard.is_some_and(|g| idx - g <= 8),
                    "unguarded push in build_child_env_from at scan line {idx}"
                );
                guarded += 1;
            }
        }
        assert_eq!(guarded, 3, "all three pushes must be guarded");

        // The block builder only sees `build_child_env(config)?` output or a
        // vector that just passed the final sweep.
        assert_eq!(block_calls.len(), 2, "reviewed block-builder call sites");
        for idx in &block_calls {
            let window = lines[idx.saturating_sub(3)..=*idx].join("\n");
            assert!(
                window.contains(sweep) || window.contains(concat!("build_child_env", "(config)?")),
                "environment block built from a vector that skipped the sweep: {window}"
            );
        }

        // The builder's tail runs the sweep right before returning.
        let tail = lines
            .iter()
            .position(|l| l.contains(concat!("Ok(", "env_pairs)")))
            .expect("build_child_env_from tail");
        assert!(
            lines[tail.saturating_sub(2)..tail]
                .iter()
                .any(|l| l.contains(sweep)),
            "the final sweep must immediately precede the return"
        );
    }

    fn count_ci(env: &[(String, String)], name: &str) -> usize {
        env.iter()
            .filter(|(k, _)| k.eq_ignore_ascii_case(name))
            .count()
    }

    #[test]
    fn agent_env_scrub_removes_spoofed_contract_variables() {
        let env = agent_env_block(true);
        for (k, v) in &env {
            assert_ne!(v, "spoof", "spoofed value survived under {k}");
            assert_ne!(v, "http://evil", "spoofed value survived under {k}");
        }
        assert_eq!(count_ci(&env, "NONO_SERVICE_FOO_URL"), 0);
        assert_eq!(count_ci(&env, "NONO_SERVICE_HOMETOWN_URL"), 0);
    }

    #[test]
    fn agent_env_scrub_removes_the_user_key_variable() {
        let env = agent_env_block(true);
        assert_eq!(count_ci(&env, "USERKEY_VAR"), 0);
        assert!(env.iter().all(|(_, v)| v != "sentinel"));
    }

    #[test]
    fn agent_env_scrub_keeps_nono_values_exactly_once() {
        let env = agent_env_block(true);
        assert_eq!(count_ci(&env, "NONO_RECEIPT_PATH"), 1);
        assert_eq!(count_ci(&env, "NONO_AGENT_RECORD_PATH"), 1);
        assert_eq!(count_ci(&env, "NONO_SERVICE_GATEWAY_URL"), 1);
        assert!(env
            .iter()
            .any(|(k, v)| k == "NONO_RECEIPT_PATH" && v == "C:\\real\\r.json"));
    }

    #[test]
    fn agent_env_scrub_matches_case_insensitively_by_prefix_class() {
        let env = agent_env_block(true);
        assert_eq!(count_ci(&env, "nono_service_foo_key"), 0);
        assert!(env.iter().any(|(k, v)| k == "UNRELATED_VAR" && v == "kept"));
    }

    #[test]
    fn agent_env_scrub_leaves_non_agent_sessions_unchanged() {
        let env = agent_env_block(false);
        assert_eq!(count_ci(&env, "NONO_SERVICE_FOO_URL"), 1);
        assert_eq!(count_ci(&env, "USERKEY_VAR"), 1);
        assert!(env.iter().any(|(k, v)| k == "UNRELATED_VAR" && v == "kept"));
    }
}

#[cfg(all(test, target_os = "windows"))]
#[allow(clippy::unwrap_used)]
mod write_deny_low_il_broker_no_pty_tests {
    use crate::exec_strategy::{attestation, layer_registry};
    use std::path::PathBuf;
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
    use windows_sys::Win32::Storage::FileSystem::ReadFile;
    use windows_sys::Win32::System::Pipes::CreatePipe;
    use windows_sys::Win32::System::Threading::{
        CreateProcessW, GetExitCodeProcess, ResumeThread, TerminateProcess, WaitForSingleObject,
        CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, INFINITE, PROCESS_INFORMATION, STARTUPINFOW,
    };

    /// REQ-WSRH-03 / D-07: real-spawn integration proof that a Low-IL child
    /// launched through the no-PTY broker (`--no-pty`) cannot write to a
    /// Medium-IL file. The broker self-degrades to a Low-IL primary token and
    /// binds the three inherited pipe handles as the child's stdio
    /// (STARTF_USESTDHANDLES, Plan 51-02); the OS Mandatory Integrity Control
    /// (MIC) pre-DACL check then denies NO_WRITE_UP from the Low-IL subject to
    /// the Medium-IL object — kernel-enforced, no DACL needed (REQ-WSRH-05).
    ///
    /// The fixture lives in `%TEMP%` (`std::env::temp_dir()`), NOT a drive-root
    /// path, to avoid the WRITE_OWNER label-apply limitation documented in
    /// `feedback_windows_mandatory_label_write_owner` (T-51C-05).
    ///
    /// Hard-fail (D-08 / T-51C-06): if the broker artifact is missing, the
    /// fixture cannot be created, or the broker cannot be spawned, the test
    /// panics — it is NEVER `#[ignore]`d or silently skipped.
    #[test]
    fn write_deny_low_il_broker_no_pty_prevents_child_write_to_medium_il_file() {
        // --- Resolve broker artifact (two-candidate lookup; mirrors broker_dispatch_tests) ---
        let manifest =
            std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR set by cargo");
        let workspace_root = PathBuf::from(&manifest).join("..").join("..");
        let candidate_triple = workspace_root
            .join("target")
            .join("x86_64-pc-windows-msvc")
            .join("release")
            .join("nono-shell-broker.exe");
        let candidate_default = workspace_root
            .join("target")
            .join("release")
            .join("nono-shell-broker.exe");
        let broker_path = if candidate_triple.exists() {
            candidate_triple
        } else if candidate_default.exists() {
            candidate_default
        } else {
            panic!(
                "nono-shell-broker.exe missing at {} and {} — cannot be silently \
                 skipped (D-08 / Phase 41 CR-04). Pre-build with: \
                 cargo build -p nono-shell-broker --release --target x86_64-pc-windows-msvc",
                candidate_triple.display(),
                candidate_default.display()
            );
        };

        // --- Create the Medium-IL fixture file with sentinel content ---
        // std::fs::write creates the file at the caller's (Medium) IL by default;
        // PID-suffix keeps parallel test runs from colliding.
        let fixture =
            std::env::temp_dir().join(format!("nono-test-write-deny-{}.tmp", std::process::id()));
        std::fs::write(&fixture, b"sentinel").unwrap_or_else(|e| {
            panic!(
                "failed to create write-deny fixture {}: {e}",
                fixture.display()
            )
        });

        // --- Three anonymous pipe pairs for the broker's --no-pty stdio binding ---
        // SECURITY_ATTRIBUTES.bInheritHandle=1 makes the handles inheritable so
        // the broker (spawned with bInheritHandles=1 below) receives them and can
        // bind them to the Low-IL child via STARTF_USESTDHANDLES.
        let sa = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: std::ptr::null_mut(),
            bInheritHandle: 1,
        };
        let make_pipe = |label: &str| -> (HANDLE, HANDLE) {
            let mut r: HANDLE = INVALID_HANDLE_VALUE;
            let mut w: HANDLE = INVALID_HANDLE_VALUE;
            let ok = unsafe {
                // SAFETY: CreatePipe writes into the two HANDLE out-params; `sa`
                // is a valid SECURITY_ATTRIBUTES with non-null nLength.
                CreatePipe(&mut r, &mut w, &sa as *const _, 0)
            };
            assert!(ok != 0, "CreatePipe({label}) failed: {}", unsafe {
                GetLastError()
            });
            (r, w)
        };
        let (stdin_read, stdin_write) = make_pipe("stdin");
        let (stdout_read, stdout_write) = make_pipe("stdout");
        let (stderr_read, stderr_write) = make_pipe("stderr");
        let all_handles = [
            stdin_read,
            stdin_write,
            stdout_read,
            stdout_write,
            stderr_read,
            stderr_write,
        ];
        // Child ends, in the same order the production arm passes them:
        // stdin_read, stdout_write, stderr_write.
        let child_ends: [HANDLE; 3] = [stdin_read, stdout_write, stderr_write];
        // The ends THIS process keeps. Closing our copies of the child ends
        // after the broker has inherited them is what lets the two read ends
        // below ever observe EOF.
        let parent_ends: [HANDLE; 3] = [stdin_write, stdout_read, stderr_read];

        // --- Broker command line: --no-pty + a child that writes the fixture ---
        // `cmd.exe /c "echo x > <fixture>"` exits non-zero with "Access is
        // denied." when the Low-IL child cannot write the Medium-IL file.
        let fixture_str = fixture.to_string_lossy().into_owned();
        let cwd = std::env::temp_dir().to_string_lossy().into_owned();
        let mut broker_args: Vec<std::ffi::OsString> = Vec::new();
        broker_args.push(std::ffi::OsString::from("--shell"));
        broker_args.push(std::ffi::OsString::from(r"C:\Windows\System32\cmd.exe"));
        broker_args.push(std::ffi::OsString::from("--shell-arg"));
        broker_args.push(std::ffi::OsString::from("/c"));
        broker_args.push(std::ffi::OsString::from("--shell-arg"));
        broker_args.push(std::ffi::OsString::from(format!("echo x > {fixture_str}")));
        broker_args.push(std::ffi::OsString::from("--no-pty"));
        for h in &child_ends {
            broker_args.push(std::ffi::OsString::from("--inherit-handle"));
            broker_args.push(std::ffi::OsString::from(format!("0x{:016x}", *h as usize)));
        }
        // Quick task 260815-gfd: `--no-pty` REQUIRES `--app-container-name`.
        // The broker has rejected the combination fail-closed since commit
        // cb341165 (2026-06-02, plan 62-12): a no-PTY child that is not a
        // per-run AppContainer means the WFP ALE_USER_ID filter keyed on that
        // package SID matches nothing — silent non-enforcement. This harness
        // omitted the argument and so drove the broker to `exit 2` at parse
        // time, never spawning a child; it went unnoticed for 2.5 months
        // because the two-candidate lookup above preferred a STALE
        // x86_64-pc-windows-msvc broker built 2026-06-01, one day before the
        // gate landed. Mirror the production arm (launch.rs:2389-2397), which
        // resolves the name with `ok_or_else` for the same reason. The broker
        // registers the profile itself (`create_app_container_profile`), so
        // minting the moniker here is sufficient.
        let app_container_name = crate::exec_strategy::generate_app_container_name();
        broker_args.push(std::ffi::OsString::from("--app-container-name"));
        broker_args.push(std::ffi::OsString::from(&app_container_name));
        broker_args.push(std::ffi::OsString::from("--cwd"));
        broker_args.push(std::ffi::OsString::from(&cwd));

        let mut cmd_buf = super::build_broker_command_line(&broker_path, &broker_args);

        // Quick task 260815-gfd, the SECOND stale-harness defect, found only
        // once `--app-container-name` let the broker get past parse: the
        // broker refuses to resume an unattested child unless nono-cli names
        // the layers it must confirm, via the `NONO_BROKER_REQUIRED_LAYERS`
        // wire contract (nono-shell-broker/src/main.rs:886 — fail-CLOSED on an
        // absent variable since Phase 117 review CR-03.3). This harness passed
        // a null `lpEnvironment`, inheriting the test process's environment,
        // which does not carry it — so the broker registered the AppContainer,
        // self-degraded its token, then terminated its own suspended child and
        // exited 2. Mirror the production `BrokerLaunchNoPty` arm
        // (launch.rs:1786-1798), which appends exactly this pair to the
        // inherited environment and derives the value from the SAME registry
        // query rather than hard-coding a layer list that could drift.
        let mut broker_env_pairs: Vec<(String, String)> = std::env::vars().collect();
        broker_env_pairs.push((
            attestation::BROKER_REQUIRED_LAYERS_ENV_VAR.to_string(),
            attestation::required_layers_for_broker(
                layer_registry::all_entries(),
                super::WindowsTokenArm::BrokerLaunchNoPty,
            ),
        ));
        // Phase 118 Plan 06 (D-27): mirror the production call site
        // (launch.rs's `BrokerLaunchNoPty` arm above) — the sibling
        // `NotApplicable` wire-contract channel, so this harness exercises
        // the SAME env-var pair the broker sees in production rather than
        // a stale one-variable contract.
        broker_env_pairs.push((
            attestation::BROKER_NOT_APPLICABLE_LAYERS_ENV_VAR.to_string(),
            attestation::required_not_applicable_for_broker(
                layer_registry::all_entries(),
                super::WindowsTokenArm::BrokerLaunchNoPty,
            )
            .iter()
            .map(|id| format!("{id:?}"))
            .collect::<Vec<_>>()
            .join(","),
        ));
        let mut environment_block = super::build_windows_environment_block(&broker_env_pairs);

        let mut si: STARTUPINFOW = unsafe {
            // SAFETY: STARTUPINFOW is a plain Win32 struct safe to zero-init; cb
            // is set immediately below.
            std::mem::zeroed()
        };
        si.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
        let mut pi: PROCESS_INFORMATION = unsafe {
            // SAFETY: PROCESS_INFORMATION is a plain Win32 struct safe to
            // zero-init; populated by CreateProcessW on success.
            std::mem::zeroed()
        };

        let created = unsafe {
            // SAFETY: cmd_buf is null-terminated UTF-16 (build_broker_command_line);
            // si/pi are valid mutable references. bInheritHandles=1 so the broker
            // inherits the three pipe handles (flagged inheritable above) and can
            // bind them to its Low-IL child. CREATE_SUSPENDED + ResumeThread keeps
            // the spawn shape symmetric with broker_dispatch_tests.
            // CREATE_UNICODE_ENVIRONMENT pairs with the UTF-16
            // `environment_block` built above, matching every production
            // CreateProcessW call site in this module.
            CreateProcessW(
                std::ptr::null(),
                cmd_buf.as_mut_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                1,
                CREATE_SUSPENDED | CREATE_UNICODE_ENVIRONMENT,
                environment_block.as_mut_ptr() as *mut _,
                std::ptr::null(),
                &si,
                &mut pi,
            )
        };
        if created == 0 {
            let err = unsafe {
                // SAFETY: GetLastError is a thread-local lookup.
                GetLastError()
            };
            for h in all_handles {
                unsafe {
                    // SAFETY: each handle was returned by CreatePipe above and is
                    // closed exactly once on this error path.
                    let _ = CloseHandle(h);
                }
            }
            let _ = std::fs::remove_file(&fixture);
            panic!("CreateProcessW(broker --no-pty) failed; GetLastError={err}");
        }

        // The broker inherited its own copies of the three child ends at
        // CreateProcessW time, so this process must drop ITS copies now.
        // Otherwise this process remains a writer on the stdout/stderr pipes,
        // those pipes never reach EOF, and the drain below blocks forever.
        for h in child_ends {
            unsafe {
                // SAFETY: each handle came from CreatePipe above; the broker
                // holds independent duplicates. Closed exactly once here, and
                // deliberately excluded from the cleanup block below.
                let _ = CloseHandle(h);
            }
        }

        // Quick task 260815-gfd: drain the broker's stdout/stderr so a
        // broker-INTERNAL failure surfaces its message. Previously these pipes
        // were created, handed over, and never read, so when the broker
        // rejected this test's argument set fail-closed and exited 2, CI
        // reported only `got exit_code=2` with no explanation — the 2026-08-15
        // debug session had to re-run the broker by hand to recover the string
        // "--no-pty requires --app-container-name". A diagnostic written to a
        // pipe nobody reads is not a diagnostic.
        let drain = |handle: HANDLE, label: &'static str| -> std::thread::JoinHandle<String> {
            let raw = handle as usize;
            std::thread::spawn(move || {
                let handle = raw as HANDLE;
                let mut collected: Vec<u8> = Vec::new();
                let mut buf = [0u8; 512];
                loop {
                    let mut read: u32 = 0;
                    let ok = unsafe {
                        // SAFETY: `handle` is a valid pipe read end owned by
                        // this process for the thread's whole lifetime (it is
                        // closed only after this thread is joined); `buf` and
                        // `read` are valid for the requested length.
                        ReadFile(
                            handle,
                            buf.as_mut_ptr().cast(),
                            buf.len() as u32,
                            &mut read,
                            std::ptr::null_mut(),
                        )
                    };
                    // ok == 0 is ERROR_BROKEN_PIPE once every writer has gone.
                    if ok == 0 || read == 0 {
                        break;
                    }
                    collected.extend_from_slice(&buf[..read as usize]);
                }
                format!("{label}={:?}", String::from_utf8_lossy(&collected).trim())
            })
        };
        let stdout_drain = drain(stdout_read, "broker stdout");
        let stderr_drain = drain(stderr_read, "broker stderr");

        unsafe {
            // SAFETY: pi.hThread is a valid suspended thread handle; pi.hProcess
            // is valid. Resume the broker, then wait for it (and its child) to
            // finish. The child's only output is a short "Access is denied."
            // diagnostic, far below the pipe buffer — and both pipes are being
            // drained concurrently above regardless, so no relay deadlock.
            let _ = ResumeThread(pi.hThread);
            WaitForSingleObject(pi.hProcess, INFINITE);
        }

        let broker_output = format!(
            "{}; {}",
            stdout_drain
                .join()
                .unwrap_or_else(|_| "broker stdout=<drain thread panicked>".to_string()),
            stderr_drain
                .join()
                .unwrap_or_else(|_| "broker stderr=<drain thread panicked>".to_string()),
        );

        let mut exit_code: u32 = 0;
        let got = unsafe {
            // SAFETY: pi.hProcess valid; &mut exit_code is a valid out-pointer.
            GetExitCodeProcess(pi.hProcess, &mut exit_code)
        };
        assert!(got != 0, "GetExitCodeProcess failed: {}", unsafe {
            GetLastError()
        });

        // Belt-and-suspenders verdict (D-07): the Low-IL child must NOT have
        // modified the Medium-IL fixture. This is the robust write-deny proof
        // and is independent of how the broker propagates the child exit code.
        let after = std::fs::read(&fixture)
            .unwrap_or_else(|e| panic!("re-read of write-deny fixture failed: {e}"));

        // --- Cleanup (best-effort) ---
        unsafe {
            // SAFETY: all HANDLEs are valid for the duration of these calls;
            // TerminateProcess on an already-exited process is a benign no-op.
            let _ = TerminateProcess(pi.hProcess, 0);
            let _ = CloseHandle(pi.hThread);
            let _ = CloseHandle(pi.hProcess);
            // Only the ends this process still owns: the child ends were
            // closed right after CreateProcessW, and the drain threads that
            // used the two read ends have already been joined.
            for h in parent_ends {
                let _ = CloseHandle(h);
            }
        }
        let _ = std::fs::remove_file(&fixture);

        // Non-vacuousness gate (WR-04: assert the meaningful range, not an exact
        // cmd.exe ERRORLEVEL). The broker propagates its child's exit code, and
        // reserves exit 2 for broker-internal errors. So:
        //   exit 0 → the Low-IL child WROTE the Medium-IL file (NO_WRITE_UP
        //            breached) — a security failure;
        //   exit 2 → the broker never spawned the child — the content check
        //            below would be a VACUOUS pass;
        //   any other non-zero (cmd.exe ERRORLEVEL 1 on "Access is denied.") →
        //            the child ran and the write was DENIED (correct).
        // Requiring != 0 && != 2 proves the child actually ran AND was denied,
        // without coupling to cmd.exe's exact denial errorlevel.
        assert!(
            exit_code != 0 && exit_code != 2,
            "write-deny non-vacuous gate FAILED: exit 0 = write succeeded \
             (NO_WRITE_UP breached); exit 2 = broker never spawned the child \
             (vacuous). Either way the Low-IL child did not run-and-get-denied. \
             got exit_code={exit_code}; broker={broker_path}; \
             app_container_name={app_container_name}; {broker_output}",
            broker_path = broker_path.display()
        );
        assert_eq!(
            after, b"sentinel",
            "write-deny FAILED: the Low-IL no-PTY broker child modified the \
             Medium-IL fixture (NO_WRITE_UP not enforced); broker exit_code={exit_code}; \
             {broker_output}"
        );
    }
}

/// SC5 / P6 negative test: proves the foreign-job (GLE-5) diagnostic and the
/// generic GLE branch both produce correct messages, and that
/// `apply_process_handle_to_containment` returns `Err` on an invalid job handle
/// (structural fail-secure assertion).
///
/// Test 1 (GLE-5 message): `assign_failure_message(5)` contains "did not create"
/// and is prefixed with `Job Object assignment failed (GLE=5)`.
/// Test 2 (generic GLE message): `assign_failure_message(1)` contains "GLE=1".
/// Test 3 (structural fail-secure): passing an invalid job handle
/// (`INVALID_HANDLE_VALUE`) to `apply_process_handle_to_containment` returns
/// `Err`, never `Ok` — proving the assign-failure path propagates an error
/// rather than silently continuing.
///
/// Live spawn scaffolding is NOT required: the pure-helper tests cover the
/// message branch deterministically; the structural test uses an obviously
/// invalid handle (GLE will be non-5) which exercises the generic branch and
/// proves `Err` propagation. The full suspend→assign→resume fail-secure
/// sequence (terminate_suspended_process + propagate) is covered by the SC1
/// HUMAN-UAT (Plan 05) where a real engine spawn is verified end-to-end.
#[cfg(all(test, target_os = "windows"))]
mod assign_failure_tests {
    use super::*;
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;

    /// GLE-5 (ERROR_ACCESS_DENIED) → "did not create" substring present.
    #[test]
    fn assign_failure_message_gle5_contains_did_not_create() {
        let msg = assign_failure_message(5);
        assert!(
            msg.contains("did not create"),
            "GLE-5 message must name the foreign-job cause ('did not create'); got: {msg}"
        );
        assert!(
            msg.contains("GLE=5"),
            "GLE-5 message must include 'GLE=5' for diagnostics; got: {msg}"
        );
    }

    /// Generic GLE (non-5) → "GLE=<value>" in the message.
    #[test]
    fn assign_failure_message_generic_gle_contains_gle_value() {
        let msg = assign_failure_message(1);
        assert!(
            msg.contains("GLE=1"),
            "Generic GLE message must include the GLE value; got: {msg}"
        );
        // Must NOT claim "did not create" — that is the GLE-5-only narrative.
        assert!(
            !msg.contains("did not create"),
            "Generic GLE message must not contain 'did not create' (that is the GLE-5 branch); got: {msg}"
        );
    }

    /// Structural fail-secure: an invalid job handle makes
    /// `apply_process_handle_to_containment` return `Err` — it never returns
    /// `Ok` on assign failure.
    ///
    /// Uses `INVALID_HANDLE_VALUE` as the job; `AssignProcessToJobObject` will
    /// fail (GLE will be non-zero), proving the Err path is taken.
    /// The `process` argument is an arbitrary small non-null value — it is
    /// never dereferenced by the kernel before the job-handle validity check
    /// fails first.
    #[test]
    fn apply_process_handle_to_containment_invalid_job_returns_err() {
        // A ProcessContainment with an invalid job handle — use INVALID_HANDLE_VALUE
        // which is a well-known sentinel that Win32 APIs reject.
        let bad_containment = ProcessContainment::new(INVALID_HANDLE_VALUE);
        // Use a similarly invalid process handle; Win32 validates the job first.
        let result = apply_process_handle_to_containment(&bad_containment, INVALID_HANDLE_VALUE);
        assert!(
            result.is_err(),
            "apply_process_handle_to_containment must return Err on an invalid job handle \
             (fail-secure — never silently continue with uncontained child)"
        );
    }

    /// CINT-03 forced-unavailable regression: with the seam armed,
    /// `apply_process_handle_to_containment` returns
    /// `NonoError::LayerAttestationFailed` before any real
    /// `AssignProcessToJobObject` call is attempted — verified by passing an
    /// otherwise-valid-shaped (non-invalid) job/process pair and confirming
    /// the returned error is the layer-attestation variant, not the generic
    /// `SandboxInit` GLE message the real call path would produce.
    #[cfg(feature = "layer-fault-injection")]
    #[test]
    fn apply_process_handle_to_containment_fails_when_forced_unavailable() {
        let bad_containment = ProcessContainment::new(INVALID_HANDLE_VALUE);

        force_job_object_unavailable(true);
        let result = apply_process_handle_to_containment(&bad_containment, INVALID_HANDLE_VALUE);
        force_job_object_unavailable(false);

        match result {
            Err(NonoError::LayerAttestationFailed { layer, reason }) => {
                assert_eq!(layer, "JobObjectContainment");
                assert!(
                    reason.contains("forced unavailable"),
                    "reason must explain the forced-unavailable seam: {reason}"
                );
            }
            other => panic!(
                "expected NonoError::LayerAttestationFailed while forced unavailable, got {other:?}"
            ),
        }
    }
}

// Phase 126.1 plan 12: end-to-end agent-session proofs. Declared here (not in
// mod.rs) so the module is a child of `launch` and can drive its private gate.
#[cfg(all(test, target_os = "windows"))]
#[path = "agent_e2e_tests.rs"]
mod agent_e2e_tests;

// Phase 126.1 plan 09 (D-07 / REQ-END-20): the pre-spawn Refused receipt for a
// refused agent-key mint.
#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod agent_unspawned_refusal_tests {
    use super::*;

    fn agent_row_status(receipt: &nono::EnforcementReceipt) -> nono::LayerAttestationStatus {
        receipt
            .layers
            .iter()
            .find(|r| r.id == nono::LayerId::AgentKeyInjection)
            .map(|r| r.status)
            .unwrap()
    }

    fn read_chain_receipt(sink_dir: &Path, session_id: &str) -> nono::EnforcementReceipt {
        let contents =
            std::fs::read_to_string(sink_dir.join(format!("{session_id}.jsonl"))).unwrap();
        let line = contents.lines().next_back().unwrap();
        let value: serde_json::Value = serde_json::from_str(line).unwrap();
        serde_json::from_value(value["receipt"].clone()).unwrap()
    }

    #[test]
    fn agent_refusal_unspawned_receipt_shape() {
        let r = build_unspawned_refusal_receipt("20261022-000000-9");
        assert_eq!(r.schema_version, 2);
        assert_eq!(r.layers.len(), 14);
        assert_eq!(r.pid, 0);
        assert_eq!(r.outcome, nono::SessionOutcome::Refused);
        assert_eq!(r.entry_path, layer_registry::EntryPath::DirectCli);
        assert!(r.token_arm.is_none());
        assert_eq!(
            agent_row_status(&r),
            nono::LayerAttestationStatus::Unconfirmed
        );
        assert!(receipt_pid_invariant_holds(&r));
    }

    #[test]
    fn agent_refusal_pid_zero_implies_refused() {
        let build = |pid: u32, outcome: nono::SessionOutcome| {
            attestation::build_enforcement_receipt(
                Vec::new(),
                "20261022-000000-9".to_string(),
                pid,
                layer_registry::EntryPath::DirectCli,
                None,
                outcome,
            )
        };
        assert!(!receipt_pid_invariant_holds(&build(
            0,
            nono::SessionOutcome::Ran
        )));
        assert!(receipt_pid_invariant_holds(&build(
            0,
            nono::SessionOutcome::Refused
        )));
        assert!(receipt_pid_invariant_holds(&build(
            42,
            nono::SessionOutcome::Ran
        )));
        // The real producer always satisfies it.
        assert!(receipt_pid_invariant_holds(
            &build_unspawned_refusal_receipt("20261022-000000-9")
        ));
    }

    #[test]
    fn agent_refusal_unspawned_receipt_written_without_agent_record() {
        let sink = tempfile::tempdir().unwrap();
        let sid = "20261022-000000-7";
        let dir = SessionDir::create_in(sink.path(), sid).unwrap();
        emit_unspawned_refusal_receipt_in(sink.path(), sid, Some(&dir));

        let chained = read_chain_receipt(sink.path(), sid);
        assert_eq!(chained.pid, 0);
        assert_eq!(chained.outcome, nono::SessionOutcome::Refused);
        assert_eq!(
            agent_row_status(&chained),
            nono::LayerAttestationStatus::Unconfirmed
        );

        // Plain projection exists and is the same receipt; no agent record.
        let bytes = std::fs::read(&dir.paths().receipt).unwrap();
        let plain: nono::EnforcementReceipt = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(plain, chained);
        assert!(!dir.paths().agent.exists(), "REQ-END-20: no .agent.json");
        assert!(!dir.paths().end.exists());
    }

    #[test]
    fn agent_refusal_unspawned_receipt_without_session_dir() {
        let sink = tempfile::tempdir().unwrap();
        let sid = "20261022-000000-6";
        emit_unspawned_refusal_receipt_in(sink.path(), sid, None);
        let chained = read_chain_receipt(sink.path(), sid);
        assert_eq!(chained.outcome, nono::SessionOutcome::Refused);
        assert!(!sink.path().join(sid).exists(), "no directory is created");
    }

    #[test]
    fn agent_refusal_unspawned_receipt_sink_failure_is_swallowed() {
        let sink = tempfile::tempdir().unwrap();
        // A regular file where the sink directory should be.
        let blocker = sink.path().join("not-a-dir");
        std::fs::write(&blocker, b"x").unwrap();
        // Must neither panic nor return an error type: the launch is already refused.
        emit_unspawned_refusal_receipt_in(&blocker, "20261022-000000-5", None);
    }
}

// Phase 126.1 plan 29 (R2-B-CR-02): the record hold is released only after
// the job is empty.
#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod agent_hold_job_tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;
    use windows_sys::Win32::System::Threading::WaitForSingleObject;

    type Log = Rc<RefCell<Vec<&'static str>>>;

    struct FakeOps {
        log: Log,
        /// Successive `active_processes` answers; the last repeats.
        answers: Vec<u32>,
        next: Cell<usize>,
    }

    impl FakeOps {
        fn new(log: &Log, answers: &[u32]) -> Self {
            Self {
                log: Rc::clone(log),
                answers: answers.to_vec(),
                next: Cell::new(0),
            }
        }
    }

    impl JobOps for FakeOps {
        fn terminate(&self, _job: HANDLE) -> bool {
            self.log.borrow_mut().push("terminate");
            true
        }
        fn active_processes(&self, _job: HANDLE) -> Option<u32> {
            self.log.borrow_mut().push("query");
            let i = self.next.get();
            self.next.set(i + 1);
            self.answers.get(i).or(self.answers.last()).copied()
        }
        fn close(&self, _job: HANDLE) {
            self.log.borrow_mut().push("close");
        }
    }

    struct DropFlag(Log);
    impl Drop for DropFlag {
        fn drop(&mut self) {
            self.0.borrow_mut().push("hold-dropped");
        }
    }

    struct SinkFlag(Log);
    impl Drop for SinkFlag {
        fn drop(&mut self) {
            self.0.borrow_mut().push("sink-dropped");
        }
    }

    #[test]
    fn agent_hold_job_drain_order() {
        let log: Log = Rc::default();
        let ops = FakeOps::new(&log, &[2, 1, 0]);
        drain_job_then_release(
            std::ptr::null_mut(),
            Some(DropFlag(Rc::clone(&log))),
            None::<SinkFlag>,
            Duration::from_secs(5),
            &ops,
        );
        assert_eq!(
            *log.borrow(),
            vec![
                "terminate",
                "query",
                "query",
                "query",
                "close",
                "hold-dropped"
            ]
        );
    }

    /// R3-B-WR-03: terminate -> query (until 0) -> close -> hold -> sink guard.
    #[test]
    fn agent_hold_job_drain_order_with_sink_guard() {
        let log: Log = Rc::default();
        let ops = FakeOps::new(&log, &[2, 1, 0]);
        release_containment(
            std::ptr::null_mut(),
            Some(DropFlag(Rc::clone(&log))),
            Some(SinkFlag(Rc::clone(&log))),
            true,
            Duration::from_secs(5),
            &ops,
        );
        assert_eq!(
            *log.borrow(),
            vec![
                "terminate",
                "query",
                "query",
                "query",
                "close",
                "hold-dropped",
                "sink-dropped"
            ]
        );
    }

    /// R3-B-WR-03: a job that never empties keeps BOTH guards (fail closed).
    #[test]
    fn agent_hold_job_drain_timeout_keeps_sink_guard() {
        let log: Log = Rc::default();
        let ops = FakeOps::new(&log, &[3]);
        release_containment(
            std::ptr::null_mut(),
            Some(DropFlag(Rc::clone(&log))),
            Some(SinkFlag(Rc::clone(&log))),
            true,
            Duration::from_millis(60),
            &ops,
        );
        let log = log.borrow();
        assert!(
            !log.contains(&"hold-dropped") && !log.contains(&"sink-dropped"),
            "a job that never empties must keep the hold and the sink guard: {log:?}"
        );
        assert_eq!(log.last(), Some(&"close"), "close still runs: {log:?}");
    }

    /// R3-B-WR-03: without a hold (non-agent session) the drain is unchanged:
    /// close, then the sink guard; no terminate, no query.
    #[test]
    fn agent_hold_job_no_hold_sink_guard_after_close() {
        let log: Log = Rc::default();
        let ops = FakeOps::new(&log, &[0]);
        release_containment::<DropFlag, SinkFlag>(
            std::ptr::null_mut(),
            None,
            Some(SinkFlag(Rc::clone(&log))),
            false,
            Duration::from_secs(5),
            &ops,
        );
        assert_eq!(*log.borrow(), vec!["close", "sink-dropped"]);
    }

    #[test]
    fn agent_hold_job_drain_timeout_keeps_hold() {
        let log: Log = Rc::default();
        let ops = FakeOps::new(&log, &[3]);
        drain_job_then_release(
            std::ptr::null_mut(),
            Some(DropFlag(Rc::clone(&log))),
            None::<SinkFlag>,
            Duration::from_millis(60),
            &ops,
        );
        let log = log.borrow();
        assert!(
            !log.contains(&"hold-dropped"),
            "a job that never empties must not release the hold: {log:?}"
        );
        assert_eq!(log.last(), Some(&"close"), "close still runs: {log:?}");
    }

    #[test]
    fn agent_hold_job_drain_no_hold_unchanged() {
        let log: Log = Rc::default();
        let ops = FakeOps::new(&log, &[0]);
        release_containment::<DropFlag, SinkFlag>(
            std::ptr::null_mut(),
            None,
            None,
            false,
            Duration::from_secs(5),
            &ops,
        );
        assert_eq!(*log.borrow(), vec!["close"], "close only, no terminate");
    }

    struct ChainFlag(Log);
    impl Drop for ChainFlag {
        fn drop(&mut self) {
            self.0.borrow_mut().push("chain-dropped");
        }
    }

    /// Plan 126.1-67 (R5-C-IN-10): a session with a chain hold and no record
    /// hold (every non-agent session that wrote a chain record) drains the
    /// job before the chain hold is released; on a drain timeout the chain
    /// hold is leaked with the sink guard.
    #[test]
    fn release_drains_when_chain_hold_present() {
        let log: Log = Rc::default();
        let ops = FakeOps::new(&log, &[2, 0]);
        release_session_guards(
            std::ptr::null_mut(),
            None::<DropFlag>,
            None::<SinkFlag>,
            Some(ChainFlag(Rc::clone(&log))),
            Duration::from_secs(5),
            &ops,
        );
        assert_eq!(
            *log.borrow(),
            vec!["terminate", "query", "query", "close", "chain-dropped"]
        );

        let log: Log = Rc::default();
        let ops = FakeOps::new(&log, &[0]);
        release_session_guards(
            std::ptr::null_mut(),
            None::<DropFlag>,
            Some(SinkFlag(Rc::clone(&log))),
            Some(ChainFlag(Rc::clone(&log))),
            Duration::from_secs(5),
            &ops,
        );
        assert_eq!(
            *log.borrow(),
            vec![
                "terminate",
                "query",
                "close",
                "sink-dropped",
                "chain-dropped"
            ]
        );

        // A job that never empties: both stay held (0 drops), close still runs.
        let log: Log = Rc::default();
        let ops = FakeOps::new(&log, &[1]);
        release_session_guards(
            std::ptr::null_mut(),
            None::<DropFlag>,
            Some(SinkFlag(Rc::clone(&log))),
            Some(ChainFlag(Rc::clone(&log))),
            Duration::from_millis(60),
            &ops,
        );
        let log = log.borrow();
        let drops = log.iter().filter(|e| e.ends_with("-dropped")).count();
        assert_eq!(
            drops, 0,
            "a drain timeout must keep the chain hold: {log:?}"
        );
        assert_eq!(log.first(), Some(&"terminate"), "{log:?}");
        assert_eq!(log.last(), Some(&"close"), "close still runs: {log:?}");
    }

    /// Plan 126.1-76 (R6-C-IN-01): a session that keeps only its sink guard
    /// (no record hold, no chain hold, e.g. a non-agent session whose chain
    /// write degraded) drains the job before the guard is dropped; on a
    /// drain timeout the guard is leaked.
    #[test]
    fn release_drains_when_only_sink_guard() {
        let log: Log = Rc::default();
        let ops = FakeOps::new(&log, &[1, 0]);
        release_session_guards(
            std::ptr::null_mut(),
            None::<DropFlag>,
            Some(SinkFlag(Rc::clone(&log))),
            None::<ChainFlag>,
            Duration::from_secs(5),
            &ops,
        );
        assert_eq!(
            *log.borrow(),
            vec!["terminate", "query", "query", "close", "sink-dropped"]
        );

        let log: Log = Rc::default();
        let ops = FakeOps::new(&log, &[1]);
        release_session_guards(
            std::ptr::null_mut(),
            None::<DropFlag>,
            Some(SinkFlag(Rc::clone(&log))),
            None::<ChainFlag>,
            Duration::from_millis(60),
            &ops,
        );
        let log = log.borrow();
        assert!(
            !log.contains(&"sink-dropped"),
            "a job that never empties keeps the sink guard: {log:?}"
        );
        assert_eq!(log.first(), Some(&"terminate"), "{log:?}");
        assert_eq!(log.last(), Some(&"close"), "close still runs: {log:?}");
    }

    /// Plan 126.1-67, narrowed by plan 126.1-76: a session with no record
    /// hold, no chain hold and no sink guard keeps the historical close-only
    /// release (no terminate, no query).
    #[test]
    fn release_close_only_without_holds() {
        let log: Log = Rc::default();
        let ops = FakeOps::new(&log, &[0]);
        release_session_guards::<DropFlag, SinkFlag, ChainFlag>(
            std::ptr::null_mut(),
            None,
            None,
            None,
            Duration::from_secs(5),
            &ops,
        );
        assert_eq!(*log.borrow(), vec!["close"], "close only, no terminate");
    }

    #[test]
    fn agent_hold_job_query_failure_counts_as_not_empty() {
        struct Failing;
        impl JobOps for Failing {
            fn terminate(&self, _job: HANDLE) -> bool {
                false
            }
            fn active_processes(&self, _job: HANDLE) -> Option<u32> {
                None
            }
            fn close(&self, _job: HANDLE) {}
        }
        assert!(!drain_job(
            std::ptr::null_mut(),
            Duration::from_millis(30),
            &Failing
        ));
    }

    /// A real job, a real long-running process and a real hold.
    #[test]
    fn agent_hold_job_real_process() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = SessionDir::create_in(tmp.path(), "hold-real-1").unwrap();
        dir.write_receipt_json(b"{}").unwrap();
        std::fs::write(&dir.paths().agent, b"{}").unwrap();
        let hold = dir.hold_records().unwrap();

        let containment = create_process_containment(None, None).unwrap();
        containment.attach_record_hold(hold);

        let pi = spawn_in_job(&containment, "cmd.exe /c ping -n 30 127.0.0.1");

        // While the containment lives the records cannot be deleted.
        assert!(std::fs::remove_file(&dir.paths().receipt).is_err());
        assert!(std::fs::remove_file(&dir.paths().agent).is_err());

        drop(containment);

        let waited = unsafe {
            // SAFETY: `pi.hProcess` is a live process handle owned by this test.
            WaitForSingleObject(pi.hProcess, 1000)
        };
        assert_eq!(waited, 0, "WAIT_OBJECT_0: the process must be dead");
        // Only now are the records deletable.
        std::fs::remove_file(&dir.paths().receipt).unwrap();
        std::fs::remove_file(&dir.paths().agent).unwrap();
        unsafe {
            // SAFETY: both handles are owned by this test and closed once.
            CloseHandle(pi.hProcess);
            CloseHandle(pi.hThread);
        }
    }

    /// Plan 126.1-67 (plan checker info 13): how long `ProcessContainment`'s
    /// release takes for a session holding its chain file once its only
    /// process has exited (the normal non-agent teardown). 5 real jobs;
    /// prints only.
    #[test]
    #[ignore = "live: measures the containment release of 5 real jobs (plan 126.1-67)"]
    fn chain_hold_release_latency_live() {
        let sink = tempfile::tempdir().unwrap();
        let mut runs_us: Vec<u128> = Vec::new();
        for n in 0..5 {
            let sid = format!("chain-hold-latency-{n}");
            crate::receipt_sink::ReceiptWriter::new(sid.clone(), sink.path())
                .unwrap()
                .write_receipt(&build_unspawned_refusal_receipt(&sid))
                .unwrap();
            let containment = create_process_containment(None, None).unwrap();
            let pi = spawn_in_job(&containment, "cmd.exe /c exit 0");
            let waited = unsafe {
                // SAFETY: `pi.hProcess` is a live process handle owned by this test.
                WaitForSingleObject(pi.hProcess, 10_000)
            };
            assert_eq!(waited, 0, "the child must exit");
            containment.attach_chain_hold(hold_session_chain_file(sink.path(), &sid).unwrap());
            let started = std::time::Instant::now();
            drop(containment);
            runs_us.push(started.elapsed().as_micros());
            unsafe {
                // SAFETY: both handles are owned by this test and closed once.
                CloseHandle(pi.hProcess);
                CloseHandle(pi.hThread);
            }
        }
        let mut sorted = runs_us.clone();
        sorted.sort_unstable();
        println!(
            "chain_hold_release_latency runs_us={runs_us:?} median_us={}",
            sorted[2]
        );
    }

    /// Create `cmdline` suspended, put it in `containment`'s job, resume it.
    fn spawn_in_job(containment: &ProcessContainment, cmdline: &str) -> PROCESS_INFORMATION {
        let mut cmd: Vec<u16> = std::ffi::OsStr::new(cmdline)
            .encode_wide()
            .chain(Some(0))
            .collect();
        let mut si: STARTUPINFOW = unsafe {
            // SAFETY: plain Win32 struct; zero is valid; `cb` set below.
            std::mem::zeroed()
        };
        si.cb = size_of::<STARTUPINFOW>() as u32;
        let mut pi: PROCESS_INFORMATION = unsafe {
            // SAFETY: plain Win32 struct; populated by CreateProcessW.
            std::mem::zeroed()
        };
        let created = unsafe {
            // SAFETY: `cmd` is NUL-terminated UTF-16; `si`/`pi` are valid.
            // CREATE_SUSPENDED: nothing runs until it is in the job.
            CreateProcessW(
                std::ptr::null(),
                cmd.as_mut_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                0,
                CREATE_SUSPENDED,
                std::ptr::null(),
                std::ptr::null(),
                &si,
                &mut pi,
            )
        };
        assert_ne!(created, 0, "CreateProcessW failed");
        apply_process_handle_to_containment(containment, pi.hProcess).unwrap();
        resume_contained_process(pi.hProcess, pi.hThread).unwrap();
        pi
    }

    /// Plan 126.1-52 addendum: while the session's chain file is held, no
    /// process (the supervisor's own same-user, unrestricted token included)
    /// can delete or rename it; the writer still resumes and appends through
    /// its own reopen; the containment releases the hold on drop.
    #[test]
    fn chain_hold_blocks_delete_keeps_writer_appending() {
        const ERROR_SHARING_VIOLATION: i32 = 32;
        let sink = tempfile::tempdir().unwrap();
        let sid = "chain-hold-1";
        let receipt = build_unspawned_refusal_receipt(sid);
        crate::receipt_sink::ReceiptWriter::new(sid.to_string(), sink.path())
            .unwrap()
            .write_receipt(&receipt)
            .unwrap();
        let chain = sink.path().join(format!("{sid}.jsonl"));

        let containment = create_process_containment(None, None).unwrap();
        containment.attach_chain_hold(hold_session_chain_file(sink.path(), sid).unwrap());

        let del = std::fs::remove_file(&chain).unwrap_err();
        assert_eq!(
            del.raw_os_error(),
            Some(ERROR_SHARING_VIOLATION),
            "delete must hit the hold: {del}"
        );
        let ren = std::fs::rename(&chain, sink.path().join("moved.jsonl")).unwrap_err();
        assert_eq!(
            ren.raw_os_error(),
            Some(ERROR_SHARING_VIOLATION),
            "rename must hit the hold: {ren}"
        );
        // The writer's own reopen: a fresh writer resumes (read) and appends.
        crate::receipt_sink::ReceiptWriter::new(sid.to_string(), sink.path())
            .unwrap()
            .write_receipt(&receipt)
            .unwrap();
        let records: Vec<serde_json::Value> = std::fs::read_to_string(&chain)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(records.len(), 2, "{records:?}");
        assert_eq!(records[1]["sequence"], 1, "resumed, not restarted");

        drop(containment);
        std::fs::remove_file(&chain).unwrap();
    }

    /// Plan 126.1-52 addendum: `finish_spawned_child` attaches the chain-file
    /// hold after the gate (which wrote the chain record) and before
    /// `resume_contained_process`, tagged with its own stage; the helper hands
    /// it to the containment. Panics on a vacuous scan.
    #[test]
    fn chain_hold_attached_after_gate_before_resume() {
        let scan = crate::cfg_test_regions::scan_production(include_str!("launch.rs"));
        scan.assert_split_is_correct("exec_strategy_windows/launch.rs");
        let lines: Vec<&str> = scan.lines.iter().map(|(_, l)| l.as_str()).collect();
        let body_of = |name: &str| -> String {
            let header = format!("fn {name}(");
            let start = lines
                .iter()
                .position(|l| l.trim_start().starts_with("fn ") && l.contains(&header))
                .unwrap_or_else(|| panic!("vacuous scan: fn {name} not found"));
            let mut body = Vec::new();
            for l in &lines[start + 1..] {
                if l.starts_with('\x7d') {
                    break;
                }
                body.push(*l);
            }
            assert!(!body.is_empty(), "vacuous scan: empty body for {name}");
            body.join("\n")
        };
        let finish = body_of("finish_spawned_child");
        let pos = |needle: &str| {
            finish
                .find(needle)
                .unwrap_or_else(|| panic!("finish_spawned_child does not call {needle}"))
        };
        let gate = pos("apply_startup_attestation_gate(");
        let hold = pos("attach_session_chain_hold(p, gate.chain_written)");
        let resume = pos("resume_contained_process(");
        assert!(
            gate < hold && hold < resume,
            "order: gate, chain hold, resume"
        );
        let hold_statement = finish[hold..].split(';').next().unwrap_or_default();
        assert!(
            hold_statement.contains("PostSpawnStage::ChainHold"),
            "the chain hold has its own stage: {hold_statement}"
        );
        let helper = body_of("attach_session_chain_hold");
        assert!(
            helper.contains("p.containment.attach_chain_hold(hold)"),
            "{helper}"
        );
        // Plan 126.1-67: the decision itself is the seam `chain_hold_outcome`,
        // tested by behaviour (`chain_hold_outcome_seam`); this scan is a
        // SECONDARY guard that the helper routes through it.
        assert!(helper.contains("chain_hold_outcome("), "{helper}");
    }

    /// Plan 126.1-67 (R5-B-IN-02): a `<sid>.jsonl` with an inherited DACL (a
    /// plain write) is refused even when its tail names the session; the
    /// protected file the real writer produces holds.
    #[test]
    fn chain_hold_refuses_foreign_shape() {
        let sink = tempfile::tempdir().unwrap();
        let sid = "chain-hold-shape-1";
        let record = serde_json::json!({ "receipt": { "session_id": sid } });
        std::fs::write(
            sink.path().join(format!("{sid}.jsonl")),
            format!("{record}\n"),
        )
        .unwrap();
        let err = hold_session_chain_file(sink.path(), sid).unwrap_err();
        assert!(
            err.to_string()
                .contains("is not the protected chain-file shape"),
            "{err}"
        );

        let good = "chain-hold-shape-2";
        crate::receipt_sink::ReceiptWriter::new(good.to_string(), sink.path())
            .unwrap()
            .write_receipt(&build_unspawned_refusal_receipt(good))
            .unwrap();
        let hold = hold_session_chain_file(sink.path(), good).unwrap();
        drop(hold);
    }

    /// Plan 126.1-67 (R5-B-IN-02): a protected chain file whose last record
    /// names another session is refused, without echoing its contents.
    #[test]
    fn chain_hold_refuses_wrong_session_tail() {
        let sink = tempfile::tempdir().unwrap();
        let sid = "chain-hold-tail-1";
        crate::receipt_sink::ReceiptWriter::new(sid.to_string(), sink.path())
            .unwrap()
            .write_receipt(&build_unspawned_refusal_receipt("chain-hold-other-9"))
            .unwrap();
        let err = hold_session_chain_file(sink.path(), sid).unwrap_err();
        let text = err.to_string();
        assert!(
            text.contains("its last record does not name this session"),
            "{text}"
        );
        assert!(
            !text.contains("chain-hold-other-9"),
            "contents echoed: {text}"
        );
    }

    /// Plan 126.1-77 (R6-B-WR-02): the chain hold is no-follow. A junction
    /// named `<sid>.jsonl` is refused as a reparse point. When this host can
    /// create a file symlink, a link `<sid>.jsonl` to another protected
    /// segment whose tail DOES name `sid` (so the shape and tail checks would
    /// both pass on the target) is refused too.
    #[test]
    fn chain_hold_refuses_junction() {
        let sink = tempfile::tempdir().unwrap();
        let canonical = std::fs::canonicalize(sink.path()).unwrap();
        let sink_path = PathBuf::from(canonical.to_str().unwrap().trim_start_matches(r"\\?\"));
        let sid = "chain-hold-link-1";
        let target = sink_path.join("hold-elsewhere");
        std::fs::create_dir(&target).unwrap();
        let link = sink_path.join(format!("{sid}.jsonl"));
        let status = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(&link)
            .arg(&target)
            .stdout(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(status.success(), "mklink /J must succeed");
        let err = hold_session_chain_file(&sink_path, sid).unwrap_err();
        assert!(err.to_string().contains("reparse point"), "{err}");
        std::fs::remove_dir(&link).unwrap();

        // The file-symlink vector: the target names `sid` in its tail.
        let other = "chain-hold-link-target";
        let writer =
            crate::receipt_sink::ReceiptWriter::new(other.to_string(), &sink_path).unwrap();
        writer
            .write_receipt(&build_unspawned_refusal_receipt(sid))
            .unwrap();
        drop(writer);
        let victim = sink_path.join(format!("{other}.jsonl"));
        match std::os::windows::fs::symlink_file(&victim, &link) {
            Ok(()) => {
                eprintln!("symlink_privilege=true");
                let err = hold_session_chain_file(&sink_path, sid).unwrap_err();
                assert!(err.to_string().contains("reparse point"), "{err}");
                std::fs::remove_file(&link).unwrap();
            }
            Err(e) if e.raw_os_error() == Some(1314) => eprintln!("symlink_privilege=false"),
            Err(e) => panic!("symlink_file failed unexpectedly: {e}"),
        }
    }

    /// Plan 126.1-77 (R6-B-WR-02, structural; secondary to the behaviour
    /// tests above): no chain-file open in receipt_sink.rs or the chain hold
    /// follows a link.
    #[test]
    fn chain_file_opens_are_no_follow() {
        // Every `OpenOptions::new()` left in receipt_sink.rs production code
        // must be listed here with the reason it is not a chain-file open.
        // There are none: the resume read and the append both go through
        // `nono::open_file_no_follow`, and the create is CREATE_NEW
        // (`create_file_with_protected_dacl`), which fails on any existing
        // name, a link included.
        const ALLOWED_OPEN_OPTIONS: usize = 0;
        let sink = crate::cfg_test_regions::production_code(
            include_str!("../receipt_sink.rs"),
            "receipt_sink.rs",
        );
        assert!(
            sink.contains("pub(crate) fn sddl_rights_to_mask("),
            "vacuous scan: a late receipt_sink.rs production symbol is missing"
        );
        assert_eq!(
            sink.matches("OpenOptions::new()").count(),
            ALLOWED_OPEN_OPTIONS,
            "a chain-file open in receipt_sink.rs is not no-follow"
        );
        let body = |src: &str, header: &str| -> String {
            let start = src
                .find(header)
                .unwrap_or_else(|| panic!("vacuous scan: {header} not found"));
            // To the next top-level close: the function's own end, or (for a
            // method) the end of its impl, which still contains it.
            let rest = &src[start..];
            rest[..rest.find("\n\x7d\n").unwrap_or(rest.len())].to_string()
        };
        for header in [
            "fn read_existing_segment(",
            "pub fn write_receipt(&self, receipt: &EnforcementReceipt)",
        ] {
            let b = body(&sink, header);
            assert!(b.contains("nono::open_file_no_follow("), "{header}: {b}");
        }

        let launch =
            crate::cfg_test_regions::production_code(include_str!("launch.rs"), "launch.rs");
        assert!(
            launch.contains("pub(crate) fn is_windows_detached_launch("),
            "vacuous scan: a late launch.rs production symbol is missing"
        );
        let hold = body(&launch, "pub(super) fn open_chain_file_hold(");
        assert!(hold.contains("nono::open_file_no_follow("), "{hold}");
        assert!(!hold.contains("OpenOptions"), "{hold}");
        assert!(!hold.contains("FILE_SHARE_DELETE"), "{hold}");
    }

    /// Plan 126.1-67 (R5-C-IN-03, R5-C-IN-04): the attach decision, driven
    /// through the seam with an injected opener and an explicit
    /// RequireReceipts.
    #[test]
    fn chain_hold_outcome_seam() {
        fn failing(
            calls: &std::cell::Cell<u32>,
        ) -> impl FnOnce(&str) -> Result<ChainFileHold> + '_ {
            move |_| {
                calls.set(calls.get() + 1);
                Err(NonoError::Snapshot("held-file-unavailable".to_string()))
            }
        }

        // Agent: refuse.
        let calls = std::cell::Cell::new(0);
        let agent = chain_hold_outcome(Some("s-1"), true, true, failing(&calls), Some(false));
        assert!(agent.is_err(), "an agent session must refuse a failed hold");
        assert_eq!(calls.get(), 1);

        // Non-agent, RequireReceipts off: degrade with exactly one fixed line.
        let calls = std::cell::Cell::new(0);
        let mut degraded = None;
        let logs = crate::test_links::capture_logs(|| {
            degraded = Some(chain_hold_outcome(
                Some("s-2"),
                false,
                true,
                failing(&calls),
                Some(false),
            ));
        });
        assert!(
            matches!(degraded, Some(Ok(None))),
            "non-agent without RequireReceipts degrades: {degraded:?}"
        );
        assert_eq!(calls.get(), 1);
        let lines: Vec<&str> = logs
            .lines()
            .filter(|l| l.contains("nono_security::telemetry_degraded"))
            .collect();
        assert_eq!(lines.len(), 1, "exactly one degrade line: {logs}");
        assert!(lines[0].contains(CHAIN_HOLD_DEGRADED_WARNING), "{logs}");
        assert!(
            !logs.contains("not durably recorded"),
            "the record WAS written: {logs}"
        );
        assert!(!logs.contains("held-file-unavailable"), "{logs}");

        // Non-agent, RequireReceipts on: abort with the emitter shape.
        let calls = std::cell::Cell::new(0);
        match chain_hold_outcome(Some("s-3"), false, true, failing(&calls), Some(true)) {
            Err(NonoError::LayerAttestationFailed { layer, reason }) => {
                assert_eq!(layer, "EnforcementReceiptEmitter");
                assert!(reason.contains("receipt chain hold failed"), "{reason}");
                assert!(reason.contains("held-file-unavailable"), "{reason}");
            }
            other => panic!("RequireReceipts must abort: {other:?}"),
        }

        // No session id: no hold, the opener is never called.
        let calls = std::cell::Cell::new(0);
        let none = chain_hold_outcome(None, true, true, failing(&calls), Some(true));
        assert!(matches!(none, Ok(None)), "{none:?}");
        assert_eq!(calls.get(), 0, "no opener call without a session id");

        // The opener succeeds: the hold is returned for the caller to attach.
        let sink = tempfile::tempdir().unwrap();
        let sid = "chain-hold-seam-ok";
        crate::receipt_sink::ReceiptWriter::new(sid.to_string(), sink.path())
            .unwrap()
            .write_receipt(&build_unspawned_refusal_receipt(sid))
            .unwrap();
        let held = chain_hold_outcome(
            Some(sid),
            true,
            true,
            |s| hold_session_chain_file(sink.path(), s),
            Some(true),
        );
        assert!(matches!(held, Ok(Some(_))), "{held:?}");

        // Plan 126.1-76 (R6-C-IN-02): a non-agent session whose gate wrote
        // no chain record skips the hold silently (no opener call, no log
        // line), under both RequireReceipts postures.
        for require in [Some(false), Some(true)] {
            let calls = std::cell::Cell::new(0);
            let mut skipped = None;
            let logs = crate::test_links::capture_logs(|| {
                skipped = Some(chain_hold_outcome(
                    Some("s-unwritten"),
                    false,
                    false,
                    failing(&calls),
                    require,
                ));
            });
            assert!(
                matches!(skipped, Some(Ok(None))),
                "a never-written chain is not held: {skipped:?}"
            );
            assert_eq!(calls.get(), 0, "no opener call for a never-written chain");
            assert!(
                logs.trim().is_empty(),
                "no warning for a file that was never written: {logs}"
            );
        }

        // The written case keeps its one degrade line (checked above with
        // `chain_written=true`); the agent arm is unchanged: the hold is
        // attempted and its failure refuses, whatever `chain_written` says.
        let calls = std::cell::Cell::new(0);
        let agent = chain_hold_outcome(Some("s-4"), true, false, failing(&calls), Some(false));
        assert!(
            agent.is_err(),
            "an agent session still refuses a failed hold"
        );
        assert_eq!(calls.get(), 1);
    }

    /// Plan 126.1-76 (R6-C-IN-02, plan check W5): `chain_written` is derived
    /// in the gate's sink-dir layer, driven here with %TEMP% sinks only (the
    /// production wrapper resolves the real sink and is never called). A
    /// writable sink gives `true`; the forced writer failure of
    /// `write_failure_degrades_by_default_and_aborts_under_require_receipts`
    /// (a FILE where the sink directory must be) gives `false` under the
    /// D-04 degrade.
    #[test]
    fn gate_reports_chain_written() {
        use super::attestation_gate_tests::{fully_applied_layers, spawn_suspended_cmd};
        let run = |sink_dir: &Path, session_id: &str| {
            let child = spawn_suspended_cmd();
            let job: HANDLE = unsafe {
                // SAFETY: CreateJobObjectW with null name + null security
                // attributes is documented to succeed unless out-of-memory.
                CreateJobObjectW(std::ptr::null(), std::ptr::null())
            };
            assert!(!job.is_null(), "CreateJobObjectW failed");
            let assigned = unsafe {
                // SAFETY: both handles are owned by this test.
                AssignProcessToJobObject(job, child.process)
            };
            assert_ne!(assigned, 0, "AssignProcessToJobObject failed");
            let mut report = None;
            // The Legacy guard runs on a plain %TEMP% sink: under a capture
            // (plan 74 test hygiene).
            let logs = crate::test_links::capture_logs(|| {
                report = Some(apply_startup_attestation_gate_reporting_with_sink_dir(
                    child.process,
                    job,
                    layer_registry::EntryPath::DirectCli,
                    Some(WindowsTokenArm::Null),
                    false,
                    fully_applied_layers(),
                    None,
                    Some(session_id),
                    sink_dir,
                    Some(false),
                    None,
                    attestation::attest_and_decide,
                ));
            });
            unsafe {
                // SAFETY: `job` is a valid HANDLE this test owns.
                CloseHandle(job);
            }
            (report.unwrap(), logs)
        };

        let tmp = tempfile::tempdir().expect("tempdir");
        // Created here with the DACL it inherits from %TEMP%, so the tempdir
        // can remove it afterwards (a sink the guard creates is capped and
        // its chain file cannot be deleted non-elevated).
        let writable = tmp.path().join("receipts");
        std::fs::create_dir(&writable).expect("create the scratch sink");
        let (written, logs) = run(&writable, "126-1-76-chain-written");
        assert_eq!(
            written.unwrap(),
            GateReport {
                chain_written: true
            },
            "{logs}"
        );
        assert!(writable.join("126-1-76-chain-written.jsonl").exists());

        let blocking_file = tmp.path().join("blocking-file");
        std::fs::write(&blocking_file, b"not a directory").expect("write blocking file");
        let unwritable = blocking_file.join("receipts");
        let (degraded, logs) = run(&unwritable, "126-1-76-chain-not-written");
        assert_eq!(
            degraded.unwrap(),
            GateReport {
                chain_written: false
            },
            "a D-04 degrade reports no chain record: {logs}"
        );
    }

    /// Plan 126.1-52 addendum: the hold of a session whose chain file was
    /// never written is an error (the caller decides refuse vs degrade).
    #[test]
    fn chain_hold_missing_chain_file_is_err() {
        let sink = tempfile::tempdir().unwrap();
        assert!(hold_session_chain_file(sink.path(), "never-written").is_err());
        assert!(hold_session_chain_file(sink.path(), "../escape").is_err());
    }

    /// The per-file body of [`agent_hold_job_single_owner`]'s directory scans:
    /// the production code of `src` (via `production_code_of_any`, which runs
    /// the over-claim checks, the R6-C-WR-03 sibling-item invariant and the
    /// test-attribute leak check on EVERY file) and the number of its lines
    /// naming any of `needles`.
    fn hold_scan_file(src: &str, name: &str, needles: &[&str]) -> (String, usize) {
        let production = crate::cfg_test_regions::production_code_of_any(src, name);
        let hits = production
            .lines()
            .filter(|l| needles.iter().any(|n| l.contains(n)))
            .count();
        (production, hits)
    }

    /// Plan 126.1-82 (R6-C-WR-03): the directory scan's per-file function
    /// cannot be blinded by a `#[cfg(test)]` item whose header has a brace
    /// inside a string literal. Before the fix the gated const's region ran
    /// to the END of the next production fn, so a chain-file holder written
    /// there was silently dropped and the single-owner scan passed.
    #[test]
    fn agent_hold_job_scan_catches_swallow() {
        let src = concat!(
            "pub(crate) fn first_item() {}\n",
            "#[cfg(test)]\n",
            "const X: &str = \"{\";\n",
            "pub(crate) fn hidden_holder(slot: &mut Option<ChainFileHold>) {\n",
            "  let _ = slot.take();\n",
            "\x7d\n",
            "pub(crate) fn tail_item() {}\n",
        );
        let (production, hits) =
            hold_scan_file(src, "daemon_fixture.rs", &["ChainFileHold", "chain_hold"]);
        assert!(
            hits >= 1,
            "the holder behind a brace-in-string gated item must be scanned:\n{production}"
        );
        assert!(production.contains("fn tail_item("));
        assert!(!production.contains("const X"));
    }

    /// The session-lifetime guard types [`agent_hold_job_single_owner`]
    /// tracks: (type, needles, the files, relative to `src/`, allowed to
    /// mention it in production code). Owners are `ProcessContainment`
    /// (exec_strategy_windows/mod.rs + launch.rs), the documented pre-spawn
    /// transient slots (`AgentSessionContext`'s hold slot in
    /// agent_session.rs and the launch.rs local between creation and
    /// attach), and, for `SinkSidGuard` only, the agent_daemon tenant
    /// (reap.rs) and its launcher: daemon tenants are not agent-key sessions
    /// (no record hold, no session job drain).
    const HOLD_GUARDS: [(&str, &[&str], &[&str]); 3] = [
        (
            "RecordHold",
            &["RecordHold", "record_hold"],
            &[
                "exec_strategy_windows/mod.rs",
                "exec_strategy_windows/launch.rs",
                "exec_strategy_windows/agent_session.rs",
            ],
        ),
        (
            "SinkSidGuard",
            &["SinkSidGuard", "sink_sid_guard"],
            &[
                "exec_strategy_windows/mod.rs",
                "exec_strategy_windows/launch.rs",
                "agent_daemon/launch.rs",
                "agent_daemon/reap.rs",
            ],
        ),
        // Plan 126.1-52 addendum: the session's own chain-file hold.
        (
            "ChainFileHold",
            &["ChainFileHold", "chain_hold"],
            &[
                "exec_strategy_windows/mod.rs",
                "exec_strategy_windows/launch.rs",
            ],
        ),
    ];

    /// R7-C-IN-03: the files (relative to `src/`) that DEFINE a guarded
    /// type, with the reason. A definer may mention only the guard types it
    /// defines (its production code contains `struct <Guard>`); a mention of
    /// any other guard there is a second owner. A row whose file no longer
    /// defines a guard fails the scan (stale row).
    const ALLOWED_DEFINERS: &[(&str, &str)] = &[
        (
            "agent_session_files.rs",
            "defines RecordHold and its constructor; stores none",
        ),
        (
            "receipt_sink.rs",
            "defines SinkSidGuard and its constructor; stores none",
        ),
    ];

    /// R7-C-IN-03: files (relative to `src/`) the item-aware scanner
    /// cannot split, with the reason. `production_code_of_any` panics on
    /// them (the scanner tracks string state per line, so a slash-star
    /// inside a backslash-continued string reads as an unterminated block
    /// comment), so [`agent_hold_job_single_owner`] scans their raw text
    /// instead: a superset of their production code, so it fails closed. A
    /// row whose file no longer exists fails the scan.
    const RAW_SCANNED: &[(&str, &str)] = &[
        (
            "cfg_test_regions.rs",
            "its own tests hold unterminated block-comment fixtures in string literals",
        ),
        (
            "dynamic_tokens.rs",
            "a backslash-continued string literal holds a slash-star glob (worktrees gitdir)",
        ),
        (
            "proxy_runtime.rs",
            "a backslash-continued string literal holds a slash-star glob (allow-endpoint example)",
        ),
    ];

    /// The guard holds `production` (the production code of the file at
    /// `rel`, relative to `src/`) names outside the single owner: one
    /// message per guard. Empty when the file is an owner, an allowed
    /// definer of that guard, or names no guard.
    fn hold_second_owners(rel: &str, production: &str) -> Vec<String> {
        let definer = ALLOWED_DEFINERS.iter().any(|(path, _)| *path == rel);
        let mut out = Vec::new();
        for (guard, needles, owners) in HOLD_GUARDS {
            let hits = production
                .lines()
                .filter(|l| needles.iter().any(|n| l.contains(n)))
                .count();
            if hits == 0 || owners.contains(&rel) {
                continue;
            }
            if definer && production.contains(&format!("struct {guard} ")) {
                continue;
            }
            out.push(format!(
                "{rel} holds a {guard} ({hits} lines); only ProcessContainment \
                 (exec_strategy_windows/mod.rs, launch.rs), the documented transient \
                 slots and, for SinkSidGuard, the daemon tenant may"
            ));
        }
        out
    }

    /// Every `.rs` file under `root`, as (path relative to `root` with `/`
    /// separators, absolute path), sorted. std only: a stack of directories.
    fn rs_files_under(root: &std::path::Path) -> Vec<(String, std::path::PathBuf)> {
        let mut out = Vec::new();
        let mut stack = vec![root.to_path_buf()];
        while let Some(dir) = stack.pop() {
            let mut entries: Vec<std::path::PathBuf> = std::fs::read_dir(&dir)
                .unwrap()
                .map(|e| e.unwrap().path())
                .collect();
            entries.sort();
            for path in entries {
                let kind = std::fs::symlink_metadata(&path).unwrap().file_type();
                if kind.is_dir() {
                    stack.push(path);
                } else if kind.is_file() && path.extension().and_then(|e| e.to_str()) == Some("rs")
                {
                    let rel = path
                        .strip_prefix(root)
                        .unwrap()
                        .components()
                        .map(|c| c.as_os_str().to_string_lossy().into_owned())
                        .collect::<Vec<_>>()
                        .join("/");
                    out.push((rel, path));
                }
            }
        }
        out.sort();
        out
    }

    /// Every session-lifetime guard (`RecordHold`, `SinkSidGuard`,
    /// `ChainFileHold`) has exactly one production owner after spawn:
    /// `ProcessContainment`, plus the documented pre-spawn transient slots
    /// and the daemon tenant (see [`HOLD_GUARDS`]). R7-C-IN-03: the scan
    /// covers the WHOLE crate, every `.rs` file under `src/` recursively, so
    /// a holder in any file is seen; the defining files are listed in
    /// [`ALLOWED_DEFINERS`]. Panics on a vacuous scan.
    ///
    /// Plan 126.1-82: every scanned file goes through [`hold_scan_file`], so
    /// the sibling-item invariant is the per-file guarantee that no item was
    /// swallowed (including a middle one). The hand-listed late symbols are a
    /// secondary check only.
    #[test]
    fn agent_hold_job_single_owner() {
        let src_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        // Plan 126.1-69 anti-vacuity: a production symbol far below the
        // first `#[cfg(test)]` text of each owner file must be in its scanned
        // production code. Secondary since plan 126.1-82: the per-file
        // guarantee is the sibling-item invariant in `hold_scan_file`.
        fn late_symbol_of(rel: &str) -> Option<&'static str> {
            match rel {
                "exec_strategy_windows/launch.rs" => {
                    Some("pub(crate) fn is_windows_detached_launch(")
                }
                "exec_strategy_windows/mod.rs" => Some("pub(crate) fn resolve_interpreter_paths("),
                "exec_strategy_windows/agent_session.rs" => {
                    Some("impl AgentLaunchSteps for ProductionSteps")
                }
                "agent_daemon/reap.rs" => Some("pub(crate) fn delete_app_container_profile("),
                _ => None,
            }
        }
        let all_needles: Vec<&str> = HOLD_GUARDS
            .iter()
            .flat_map(|(_, needles, _)| needles.iter().copied())
            .collect();
        let files = rs_files_under(&src_root);
        let mut late_seen = std::collections::BTreeSet::new();
        let mut hits_by_guard = [0usize; 3];
        let mut definers_seen = std::collections::BTreeSet::new();
        let mut violations = Vec::new();
        let mut raw_scanned_seen = std::collections::BTreeSet::new();
        for (rel, path) in &files {
            let src = std::fs::read_to_string(path).unwrap();
            // Plan 126.1-69: the whole file's production code (item-aware,
            // comments removed), not the text above the first
            // `#[cfg(test)]` substring.
            // A file the item-aware scanner cannot split is scanned as its
            // RAW text, a superset of its production code, so it fails
            // closed: any guard needle anywhere in it is a second owner.
            let production = if RAW_SCANNED.iter().any(|(p, _)| p == rel) {
                raw_scanned_seen.insert(rel.clone());
                src.clone()
            } else {
                hold_scan_file(&src, rel, &all_needles).0
            };
            if let Some(late) = late_symbol_of(rel) {
                assert!(
                    production.contains(late),
                    "non-vacuity: {rel} production code lacks {late}"
                );
                late_seen.insert(rel.clone());
            }
            for (i, (guard, needles, _)) in HOLD_GUARDS.iter().enumerate() {
                let hits = production
                    .lines()
                    .filter(|l| needles.iter().any(|n| l.contains(n)))
                    .count();
                hits_by_guard[i] = hits_by_guard[i].saturating_add(hits);
                if ALLOWED_DEFINERS.iter().any(|(p, _)| p == rel)
                    && production.contains(&format!("struct {guard} "))
                {
                    definers_seen.insert(rel.clone());
                }
            }
            violations.extend(hold_second_owners(rel, &production));
        }
        assert!(violations.is_empty(), "{}", violations.join("\n"));
        for (i, (guard, _, _)) in HOLD_GUARDS.iter().enumerate() {
            assert!(
                hits_by_guard[i] > 0,
                "vacuous scan: no {guard} found anywhere"
            );
        }
        assert_eq!(
            late_seen.len(),
            4,
            "non-vacuity: an owner file was not scanned: {late_seen:?}"
        );
        for (path, reason) in RAW_SCANNED {
            assert!(
                raw_scanned_seen.contains(*path),
                "stale RAW_SCANNED row {path} ({reason}): no such file"
            );
        }
        for (path, reason) in ALLOWED_DEFINERS {
            assert!(
                definers_seen.contains(*path),
                "stale ALLOWED_DEFINERS row {path} ({reason}): it defines no guard"
            );
        }
        let mod_rs =
            std::fs::read_to_string(src_root.join("exec_strategy_windows").join("mod.rs")).unwrap();
        let containment_decl = mod_rs
            .split("pub(crate) struct ProcessContainment")
            .nth(1)
            .unwrap()
            .split("\x7d")
            .next()
            .unwrap();
        for (guard, _, _) in HOLD_GUARDS {
            assert!(
                containment_decl.contains(guard),
                "ProcessContainment must own the {guard}"
            );
        }
        let supervisor = src_root.join("exec_strategy_windows").join("supervisor.rs");
        let supervisor_src = std::fs::read_to_string(&supervisor).unwrap();
        let (_, supervisor_hits) = hold_scan_file(
            &supervisor_src,
            "exec_strategy_windows/supervisor.rs",
            &all_needles,
        );
        assert_eq!(
            supervisor_hits, 0,
            "WindowsSupervisedChild must not own a session guard"
        );
        // R7-C-IN-03 anti-vacuity: every `.rs` file of the crate went through
        // the invariant-carrying per-file scan. FILE_FLOOR is the count at
        // this change minus a slack of 10, so deleting a few files does not
        // fail the test but a walk narrowed to one directory does.
        // 146 `.rs` files under src/ at plan 126.1-97.
        const FILES_AT_CHANGE: usize = 146;
        const FILE_FLOOR: usize = FILES_AT_CHANGE - 10;
        println!("agent_hold_job_single_owner: {} files scanned", files.len());
        assert!(
            files.len() >= FILE_FLOOR,
            "the src walk covered only {} files (floor {FILE_FLOOR}): {:?}",
            files.len(),
            files.iter().map(|(r, _)| r).collect::<Vec<_>>()
        );
    }

    /// R7-C-IN-03: a guard stored outside the two directories the round-7
    /// scan read is a second owner. In memory: a synthetic `app_runtime.rs`
    /// storing a `ChainFileHold` in a struct field is rejected, while the
    /// same text in an owner file and a definer's own struct are not.
    #[test]
    fn single_owner_scan_sees_outside_files() {
        let src = concat!(
            "pub(crate) struct Runtime {\n",
            "    hold: Option<ChainFileHold>,\n",
            "\x7d\n",
            "pub(crate) fn tail_item() {}\n",
        );
        let (production, hits) = hold_scan_file(src, "app_runtime.rs", &["ChainFileHold"]);
        assert_eq!(hits, 1, "{production}");
        let violations = hold_second_owners("app_runtime.rs", &production);
        assert_eq!(violations.len(), 1, "{violations:?}");
        assert!(
            violations[0].contains("app_runtime.rs holds a ChainFileHold"),
            "{violations:?}"
        );
        assert!(hold_second_owners("exec_strategy_windows/launch.rs", &production).is_empty());
        // A definer may name only the guard it defines.
        let definer = concat!(
            "pub struct SinkSidGuard {\n",
            "    sid: String,\n",
            "\x7d\n"
        );
        assert!(hold_second_owners("receipt_sink.rs", definer).is_empty());
        assert_eq!(
            hold_second_owners("receipt_sink.rs", &production).len(),
            1,
            "a definer storing a guard it does not define is a second owner"
        );
    }
}
