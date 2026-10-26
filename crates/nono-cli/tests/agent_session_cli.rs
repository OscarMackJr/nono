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
/// The agent-session refusal on a sink that is not hardened (plan 46).
const HARDENED_SINK_REFUSAL: &str =
    "an agent session requires the hardened sink shape (fail-secure: not started)";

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
    assert!(
        t.contains("Run from an ELEVATED PowerShell, one line at a time:"),
        "{t}"
    );
}

/// `--dry-run` with a valid agent profile and purpose exits 0 with the user
/// key variable REMOVED. A mint would have to read that variable first, so
/// exit 0 proves the dry run never loaded the user key and never contacted
/// popeye. The control run below shows the same inputs without `--dry-run`
/// fail at a step the dry run never reached.
///
/// The claim rests on three tests, each able to fail on every host (plan
/// 126.1-69, R5-C-WR-03):
/// 1. this test: `--dry-run` exits 0 with no sink refusal. On a host whose
///    real sink is Legacy the control run is refused at the sink step, so the
///    dry run stopped before the sink step; on a hardened host the control
///    run reaches the user-key load directly;
/// 2. `agent_prepare_sink_step_precedes_user_key` (unit test, scratch Legacy
///    sink): the production steps stop at the sink step, never at the
///    user-key load, so the sink step comes BEFORE the user-key load;
/// 3. `agent_prepare_reaches_user_key_load_on_hardened_sink` (unit test,
///    scratch hardened sink under the cfg(test) trusted-chain seam): the same
///    inputs pass the sink step and reach the user-key load.
///
/// No production override relocates the sink for this test: a sink-root
/// override in a built binary would be the bypass `resolve_sink_dir` exists
/// to prevent.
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
    assert!(
        !t.contains(HARDENED_SINK_REFUSAL),
        "the dry run must stop before the sink step: {t}"
    );
    assert!(
        !t.contains("agent.user_key could not be loaded"),
        "the dry run must not load the user key: {t}"
    );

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
        !lt.contains(USER_KEY_VAR),
        "the user-key source must not be shown: {lt}"
    );
    // Plan 126.1-46 (R4-B-CR-01, operator decision): on a host whose REAL
    // machine sink is still in the legacy shape, an agent session is refused
    // at the sink step, BEFORE the mint (fail-secure: not started), so the
    // user-key step cannot be reached here. The refusal must then be exactly
    // that one. Plan 126.1-69 (R5-C-WR-03): what lies behind the sink step is
    // proven on every host by the two named unit tests (see the doc comment).
    if lt.contains(HARDENED_SINK_REFUSAL) {
        assert!(
            !lt.contains("agent.user_key could not be loaded"),
            "a sink refusal comes before the user-key load: {lt}"
        );
        eprintln!(
            "agent_cli_dry_run: legacy real sink; user-key reachability is proven by \
             agent_prepare_reaches_user_key_load_on_hardened_sink and \
             agent_prepare_sink_step_precedes_user_key"
        );
        return;
    }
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

// ---- plan 126.1-36 (R3-B-CR-01): environment templates, end to end ----

/// [`run_nono`] with extra environment variables set on the child process.
fn run_nono_with_env(home: &Path, args: &[&str], extra_env: &[(&str, &str)]) -> Output {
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
    for (k, v) in extra_env {
        cmd.env(k, v);
    }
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

const TPL_VAR: &str = "NONO_R3_SENTINEL_VAR";

/// A per-run sentinel of at least 24 characters (pid plus nanos).
fn unique_sentinel() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let s = format!("r3sentinel-{}-{nanos}", std::process::id());
    assert!(s.len() >= 24);
    s
}

/// The agent block shared by the template tests.
fn agent_block() -> String {
    format!(
        r#""agent": {{
            "agent_id": "liam",
            "purpose_source": "launch_arg",
            "key_ttl_seconds": 3600,
            "inject_on": ["hometown"],
            "services": {{ "gateway": "gateway.nono-e2e.invalid", "hometown": "{HOMETOWN}" }},
            "user_key": "env://{USER_KEY_VAR}",
            "profile_version": 1
        }}"#
    )
}

/// Install `json` as the user profile `name` in the fixture home.
fn install_profile(f: &Fixture, name: &str, json: &str) {
    let dir = f.home.join(".config").join("nono").join("profiles");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(format!("{name}.json")), json).unwrap();
}

/// Run `nono run --dry-run --profile <name> ...` with `--log-file` and return
/// the output plus the full text of stdout, stderr and the log file.
fn run_with_log(
    f: &Fixture,
    name: &str,
    purpose: bool,
    extra_env: &[(&str, &str)],
) -> (Output, String) {
    let log = f.home.join("run.log");
    let _ = std::fs::remove_file(&log);
    let mut args = vec!["--log-file", log.to_str().unwrap()];
    if purpose {
        args.extend(["--purpose", "servicing"]);
    }
    args.extend(["--profile", name, "--dry-run"]);
    let out = run_nono_with_env(&f.home, &args, extra_env);
    let logged = std::fs::read_to_string(&log).unwrap_or_default();
    let all = format!("{}\n--- log file ---\n{logged}", text(&out));
    (out, all)
}

#[test]
fn agent_cli_template_sentinel_refused_without_output() {
    let f = fixture();
    let sentinel = unique_sentinel();
    install_profile(
        &f,
        "tplagent",
        &format!(
            r#"{{
                "meta": {{ "name": "tplagent" }},
                "security": {{ "groups": ["node_runtime"] }},
                {agent},
                "filesystem": {{ "read": ["C:\\nono-probe\\${TPL_VAR}"] }}
            }}"#,
            agent = agent_block()
        ),
    );
    let (out, all) = run_with_log(&f, "tplagent", true, &[(TPL_VAR, &sentinel)]);
    assert!(!out.status.success(), "must be refused: {all}");
    assert!(all.contains("self-contained"), "{all}");
    assert!(all.contains("filesystem.read"), "{all}");
    assert!(!all.contains(&sentinel), "the sentinel value leaked: {all}");
    assert!(!all.contains(TPL_VAR), "the variable name leaked: {all}");
}

#[test]
fn agent_cli_template_extends_and_hook_refused() {
    let f = fixture();
    // extends
    install_profile(
        &f,
        "extagent",
        &format!(
            r#"{{
                "meta": {{ "name": "extagent" }},
                "extends": "default",
                {agent}
            }}"#,
            agent = agent_block()
        ),
    );
    let (out, all) = run_with_log(&f, "extagent", true, &[]);
    assert!(!out.status.success(), "{all}");
    assert!(all.contains("self-contained"), "{all}");
    assert!(all.contains("extends"), "{all}");

    // session hook: a .cmd that would drop a marker file if it ever ran.
    let marker = f.home.join("hook-ran.marker");
    let hook = f.home.join("hook.cmd");
    std::fs::write(
        &hook,
        format!("@echo off\r\necho x> \"{}\"\r\n", marker.display()),
    )
    .unwrap();
    install_profile(
        &f,
        "hookagent",
        &format!(
            r#"{{
                "meta": {{ "name": "hookagent" }},
                {agent},
                "session_hooks": {{ "before": {{ "script": "{script}" }} }}
            }}"#,
            agent = agent_block(),
            script = hook.display().to_string().replace('\\', "\\\\")
        ),
    );
    let (out, all) = run_with_log(&f, "hookagent", true, &[]);
    assert!(!out.status.success(), "{all}");
    assert!(all.contains("self-contained"), "{all}");
    assert!(all.contains("session_hooks.before"), "{all}");
    assert!(!marker.exists(), "the hook ran: {all}");
}

#[test]
fn agent_cli_template_liam_shape_dry_runs() {
    let f = fixture();
    install_profile(
        &f,
        "liamshape",
        &format!(
            r#"{{
                "meta": {{ "name": "liamshape" }},
                "security": {{ "groups": ["node_runtime"] }},
                {agent},
                "network": {{ "allow_domain": ["{HOMETOWN}"] }},
                "filesystem": {{
                    "read": ["$WORKDIR"],
                    "allow": ["$HOME/AppData/Local/Fiskroad/liam/runs"]
                }}
            }}"#,
            agent = agent_block()
        ),
    );
    let (out, all) = run_with_log(&f, "liamshape", true, &[]);
    assert!(out.status.success(), "liam shape must dry-run: {all}");
    assert!(all.contains("dry-run"), "{all}");
}

#[test]
fn agent_cli_template_non_agent_prints_template() {
    let f = fixture();
    let sentinel = unique_sentinel();
    install_profile(
        &f,
        "tplplain",
        &format!(
            r#"{{
                "meta": {{ "name": "tplplain" }},
                "security": {{ "groups": ["node_runtime"] }},
                "filesystem": {{
                    "read": ["C:\\nono-probe\\${TPL_VAR}"],
                    "read_file": ["C:\\nono-probe\\${TPL_VAR}.txt"]
                }}
            }}"#
        ),
    );
    let (out, all) = run_with_log(&f, "tplplain", false, &[(TPL_VAR, &sentinel)]);
    assert!(out.status.success(), "non-agent dry-run must pass: {all}");
    assert!(
        all.contains("does not exist, skipping"),
        "the skip warning must be emitted (else this test proves nothing): {all}"
    );
    assert!(all.contains(&format!("${TPL_VAR}")), "{all}");
    assert!(!all.contains(&sentinel), "the sentinel value leaked: {all}");
}
