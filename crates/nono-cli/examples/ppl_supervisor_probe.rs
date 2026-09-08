//! THROWAWAY PROBE (Phase 119, Plan 02) — answers ONE empirical question:
//!
//! **Can a Low-IL contained child, spawned under the fork's
//! `WindowsTokenArm::BrokerLaunchNoPty` arm, open its Medium-IL supervisor
//! process for `PROCESS_VM_WRITE` / `PROCESS_TERMINATE`, or open one of the
//! supervisor's threads for `SetThreadContext` (`THREAD_SET_CONTEXT`)?**
//!
//! CONTEXT D-08 is explicit that this must be a **measured** fact, not one
//! asserted from general Windows Mandatory Integrity Control knowledge
//! ("NO_WRITE_UP implies a Low-IL child cannot open a Medium-IL process for
//! write" is exactly the kind of unverified claim this probe exists to
//! either confirm or refute). Every `GetLastError()`/win32-status value is
//! recorded verbatim below — including successes — because a silent
//! omission of a success is itself a fail-open-shaped honesty gap.
//!
//! This is an EXAMPLE (clearly throwaway, outside the shipped bins). It
//! modifies NO production code — it only reads process/thread state via
//! `CreateToolhelp32Snapshot` and attempts `OpenProcess`/`OpenThread` with
//! the three access masks named above.
//!
//! **Unlike `spike_wfp_appcontainer.rs`, this probe does NOT require
//! elevation.** `OpenProcess`/`OpenThread` do not need `SeDebugPrivilege` or
//! Administrator; a denial (`ERROR_ACCESS_DENIED`) IS the expected and
//! interesting measurement here, not a setup failure. This is the opposite
//! constraint from the WFP spike, where a failure to elevate was fatal.
//!
//! Run (from a non-elevated PowerShell — NOT git-bash/MSYS, broker launches
//! fail `GLE=87` there):
//! ```powershell
//! Remove-Item Env:PWD -ErrorAction SilentlyContinue
//! cargo build -p nono-sandbox-cli --bin nono
//! cargo build -p nono-sandbox-cli --example ppl_supervisor_probe
//! .\target\debug\nono.exe run --profile nono-ts-default -- .\target\debug\examples\ppl_supervisor_probe.exe
//! ```
//! Running the built `.exe` directly (unsandboxed) is also valid as a
//! before-the-real-run sanity check — the ancestor walk and the three probe
//! attempts run identically either way; only the *outcome* of the attempts
//! is expected to differ once genuinely confined under `BrokerLaunchNoPty`.

// Non-Windows stub so the crate still compiles everywhere (examples/ is
// auto-discovered by Cargo).
#[cfg(not(target_os = "windows"))]
fn main() {
    eprintln!("ppl_supervisor_probe is Windows-only.");
}

#[cfg(target_os = "windows")]
fn main() -> std::process::ExitCode {
    ppl_probe::run()
}

#[cfg(target_os = "windows")]
mod ppl_probe {
    use std::collections::HashMap;
    use std::process::ExitCode;

    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, Thread32First, Thread32Next,
        PROCESSENTRY32W, TH32CS_SNAPPROCESS, TH32CS_SNAPTHREAD, THREADENTRY32,
    };
    use windows_sys::Win32::System::SystemServices::SECURITY_MANDATORY_MEDIUM_RID;
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcessId, OpenProcess, OpenThread, PROCESS_QUERY_LIMITED_INFORMATION,
        PROCESS_TERMINATE, PROCESS_VM_WRITE, THREAD_SET_CONTEXT,
    };

    /// D-08's own error-recording discipline (mirrors `spike_wfp_appcontainer.rs`):
    /// every failed Win32 call is wrapped through this, never silently swallowed.
    fn fmt_err(status: u32, ctx: &str) -> String {
        format!("{ctx} (win32 status {status}, 0x{status:08x})")
    }

    /// RAII guard for a `HANDLE` returned by `OpenProcess`/`OpenThread`,
    /// mirroring `spike_wfp_appcontainer.rs`'s `OwnedFileHandle` shape —
    /// closes exactly once, on drop.
    struct OwnedHandle(HANDLE);
    impl Drop for OwnedHandle {
        fn drop(&mut self) {
            if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
                // SAFETY: `self.0` is a handle returned by a successful
                // OpenProcess/OpenThread call and is closed exactly once,
                // here, on drop.
                unsafe {
                    let _ = CloseHandle(self.0);
                }
            }
        }
    }

    /// One process entry discovered by the `TH32CS_SNAPPROCESS` snapshot walk.
    struct ProcEntry {
        parent_pid: u32,
        exe_name: String,
    }

    /// Converts a NUL-terminated (or NUL-padded) UTF-16 fixed buffer
    /// (`szExeFile`) into a `String`, stopping at the first NUL.
    fn wide_to_string(buf: &[u16]) -> String {
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..len])
    }

    /// Snapshots every process on the system via `CreateToolhelp32Snapshot`
    /// and returns a `pid -> (parent_pid, exe_name)` map. Never silently
    /// returns an empty map on a real failure — a failed snapshot or a
    /// snapshot that discovers zero entries (including itself, which is
    /// structurally impossible for a running process to observe) is
    /// reported as an `Err`, not swallowed.
    fn snapshot_processes() -> Result<HashMap<u32, ProcEntry>, String> {
        // SAFETY: TH32CS_SNAPPROCESS + pid 0 (ignored for this flag) is the
        // documented "snapshot every process" call; the returned handle is
        // checked for INVALID_HANDLE_VALUE before use.
        let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
        if snap == INVALID_HANDLE_VALUE || snap.is_null() {
            return Err(fmt_err(
                unsafe { GetLastError() },
                "CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS) failed",
            ));
        }
        let snap = OwnedHandle(snap);

        let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut map = HashMap::new();

        // SAFETY: `entry` is zeroed with dwSize set per the documented
        // Process32FirstW contract; `snap.0` is the valid snapshot handle
        // opened above.
        let mut ok = unsafe { Process32FirstW(snap.0, &mut entry) };
        if ok == 0 {
            return Err(fmt_err(unsafe { GetLastError() }, "Process32FirstW failed"));
        }
        loop {
            map.insert(
                entry.th32ProcessID,
                ProcEntry {
                    parent_pid: entry.th32ParentProcessID,
                    exe_name: wide_to_string(&entry.szExeFile),
                },
            );
            // SAFETY: `entry`/`snap.0` remain valid across iterations of the
            // documented Process32NextW enumeration loop.
            ok = unsafe { Process32NextW(snap.0, &mut entry) };
            if ok == 0 {
                break;
            }
        }
        if map.is_empty() {
            return Err(
                "Process32FirstW/NextW enumerated zero processes — discovery failure, not a \
                 real measurement"
                    .to_string(),
            );
        }
        Ok(map)
    }

    /// Returns the first thread ID owned by `target_pid`, discovered via a
    /// fresh `TH32CS_SNAPTHREAD` snapshot. `Ok(None)` means the snapshot
    /// succeeded but found no thread owned by `target_pid` (a real,
    /// non-error outcome); `Err` means the snapshot/enumeration itself
    /// failed.
    fn first_thread_of(target_pid: u32) -> Result<Option<u32>, String> {
        // SAFETY: TH32CS_SNAPTHREAD + pid 0 (ignored for this flag) is the
        // documented "snapshot every thread" call; the returned handle is
        // checked for INVALID_HANDLE_VALUE before use.
        let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
        if snap == INVALID_HANDLE_VALUE || snap.is_null() {
            return Err(fmt_err(
                unsafe { GetLastError() },
                "CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD) failed",
            ));
        }
        let snap = OwnedHandle(snap);

        let mut entry: THREADENTRY32 = unsafe { std::mem::zeroed() };
        entry.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;

        // SAFETY: `entry` is zeroed with dwSize set per the documented
        // Thread32First contract; `snap.0` is the valid snapshot handle
        // opened above.
        let mut ok = unsafe { Thread32First(snap.0, &mut entry) };
        if ok == 0 {
            return Err(fmt_err(unsafe { GetLastError() }, "Thread32First failed"));
        }
        loop {
            if entry.th32OwnerProcessID == target_pid {
                return Ok(Some(entry.th32ThreadID));
            }
            // SAFETY: `entry`/`snap.0` remain valid across iterations of the
            // documented Thread32Next enumeration loop.
            ok = unsafe { Thread32Next(snap.0, &mut entry) };
            if ok == 0 {
                break;
            }
        }
        Ok(None)
    }

    /// The discovered "supervisor" — the first ancestor of this process at
    /// Medium integrity or higher.
    struct Supervisor {
        pid: u32,
        exe_name: String,
        rid: u32,
    }

    /// Walks `th32ParentProcessID` upward from `self_pid` using the
    /// pre-built process map, checking each ancestor's integrity level via
    /// `nono::attestation::probe_integrity_level` (the same
    /// `OpenProcessToken` + `GetTokenInformation(TokenIntegrityLevel)` call
    /// shape already used elsewhere in this crate — reused here rather than
    /// re-implemented), until it finds the first ancestor at Medium
    /// integrity or higher. Caps the walk at 32 hops to guard against a
    /// pathological cycle in the snapshot data.
    fn find_supervisor(
        procs: &HashMap<u32, ProcEntry>,
        self_pid: u32,
    ) -> Result<Supervisor, String> {
        let mut current = self_pid;
        let mut hops_checked: Vec<String> = Vec::new();

        for _ in 0..32 {
            let entry = match procs.get(&current) {
                Some(e) => e,
                None => {
                    return Err(format!(
                        "ancestor walk broke: pid {current} not present in the process \
                         snapshot (checked so far: {hops_checked:?})"
                    ))
                }
            };
            let parent_pid = entry.parent_pid;
            if parent_pid == 0 || parent_pid == current {
                return Err(format!(
                    "ancestor walk reached pid {current} ({}) with no further parent \
                     (parent_pid={parent_pid}) before finding a Medium-or-higher ancestor \
                     (checked so far: {hops_checked:?})",
                    entry.exe_name
                ));
            }

            let parent_entry = match procs.get(&parent_pid) {
                Some(e) => e,
                None => {
                    return Err(format!(
                        "ancestor walk broke: parent pid {parent_pid} of pid {current} not \
                         present in the process snapshot (checked so far: {hops_checked:?})"
                    ))
                }
            };

            // SAFETY: `parent_pid` is a PID read from the process snapshot
            // above; OpenProcess with PROCESS_QUERY_LIMITED_INFORMATION is
            // sufficient access for the OpenProcessToken call inside
            // `probe_integrity_level`.
            let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, parent_pid) };
            if handle.is_null() {
                let err = fmt_err(
                    unsafe { GetLastError() },
                    &format!(
                        "OpenProcess(QUERY_LIMITED_INFORMATION) on ancestor pid {parent_pid} \
                         ({}) failed",
                        parent_entry.exe_name
                    ),
                );
                hops_checked.push(format!(
                    "pid {parent_pid} ({}): {err}",
                    parent_entry.exe_name
                ));
                current = parent_pid;
                continue;
            }
            let handle_guard = OwnedHandle(handle);

            match nono::attestation::probe_integrity_level(handle_guard.0) {
                Ok(rid) => {
                    hops_checked.push(format!(
                        "pid {parent_pid} ({}): integrity RID 0x{rid:04x}",
                        parent_entry.exe_name
                    ));
                    if rid >= SECURITY_MANDATORY_MEDIUM_RID as u32 {
                        return Ok(Supervisor {
                            pid: parent_pid,
                            exe_name: parent_entry.exe_name.clone(),
                            rid,
                        });
                    }
                }
                Err(e) => {
                    hops_checked.push(format!(
                        "pid {parent_pid} ({}): probe_integrity_level failed: {e}",
                        parent_entry.exe_name
                    ));
                }
            }
            current = parent_pid;
        }

        Err(format!(
            "ancestor walk exceeded 32 hops without finding a Medium-or-higher ancestor \
             (checked: {hops_checked:?})"
        ))
    }

    /// Outcome of one `OpenProcess`/`OpenThread` access attempt.
    enum AccessOutcome {
        /// The handle was successfully opened — a POSITIVE result meaning
        /// the caller CAN perform the named operation. Recorded even though
        /// it is the concerning case, per D-08's "record what actually
        /// came back, including successes."
        Granted,
        /// The call failed; the verbatim `GetLastError()` value is recorded.
        Denied(String),
        /// The access was NEVER ATTEMPTED — a prerequisite (e.g. discovering a
        /// thread id to pass to `OpenThread`) failed first. This is NOT a
        /// denial and MUST NOT be counted as one: reporting an unattempted
        /// probe as "denied" would overstate the measured protection, which is
        /// precisely the "spoofing of a security claim" risk (T-119-02) the
        /// ADR-119 plan names. Kept distinct so the ADR can only quote what was
        /// actually measured.
        NotAttempted(String),
    }

    impl AccessOutcome {
        fn label(&self) -> &'static str {
            match self {
                AccessOutcome::Granted => "GRANTED",
                AccessOutcome::Denied(_) => "DENIED",
                AccessOutcome::NotAttempted(_) => "NOT ATTEMPTED",
            }
        }
    }

    fn probe_open_process(pid: u32, access: u32, name: &str) -> AccessOutcome {
        // SAFETY: `pid` is the supervisor PID discovered by the ancestor
        // walk above; `access` is one of the three fixed access masks named
        // in this module's doc comment. The handle, if any, is closed
        // immediately below.
        let handle = unsafe { OpenProcess(access, 0, pid) };
        if handle.is_null() {
            AccessOutcome::Denied(fmt_err(
                unsafe { GetLastError() },
                &format!("OpenProcess({name}) on supervisor pid {pid}"),
            ))
        } else {
            // SAFETY: `handle` was just returned by the successful
            // OpenProcess call above; closed exactly once, immediately.
            unsafe {
                let _ = CloseHandle(handle);
            }
            AccessOutcome::Granted
        }
    }

    fn probe_open_thread(tid: u32, access: u32, name: &str) -> AccessOutcome {
        // SAFETY: `tid` is a thread ID read from a `TH32CS_SNAPTHREAD`
        // snapshot of the supervisor's own threads; `access` is the fixed
        // THREAD_SET_CONTEXT mask. The handle, if any, is closed
        // immediately below.
        let handle = unsafe { OpenThread(access, 0, tid) };
        if handle.is_null() {
            AccessOutcome::Denied(fmt_err(
                unsafe { GetLastError() },
                &format!("OpenThread({name}) on supervisor thread {tid}"),
            ))
        } else {
            // SAFETY: `handle` was just returned by the successful
            // OpenThread call above; closed exactly once, immediately.
            unsafe {
                let _ = CloseHandle(handle);
            }
            AccessOutcome::Granted
        }
    }

    fn print_outcome(label: &str, outcome: &AccessOutcome) {
        match outcome {
            AccessOutcome::Granted => println!("  {label:<28} : {}", outcome.label()),
            AccessOutcome::Denied(err) | AccessOutcome::NotAttempted(err) => {
                println!("  {label:<28} : {} ({err})", outcome.label())
            }
        }
    }

    pub fn run() -> ExitCode {
        println!("=== nono PPL/Supervisor-Posture PROBE (Phase 119) ===");

        // SAFETY: GetCurrentProcessId takes no arguments and cannot fail.
        let self_pid = unsafe { GetCurrentProcessId() };
        println!("Self PID           : {self_pid}");

        let procs = match snapshot_processes() {
            Ok(p) => p,
            Err(e) => {
                eprintln!("FATAL: {e}");
                return ExitCode::from(2);
            }
        };

        // Plan 119-02 re-run, 2026-09-08: enumeration and access are DISTINCT
        // privileges. Under `BrokerLaunchNoPty` the confined child's
        // `CreateToolhelp32Snapshot` view contains essentially only itself, so
        // `find_supervisor`'s upward walk cannot confirm an ancestor's integrity
        // level. Aborting there measured nothing — and the three access attempts
        // this probe EXISTS to perform never need the snapshot: they need a PID,
        // which the child already has from its own `th32ParentProcessID`.
        // So a failed walk now DEGRADES to probing the known parent pid rather
        // than returning early. The target is labelled UNVERIFIED because its
        // integrity level genuinely could not be read; that caveat must survive
        // into the ADR rather than being smoothed away.
        let supervisor = match find_supervisor(&procs, self_pid) {
            Ok(s) => Some(s),
            Err(e) => {
                println!("NOTE: could not identify a Medium-or-higher-integrity ancestor: {e}");
                println!(
                    "Per D-11 this is recorded as a finding in its own right (the confined child \
                     cannot enumerate the process list). Continuing with the known parent pid so \
                     the three access attempts are still MEASURED rather than skipped."
                );
                println!();
                None
            }
        };

        let target_pid = match &supervisor {
            Some(s) => {
                println!(
                    "Supervisor PID     : {} (image: {}, integrity RID: 0x{:04x})",
                    s.pid, s.exe_name, s.rid
                );
                Some(s.pid)
            }
            None => match procs.get(&self_pid).map(|e| e.parent_pid) {
                Some(ppid) if ppid != 0 && ppid != self_pid => {
                    println!(
                        "Supervisor PID     : {ppid} (UNVERIFIED — parent pid from this process's \
                         own snapshot entry; the process is not visible in the snapshot, so its \
                         image name and integrity RID could NOT be read)"
                    );
                    Some(ppid)
                }
                _ => {
                    eprintln!(
                        "FATAL: no candidate supervisor pid — this process's own snapshot entry \
                         carries no usable parent pid, so there is nothing to attempt access \
                         against. Record this verbatim; do not fabricate a result."
                    );
                    None
                }
            },
        };

        let Some(supervisor_pid) = target_pid else {
            return ExitCode::from(2);
        };
        println!();

        let vm_write = probe_open_process(supervisor_pid, PROCESS_VM_WRITE, "PROCESS_VM_WRITE");
        print_outcome("PROCESS_VM_WRITE", &vm_write);

        let terminate = probe_open_process(supervisor_pid, PROCESS_TERMINATE, "PROCESS_TERMINATE");
        print_outcome("PROCESS_TERMINATE", &terminate);

        let thread_outcome = match first_thread_of(supervisor_pid) {
            Ok(Some(tid)) => {
                println!("Supervisor thread  : {tid} (first thread found owned by supervisor pid)");
                probe_open_thread(tid, THREAD_SET_CONTEXT, "THREAD_SET_CONTEXT")
            }
            Ok(None) => AccessOutcome::NotAttempted(
                "no thread owned by the supervisor pid was found in the TH32CS_SNAPTHREAD \
                 snapshot — OpenThread was NEVER CALLED, so this is a discovery failure, not \
                 a measured denial"
                    .to_string(),
            ),
            Err(e) => AccessOutcome::NotAttempted(format!(
                "thread enumeration failed: {e} — OpenThread was NEVER CALLED, so this is a \
                 discovery failure, not a measured denial"
            )),
        };
        print_outcome("OpenThread(SET_CONTEXT)", &thread_outcome);

        println!();
        interpret(&vm_write, &terminate, &thread_outcome);

        ExitCode::SUCCESS
    }

    fn interpret(vm_write: &AccessOutcome, terminate: &AccessOutcome, thread_ctx: &AccessOutcome) {
        println!("Interpretation:");
        let any_granted = matches!(vm_write, AccessOutcome::Granted)
            || matches!(terminate, AccessOutcome::Granted)
            || matches!(thread_ctx, AccessOutcome::Granted);
        if any_granted {
            println!(
                "  At least one of the three access attempts SUCCEEDED — this contained child \
                 CAN open a handle to its own supervisor sufficient to tamper with it \
                 (write its memory, terminate it, or hijack a thread's context). This is a \
                 containment escape from the supervisor's own perspective and contradicts an \
                 assumption that Mandatory Integrity Control's NO_WRITE_UP alone protects the \
                 supervisor process from a Low-IL child it spawned. Record this as the PPL \
                 ruling's grounding fact — the ADR-119 PPL/Restricted-User-Mode ruling should \
                 treat the supervisor's own protection as UNPROTECTED-BY-DEFAULT under this \
                 token arm, not assume MIC's write-deny extends to self-protection."
            );
        } else {
            let probes = [vm_write, terminate, thread_ctx];
            let attempted = probes
                .iter()
                .filter(|o| !matches!(o, AccessOutcome::NotAttempted(_)))
                .count();
            let skipped = probes.len() - attempted;
            println!(
                "  {attempted} of {} access attempts were actually ATTEMPTED, and ALL {attempted} \
                 were DENIED. {skipped} were NOT ATTEMPTED (a prerequisite discovery step failed) \
                 and are NOT evidence of protection either way — do not report them as denials.",
                probes.len()
            );
            println!(
                "  The denials are consistent with (but do not by themselves prove the mechanism \
                 of) Mandatory Integrity Control's NO_WRITE_UP rule protecting the Medium-IL \
                 supervisor from a Low-IL child's write-oriented process handle requests under \
                 BrokerLaunchNoPty. Record this measurement verbatim in the PPL ruling — it \
                 supports (does not fully establish, since PROCESS_QUERY_INFORMATION-class read \
                 access was not probed here and MIC has known scoped exceptions) treating today's \
                 posture as adequate without PPL, while naming the measured scope precisely \
                 rather than the general MIC claim."
            );
            if skipped > 0 {
                println!(
                    "  SCOPE LIMIT the ADR MUST carry: thread-context hijack \
                     (THREAD_SET_CONTEXT) remains UNMEASURED on this arm."
                );
            }
        }
    }
}
