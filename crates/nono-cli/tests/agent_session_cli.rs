//! CLI-level proofs for the Phase 126.1 launch refusals (plan 12).
//!
//! These run the built `nono` binary as a separate process. They cover the
//! launch contract surface that needs no popeye: `--purpose` validity, the
//! agent-profile/`--purpose` pairing, and that `--dry-run` never loads the
//! user key or mints. Windows only: agent sessions exist only on Windows in
//! this release (D-13).
#![cfg(windows)]
#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

const USER_KEY_VAR: &str = "NONO_E2E_CLI_USER_KEY_UNSET";
const HOMETOWN: &str = "hometown.nono-e2e.invalid";

fn write_profiles(dir: &Path) -> (PathBuf, PathBuf) {
    let agent = dir.join("agentp.json");
    std::fs::write(
        &agent,
        format!(
            r#"{{
                "meta": {{ "name": "agentp" }},
                "security": {{ "groups": ["node_runtime"] }},
                "agent": {{
                    "agent_id": "liam",
                    "purpose_source": "launch_arg",
                    "key_ttl_seconds": 3600,
                    "inject_on": ["hometown"],
                    "services": {{ "gateway": "gateway.nono-e2e.invalid", "hometown": "{HOMETOWN}" }},
                    "user_key": "env://{USER_KEY_VAR}",
                    "profile_version": 1
                }}
            }}"#
        ),
    )
    .unwrap();
    let plain = dir.join("plain.json");
    std::fs::write(
        &plain,
        r#"{ "meta": { "name": "plain" }, "security": { "groups": ["node_runtime"] } }"#,
    )
    .unwrap();
    (agent, plain)
}

/// Run `nono run <args> -- cmd /c exit 0` bounded to 60 s with an isolated
/// home and the user-key variable removed.
fn run_nono(home: &Path, args: &[&str]) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_nono"));
    cmd.arg("run")
        .args(args)
        .args(["--", "cmd", "/c", "exit", "0"])
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env("APPDATA", home.join(".config"))
        .env_remove("NONO_DETACHED_LAUNCH")
        .env_remove(USER_KEY_VAR)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().unwrap();
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        if child.try_wait().unwrap().is_some() {
            return child.wait_with_output().unwrap();
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            panic!("nono did not exit within 60s for args {args:?}");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn text(out: &Output) -> String {
    format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

struct Fixture {
    _tmp: tempfile::TempDir,
    home: PathBuf,
    agent: PathBuf,
    agent_file: PathBuf,
    plain: PathBuf,
}

fn fixture() -> Fixture {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    std::fs::create_dir_all(home.join(".config")).unwrap();
    let (agent_file, plain) = write_profiles(tmp.path());
    // Plan 126.1-25: an explicit-file agent profile must live in a locked-down
    // ProgramData directory, which an unelevated test cannot create. The agent
    // profile is therefore installed in the user profile directory and selected
    // by name (that origin keeps its own rule).
    let user_profiles = home.join(".config").join("nono").join("profiles");
    std::fs::create_dir_all(&user_profiles).unwrap();
    std::fs::copy(&agent_file, user_profiles.join("agentp.json")).unwrap();
    Fixture {
        _tmp: tmp,
        home,
        agent: PathBuf::from("agentp"),
        agent_file,
        plain,
    }
}

#[test]
fn agent_cli_purpose_with_a_non_agent_profile_is_refused() {
    let f = fixture();
    let out = run_nono(
        &f.home,
        &[
            "--purpose",
            "servicing",
            "--profile",
            f.plain.to_str().unwrap(),
        ],
    );
    assert!(!out.status.success(), "{}", text(&out));
    let t = text(&out);
    assert!(t.contains("--purpose requires an agent profile"), "{t}");
}

#[test]
fn agent_cli_agent_profile_without_purpose_is_refused() {
    let f = fixture();
    let out = run_nono(&f.home, &["--profile", f.agent.to_str().unwrap()]);
    assert!(!out.status.success(), "{}", text(&out));
    let t = text(&out);
    assert!(t.contains("requires --purpose"), "{t}");
    assert!(
        t.contains("servicing"),
        "the message lists the vocabulary: {t}"
    );
}

#[test]
fn agent_cli_unknown_purpose_is_refused_and_lists_the_vocabulary() {
    let f = fixture();
    let out = run_nono(
        &f.home,
        &[
            "--purpose",
            "nope",
            "--profile",
            f.agent.to_str().unwrap(),
            "--dry-run",
        ],
    );
    assert!(!out.status.success(), "{}", text(&out));
    let t = text(&out);
    assert!(t.contains("unknown --purpose"), "{t}");
    assert!(t.contains("servicing"), "{t}");
}

/// Plan 126.1-25 (operator amendment): an explicit-file agent profile outside a
/// locked-down ProgramData profile directory is refused before anything
/// is minted, with an instruction the operator can act on.
#[test]
fn agent_cli_explicit_file_agent_profile_outside_locked_home_is_refused() {
    let f = fixture();
    let out = run_nono(
        &f.home,
        &[
            "--purpose",
            "servicing",
            "--profile",
            f.agent_file.to_str().unwrap(),
            "--dry-run",
        ],
    );
    assert!(!out.status.success(), "{}", text(&out));
    let t = text(&out);
    assert!(t.contains("locked-down directory"), "{t}");
    assert!(t.contains("elevated shell"), "{t}");
}

/// `--dry-run` with a valid agent profile and purpose exits 0 with the user
/// key variable REMOVED. A mint would have to read that variable first, so
/// exit 0 proves the dry run never loaded the user key and never contacted
/// popeye. The control run below shows the same inputs without `--dry-run`
/// fail at exactly that step.
///
/// Side effect of the control run (Phase 126.1 plan 20, B-WR-03): it creates
/// the session directory and writes a `Refused` record to the REAL machine
/// sink `%ProgramData%\nono\receipts`, provisioning that sink first on a fresh
/// host. The sink cannot be relocated for a test by design
/// (`resolve_sink_dir` rejects redirection), so this is the same footprint as
/// the REQ-END-25 UAT.
#[test]
fn agent_cli_dry_run_exits_zero_and_never_loads_the_user_key() {
    let f = fixture();
    let agent = f.agent.to_str().unwrap();
    let out = run_nono(
        &f.home,
        &[
            "--purpose",
            "servicing",
            "--profile",
            agent,
            "--allow-domain",
            HOMETOWN,
            "--dry-run",
        ],
    );
    assert!(out.status.success(), "{}", text(&out));
    let t = text(&out);
    assert!(t.contains("dry-run"), "{t}");
    assert!(!t.contains("popeye"), "no popeye contact is reported: {t}");

    // Control (perturbation): without --dry-run the identical inputs reach
    // the mint, which cannot load the (absent) user key and refuses. The
    // child is never launched.
    let live = run_nono(
        &f.home,
        &[
            "--purpose",
            "servicing",
            "--profile",
            agent,
            "--allow-domain",
            HOMETOWN,
        ],
    );
    assert!(
        !live.status.success(),
        "the control run must be refused: {}",
        text(&live)
    );
    // Step-specific: the refusal is the user-key load, and NOT the
    // session-directory step that failed first on a host with no sink before
    // plan 20 provisioned the sink ahead of the directory (B-WR-03). Plan 21
    // (B-IN-10): the message names the scheme only; the variable name (the
    // source) never appears.
    let lt = text(&live);
    assert!(
        lt.contains("agent.user_key could not be loaded from its env:// source"),
        "the control run must fail at the user-key load: {lt}"
    );
    assert!(
        !lt.contains(USER_KEY_VAR),
        "the user-key source must not be shown: {lt}"
    );
    for wrong_step in [
        "cannot canonicalize sink dir",
        "cannot create session directory",
    ] {
        assert!(
            !lt.contains(wrong_step),
            "the control run failed at the directory step ({wrong_step}): {lt}"
        );
    }
}
