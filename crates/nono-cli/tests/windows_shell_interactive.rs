//! Regression test for the Phase 119 Plan 03 `nono shell` interactive-render
//! defect (`.planning/phases/119-security-model-boundary-statement/
//! 119-D10-SHELL-DEFECT-DIAGNOSIS.md`).
//!
//! Root cause: on the `WindowsTokenArm::BrokerLaunch` arm (interactive
//! `nono shell` without the `windows_low_il_broker` profile opt-in), the
//! confined grandchild is never attached to the ConPTY nono.exe allocates —
//! it inherits the broker's (and therefore nono.exe's) already-attached real
//! console directly instead (the Phase 31 broker-pattern design). This
//! supervisor process's own `start_interactive_terminal_io` background
//! thread nonetheless read the SAME shared console's stdin in a tight loop
//! and forwarded every byte into the orphaned ConPTY input pipe — stealing
//! every keystroke the grandchild needed to read directly, so the grandchild
//! hung forever waiting for input that never arrived.
//!
//! This test spawns `nono shell --shell cmd.exe` against a minimal,
//! non-engine-specific target with piped stdio, writes a command, and
//! asserts BOTH that the process exits promptly (proving the grandchild is
//! not starved) and that the command's own output round-trips through the
//! confined shell (proving the wiring is fully connected, not merely
//! non-hanging).
//!
//! `#[ignore]`: like the other `windows_run_allows_*_live_run` tests in
//! `env_vars.rs`, this exercises live interactive-console inheritance
//! behavior that depends on an attached console existing in the test
//! runner's process ancestry — the exact class of host-state dependency this
//! project already gates behind `#[ignore]` elsewhere. Verified live on a
//! Windows 11 dev host (2026-09-08): FAILS (10s timeout, process killed, zero
//! bytes captured) before the fix, PASSES (exit 0, marker round-trips,
//! ~100ms) after it.

#[path = "common/mod.rs"]
mod common;

#[cfg(target_os = "windows")]
use std::io::Write;
#[cfg(target_os = "windows")]
use std::time::{Duration, Instant};

#[cfg(target_os = "windows")]
fn nono_bin() -> std::process::Command {
    std::process::Command::new(env!("CARGO_BIN_EXE_nono"))
}

/// Resolve `%SystemRoot%\System32\<name>.exe`, mirroring `env_vars.rs`'s
/// `system32_exe` (duplicated here — see that file's own doc on why
/// integration-test binaries cannot share a compilation unit).
#[cfg(target_os = "windows")]
fn system32_exe(name: &str) -> std::path::PathBuf {
    let system_root = std::env::var_os("SystemRoot")
        .or_else(|| std::env::var_os("windir"))
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from(r"C:\Windows"));
    system_root.join("System32").join(format!("{name}.exe"))
}

/// Poll `try_wait()` until the child exits or `timeout` elapses. Returns
/// `Some(exit_status)` on a clean exit within the deadline, `None` on
/// timeout (in which case the caller is responsible for killing the child —
/// `std::process::Child` has no built-in timed wait).
#[cfg(target_os = "windows")]
fn wait_with_timeout(
    child: &mut std::process::Child,
    timeout: Duration,
) -> Option<std::process::ExitStatus> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Ok(Some(status)) = child.try_wait() {
            return Some(status);
        }
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[cfg(target_os = "windows")]
#[test]
#[ignore = "requires an attached interactive console inherited through nono.exe -> nono-shell-broker.exe -> the confined grandchild; validated via live host run, see 119-D10-SHELL-DEFECT-DIAGNOSIS.md"]
fn windows_shell_broker_launch_delivers_keystrokes_to_confined_child() {
    // Same R-B3 ownership gate as `windows_run_executes_basic_command` in
    // `env_vars.rs` — a freshly created tempdir under an elevated runner is
    // Administrators-owned, which trips nono's WRITE_OWNER precondition.
    let workspace = tempfile::tempdir().expect("workspace tmpdir");
    common::take_ownership_for_current_user(workspace.path());

    // `--read` (not `--allow-cwd`/`--allow`/`--workspace`) deliberately: a
    // read+write grant walks the ancestor-DACL/mandatory-label-apply chain
    // (observed taking 5+ minutes per ancestor on a real host in the
    // adjacent Plan 119-02 D-08 probe), which would make this test's timeout
    // meaningless. A read-only grant on a directory the test already owns
    // skips that machinery entirely (confirmed live: ~100ms end-to-end) and
    // is sufficient to pass the Windows executable/cwd coverage gates for a
    // plain `cmd.exe` target.
    let mut child = nono_bin()
        .current_dir(workspace.path())
        // Force INFO+ tracing regardless of the ambient default filter, so
        // the `broker: spawned child` / `broker: child exited` assertions
        // below are not flaky against whatever verbosity the test runner's
        // environment happens to inherit.
        .env("NONO_LOG", "debug")
        .args([
            "shell",
            "--shell",
            system32_exe("cmd")
                .to_str()
                .expect("workspace path must be valid UTF-8"),
            "--read",
            workspace
                .path()
                .to_str()
                .expect("workspace path must be valid UTF-8"),
        ])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("failed to spawn nono shell");

    // Give the broker a moment to reach its `waiting-for-child` state before
    // writing — mirrors the live repro's timing (the D-13 harness gotcha:
    // this is not a $PWD issue since `current_dir()` is used directly, not
    // inherited $PWD).
    std::thread::sleep(Duration::from_millis(500));

    const MARKER: &str = "NONO_119_03_REGRESSION_MARKER";
    {
        let stdin = child.stdin.as_mut().expect("piped stdin");
        writeln!(stdin, "echo {MARKER}").expect("write echo command to child stdin");
        writeln!(stdin, "exit").expect("write exit command to child stdin");
        stdin.flush().expect("flush child stdin");
    }

    let status = match wait_with_timeout(&mut child, Duration::from_secs(15)) {
        Some(status) => status,
        None => {
            // This is the exact pre-fix symptom: the confined grandchild
            // never receives the input above because this supervisor's own
            // relay thread already consumed it. Kill the tree before
            // failing so the test does not leak a hung `nono.exe` /
            // `nono-shell-broker.exe` / `cmd.exe` chain.
            let _ = child.kill();
            let _ = child.wait();
            panic!(
                "nono shell did not exit within 15s -- the confined child was starved of \
                 input (this is the 119-D10 regression: the supervisor's own ConPTY relay \
                 thread stole keystrokes intended for the grandchild)"
            );
        }
    };

    let mut stdout_buf = Vec::new();
    if let Some(mut out) = child.stdout.take() {
        use std::io::Read;
        let _ = out.read_to_end(&mut stdout_buf);
    }
    let stdout_text = String::from_utf8_lossy(&stdout_buf);

    let mut stderr_buf = Vec::new();
    if let Some(mut err) = child.stderr.take() {
        use std::io::Read;
        let _ = err.read_to_end(&mut stderr_buf);
    }
    let stderr_text = String::from_utf8_lossy(&stderr_buf);

    assert!(
        status.success(),
        "nono shell exited non-zero (code={:?}); stdout:\n{stdout_text}\nstderr:\n{stderr_text}",
        status.code()
    );
    assert!(
        stdout_text.contains(MARKER),
        "expected the confined child's own `echo {MARKER}` output to round-trip to this \
         process's stdout (proving keystrokes reached the grandchild and its output was \
         observed), got stdout:\n{stdout_text}\nstderr:\n{stderr_text}"
    );
    assert!(
        stderr_text.contains("broker: spawned child"),
        "expected the BrokerLaunch arm to be exercised (broker: spawned child), got \
         stderr:\n{stderr_text}"
    );
    assert!(
        stderr_text.contains("broker: child exited"),
        "expected the broker to observe the grandchild's clean exit (this line was the one \
         NEVER printed under the pre-fix defect, per 119-CONTEXT.md D-10), got \
         stderr:\n{stderr_text}"
    );
}
