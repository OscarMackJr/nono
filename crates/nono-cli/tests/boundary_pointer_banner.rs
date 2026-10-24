//! D-04 pointer-pinning test (Phase 119 Plan 04, BOUND-01).
//!
//! `docs/cli/internals/security-boundary.mdx` (Plan 119-06, D-01) is the
//! canonical home for BOUND-01/BOUND-02's boundary statement. D-04 requires
//! exactly ONE durable pointer from the running product to that page, so an
//! operator who never opens the docs site can still find what nono does not
//! claim — this is the direct fix for RCPT-02's own accepted-but-undisclosed
//! limitation ("the limit currently lives only in planning docs").
//!
//! The pointer lives in `print_banner` (`crates/nono-cli/src/output.rs`),
//! not in `nono receipt verify`. Rationale (see `119-CONTEXT.md` D-04 and
//! `119-RESEARCH.md`'s D-04 comparison table): `nono receipt verify` is
//! Windows-only — `cmd_verify` calls `note_non_windows_platform()` and
//! returns early on non-Windows, so a pointer there would be invisible
//! exactly where BOUND-01's payload-blindness claim also applies (Linux and
//! macOS both run `nono-proxy`). `print_banner` is called unconditionally
//! (unless `--silent`) from both `run_command_with_banner_and_update`
//! (backing `nono shell`/`nono wrap`/`nono setup`) and `run_or_detach`
//! (backing `nono run`) in `crates/nono-cli/src/app_runtime.rs`, on every
//! platform — making it the one surface guaranteed to render everywhere.
//!
//! **Scope note — this file's tests are `#[cfg(target_os = "windows")]`**
//! because Windows is the only host available this session (matching the
//! house convention in `crates/nono-cli/tests/env_vars.rs`, e.g.
//! `windows_run_executes_basic_command`). `print_banner` itself carries NO
//! platform gate — the same `eprintln!` line runs unconditionally on
//! Linux/macOS too (verified: `output.rs`'s `print_banner` has no
//! `#[cfg(target_os = ...)]` attribute, unlike the Landlock-only functions
//! later in that file). This test therefore pins Windows-observed behavior
//! of cross-platform-general code — it does NOT claim cross-platform test
//! execution that did not happen.

#[path = "common/mod.rs"]
mod common;

#[cfg(target_os = "windows")]
use std::process::Command;

#[cfg(target_os = "windows")]
fn nono_bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_nono"))
}

#[cfg(target_os = "windows")]
/// Combine stdout + stderr for assertion checking (nono writes UX to stderr).
fn combined_output(output: &std::process::Output) -> String {
    let mut s = String::from_utf8_lossy(&output.stdout).into_owned();
    s.push_str(&String::from_utf8_lossy(&output.stderr));
    s
}

#[cfg(target_os = "windows")]
const POINTER_TEXT: &str =
    "security model & limits: https://nono.sh/docs/cli/internals/security-boundary";

#[cfg(target_os = "windows")]
#[test]
fn boundary_pointer_appears_in_run_banner() {
    // The workspace is the child CWD (D-06), and nono's R-B3 gate refuses to
    // start when the current user lacks WRITE_OWNER on it. Take ownership
    // explicitly (same dance as env_vars.rs's windows_run_executes_basic_command)
    // so this test behaves identically whether or not the session is elevated.
    let workspace = tempfile::tempdir().expect("workspace tmpdir");
    common::take_ownership_for_current_user(workspace.path());

    let output = nono_bin()
        .current_dir(workspace.path())
        .args(["run", "--", "cmd", "/c", "echo", "hello"])
        .output()
        .expect("failed to run nono");

    let text = combined_output(&output);
    assert!(
        text.contains(POINTER_TEXT),
        "expected the D-04 security-boundary pointer in the run banner, got:\n{text}"
    );
}

#[cfg(target_os = "windows")]
#[test]
fn boundary_pointer_absent_under_silent() {
    let workspace = tempfile::tempdir().expect("workspace tmpdir");
    common::take_ownership_for_current_user(workspace.path());

    let output = nono_bin()
        .current_dir(workspace.path())
        .args(["--silent", "run", "--", "cmd", "/c", "echo", "hello"])
        .output()
        .expect("failed to run nono");

    let text = combined_output(&output);
    assert!(
        !text.contains(POINTER_TEXT),
        "the --silent early-return must suppress the banner entirely (including \
         the new pointer line), got:\n{text}"
    );
}
