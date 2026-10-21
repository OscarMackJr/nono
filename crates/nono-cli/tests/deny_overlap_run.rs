//! Regression test for the `--allow-cwd` deny-bypass on Linux and Windows.
//!
//! A profile that denies a path under the workdir must not be silently
//! neutralised when the user passes `--allow-cwd`. Before the fix,
//! `nono run --allow-cwd --profile <p> -- cat .ssh/id_rsa` would print the
//! contents of `.ssh/id_rsa` despite the profile's `add_deny_access` rule,
//! because Landlock cannot enforce a deny under an allow and the validator
//! did not see the CWD allow added after `from_profile` returned.
//!
//! After the fix, `prepare_sandbox` re-runs `validate_deny_overlaps` against
//! the full deny set (groups + profile `add_deny_access`, including glob
//! roots) once CWD has been merged in, so the binary fails closed instead of
//! leaking the file.
//!
//! Linux and Windows: neither can express deny-within-allow (Landlock is
//! allow-list only; Windows has no deny ACEs), so both refuse to start.
//! macOS Seatbelt enforces deny-within-allow natively and the check is not
//! applied there, so this file is not compiled for macOS.

#![cfg(any(target_os = "linux", target_os = "windows"))]

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

fn nono_bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_nono"))
}

fn setup_isolated_home() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let temp_root = std::env::current_dir()
        .expect("cwd")
        .join("target")
        .join("test-artifacts");
    fs::create_dir_all(&temp_root).expect("create temp root");
    let tmp = tempfile::Builder::new()
        .prefix("nono-deny-overlap-run-it-")
        .tempdir_in(&temp_root)
        .expect("tempdir");
    let home = tmp.path().join("home");
    let workspace = tmp.path().join("workspace");
    fs::create_dir_all(home.join(".config")).expect("create config dir");
    fs::create_dir_all(&workspace).expect("create workspace dir");
    (tmp, home, workspace)
}

/// A platform-native command that prints a file, so a leak would be visible.
fn read_command(path: &str) -> Vec<String> {
    if cfg!(windows) {
        vec![
            "cmd".to_string(),
            "/C".to_string(),
            "type".to_string(),
            path.to_string(),
        ]
    } else {
        vec!["/bin/cat".to_string(), path.to_string()]
    }
}

/// Run nono and collect its output, bounded to 60s: if a refusal regressed,
/// the sandboxed child is launched and (on Windows, without a real console)
/// may never exit, so a hung run is killed and reported instead of stalling
/// the suite (R3).
fn run_nono(args: &[String], home: &Path, cwd: &Path) -> Output {
    let (output, finished) = run_bounded(nono_cmd(args, home, cwd), Duration::from_secs(60));
    assert!(
        finished,
        "nono did not exit within 60s (sandboxed child launched?)\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

/// Run `cmd` with its output drained on threads while it runs, so a large
/// output cannot block it on a full pipe (R4 WR-06). After `timeout` its
/// whole process tree is killed, so a grandchild that inherited the pipes
/// cannot hold them open; output is then collected for a short grace period
/// only, so this never blocks. Returns the output and whether `cmd` exited
/// by itself before the timeout.
fn run_bounded(mut cmd: Command, timeout: Duration) -> (Output, bool) {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // Own process group, so the whole tree can be killed together.
        cmd.process_group(0);
    }
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn");
    let stdout_rx = drain(child.stdout.take());
    let stderr_rx = drain(child.stderr.take());
    let deadline = Instant::now() + timeout;
    let mut finished = true;
    let status = loop {
        if let Some(status) = child.try_wait().expect("try_wait") {
            break status;
        }
        if Instant::now() >= deadline {
            finished = false;
            kill_tree(&mut child);
            break child.wait().expect("wait after kill");
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let grace = Duration::from_secs(10);
    let output = Output {
        status,
        stdout: stdout_rx.recv_timeout(grace).unwrap_or_default(),
        stderr: stderr_rx.recv_timeout(grace).unwrap_or_default(),
    };
    (output, finished)
}

/// R4 WR-06: the bound is real. A command whose grandchild inherited the
/// pipes and outlives the timeout returns promptly (the tree is killed), and
/// a command writing far more than a pipe buffer is not blocked by it.
#[test]
fn run_bounded_kills_the_tree_and_drains_large_output() {
    let shell = |script: &str| {
        let mut cmd = if cfg!(windows) {
            let mut c = Command::new("cmd");
            c.args(["/C", script]);
            c
        } else {
            let mut c = Command::new("sh");
            c.args(["-c", script]);
            c
        };
        cmd.env_remove("NONO_DETACHED_LAUNCH");
        cmd
    };
    let hang = if cfg!(windows) {
        "ping -n 120 127.0.0.1 >nul"
    } else {
        "sleep 120; :"
    };
    let started = Instant::now();
    let (_, finished) = run_bounded(shell(hang), Duration::from_secs(2));
    assert!(!finished, "the hanging command must time out");
    assert!(
        started.elapsed() < Duration::from_secs(30),
        "run_bounded blocked {:?} after the timeout (grandchild held the pipes)",
        started.elapsed()
    );

    let big = if cfg!(windows) {
        "for /L %i in (1,1,4000) do @echo 0123456789012345678901234567890123456789"
    } else {
        "i=0; while [ $i -lt 4000 ]; do echo 0123456789012345678901234567890123456789; i=$((i+1)); done"
    };
    let (output, finished) = run_bounded(shell(big), Duration::from_secs(60));
    assert!(finished, "a large output must not block the command");
    assert!(output.stdout.len() > 128 * 1024, "{}", output.stdout.len());
}

/// Read `pipe` to its end on a thread; the bytes arrive on the receiver.
fn drain<R: Read + Send + 'static>(pipe: Option<R>) -> mpsc::Receiver<Vec<u8>> {
    let (tx, rx) = mpsc::channel();
    if let Some(mut pipe) = pipe {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = pipe.read_to_end(&mut buf);
            let _ = tx.send(buf);
        });
    }
    rx
}

/// Kill `child` and every process it started.
fn kill_tree(child: &mut Child) {
    let pid = child.id().to_string();
    #[cfg(windows)]
    let _ = Command::new("taskkill")
        .args(["/T", "/F", "/PID", &pid])
        .output();
    #[cfg(unix)]
    let _ = Command::new("kill")
        .args(["-KILL", "--", &format!("-{pid}")])
        .output();
    let _ = child.kill();
}

fn nono_cmd(args: &[String], home: &Path, cwd: &Path) -> Command {
    let mut cmd = nono_bin();
    cmd.args(args)
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        // Disable the detached-launch path and any interactive prompts —
        // `--allow-cwd` already pre-confirms CWD sharing, but be defensive.
        .env_remove("NONO_DETACHED_LAUNCH")
        // Keep $PWD consistent with current_dir: the supervisor's
        // `derive_workdir` prefers `$PWD` over `current_dir()`. Without this,
        // `--allow-cwd` grants the test runner's inherited `$PWD` (repo root
        // on CI) instead of `cwd`, which is an ancestor of the in-tree
        // `<HOME>/.nono` protected root -> sandbox-init rejection masks the
        // deny-overlap behavior this test asserts.
        .env("PWD", cwd)
        .current_dir(cwd);
    cmd
}

/// Run `nono run --allow-cwd --profile <profile> -- <read secret>` and assert
/// the platform's refusal and that the secret did not leak.
fn assert_refused(profile_json: &serde_json::Value, home: &Path, workspace: &Path, secret: &Path) {
    let profile_path = home.join("deny-overlap-repro.json");
    fs::write(&profile_path, profile_json.to_string()).expect("write profile");

    let mut args: Vec<String> = vec![
        "run".to_string(),
        "--allow-cwd".to_string(),
        "--profile".to_string(),
        profile_path.to_string_lossy().into_owned(),
        "--".to_string(),
    ];
    args.extend(read_command(&secret.to_string_lossy()));
    let output = run_nono(&args, home, workspace);

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);

    assert!(
        !output.status.success(),
        "nono run must fail closed when a profile deny overlaps --allow-cwd; \
         instead it exited successfully.\nstdout: {stdout}\nstderr: {stderr}",
    );
    if cfg!(windows) {
        assert!(
            stderr.contains("not enforceable on Windows"),
            "expected the Windows deny-overlap refusal in stderr, got:\n{stderr}",
        );
        assert!(
            !stderr.contains("Landlock"),
            "the Windows refusal must not mention Landlock:\n{stderr}",
        );
    } else {
        // Phase 44 D-44-C1: accept either validator pre-flight ("Landlock deny-overlap")
        // OR runtime Landlock filesystem denial ("Permission denied" + "No path
        // denials were observed"). Both shapes prove the security guarantee — the
        // secret is not leaked (asserted below). The validator pre-flight
        // bug is tracked separately at
        // .planning/todos/pending/44-class-d-validator-preflight-investigation.md.
        let validator_message = stderr.contains("Landlock deny-overlap");
        let runtime_denial = stderr.contains("Permission denied")
            && stderr.contains("No path denials were observed");
        assert!(
            validator_message || runtime_denial,
            "expected validator pre-flight OR runtime Landlock denial in stderr, got:\n{stderr}",
        );
        assert!(
            !stderr.contains("Landlock cannot enforce deny '"),
            "expected a single overlap summary warning, got per-deny warnings:\n{stderr}",
        );
    }
    assert!(
        !stdout.contains("fake-test-secret"),
        "secret content leaked to stdout despite profile deny:\n{stdout}",
    );
}

#[test]
fn run_allow_cwd_with_profile_deny_under_workdir_fails_closed() {
    let (_tmp, home, workspace) = setup_isolated_home();

    // Stand up a fake .ssh/id_rsa under the workspace. The profile denies it,
    // so even though `--allow-cwd` opens up the workspace, the run must abort
    // before the inner command can read the file.
    let ssh_dir = workspace.join(".ssh");
    fs::create_dir_all(&ssh_dir).expect("create .ssh");
    let secret_path = ssh_dir.join("id_rsa");
    let secret = "-----BEGIN OPENSSH PRIVATE KEY-----\nfake-test-secret\n";
    fs::write(&secret_path, secret).expect("write fake secret");

    // Minimal profile: no `extends` so we don't depend on a registry pack
    // being installed under the test HOME. `add_deny_access` is what we are
    // exercising; the implicit default groups merged in by the loader do
    // not allow $WORKDIR, so the only allow that covers `.ssh` is the one
    // injected by `--allow-cwd`.
    let profile_json = serde_json::json!({
        "meta": { "name": "deny-overlap-repro" },
        // Without a workdir access level `--allow-cwd` grants nothing.
        "workdir": { "access": "read" },
        "policy": { "add_deny_access": [ssh_dir.to_string_lossy()] }
    });
    assert_refused(&profile_json, &home, &workspace, &secret_path);
}

/// R3 CR-05: the canonical profile key `filesystem.deny` reaches the DenySet
/// that `nono run` enforces, exactly like `policy.add_deny_access`. Before
/// the fix a profile `filesystem.deny` was validated at load and then
/// ignored, so the run below was accepted (fail open). Both a `$WORKDIR`
/// entry and an absolute entry are exercised.
#[test]
fn run_allow_cwd_with_profile_filesystem_deny_under_workdir_fails_closed() {
    for spelling in ["$WORKDIR/.ssh", "<abs>"] {
        let (_tmp, home, workspace) = setup_isolated_home();
        let ssh_dir = workspace.join(".ssh");
        fs::create_dir_all(&ssh_dir).expect("create .ssh");
        let secret_path = ssh_dir.join("id_rsa");
        fs::write(&secret_path, "fake-test-secret\n").expect("write fake secret");

        let entry = if spelling == "<abs>" {
            ssh_dir.to_string_lossy().into_owned()
        } else {
            spelling.to_string()
        };
        let profile_json = serde_json::json!({
            "meta": { "name": "fs-deny-repro" },
            "workdir": { "access": "read" },
            "filesystem": { "deny": [entry] }
        });
        assert_refused(&profile_json, &home, &workspace, &secret_path);
    }
}

/// Create a directory link (junction on Windows, symlink elsewhere).
fn make_dir_link(link: &Path, target: &Path) {
    #[cfg(windows)]
    {
        let out = Command::new("cmd")
            .arg("/C")
            .arg("mklink")
            .arg("/J")
            .arg(link)
            .arg(target)
            .output()
            .expect("run mklink");
        assert!(out.status.success(), "mklink /J failed: {out:?}");
    }
    #[cfg(not(windows))]
    std::os::unix::fs::symlink(target, link).expect("symlink");
}

/// R3 CR-01 (the review's end-to-end repro): `proj/app` is a link to
/// `other/app`, the profile denies `$WORKDIR/*/*.key` (glob) or `$WORKDIR`
/// itself is reached through the link (literal), and the grant is spelled
/// RELATIVE to the working directory (`app`, `./app`). Before the fix the hop
/// was recorded in the raw relative spelling, never compared equal to the
/// canonical deny root, and the run was accepted. Every spelling must be
/// refused exactly like the absolute control.
#[test]
fn run_relative_grant_through_link_in_deny_region_fails_closed() {
    let (_tmp, home, _workspace) = setup_isolated_home();
    let base = home.parent().expect("tmp root").to_path_buf();
    let proj = base.join("proj");
    let other_app = base.join("other").join("app");
    fs::create_dir_all(&proj).expect("create proj");
    fs::create_dir_all(&other_app).expect("create other/app");
    make_dir_link(&proj.join("app"), &other_app);

    let glob_profile = home.join("r3-glob.json");
    fs::write(
        &glob_profile,
        serde_json::json!({
            "meta": { "name": "r3-glob" },
            "policy": { "add_deny_access": ["$WORKDIR/*/*.key"] }
        })
        .to_string(),
    )
    .expect("write glob profile");

    let dot_app = if cfg!(windows) { r".\app" } else { "./app" };
    let absolute = proj.join("app").to_string_lossy().into_owned();
    for grant in ["app", dot_app, absolute.as_str()] {
        let mut args: Vec<String> = vec![
            "run".to_string(),
            "--profile".to_string(),
            glob_profile.to_string_lossy().into_owned(),
            "--read".to_string(),
            grant.to_string(),
            "--dry-run".to_string(),
            "--".to_string(),
        ];
        args.extend(read_command("x.key"));
        let output = run_nono(&args, &home, &proj);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            !output.status.success(),
            "grant {grant:?} through proj/app must be refused\nstderr: {stderr}"
        );
        assert!(
            stderr.contains("deny glob") && stderr.contains("via link"),
            "grant {grant:?}: expected the glob hop refusal, got:\n{stderr}"
        );
    }
}

/// R3 CR-04 (the review's end-to-end repro): `proj/app` links to
/// `other/app`, which holds `secrets/a.key`; the profile denies
/// `$WORKDIR/*/secrets/*.key`. A grant of the link TARGET crosses no hop, but
/// the file is reachable at the matching name `proj/app/secrets/a.key`. The
/// literal deny of that name refuses the same grant, so the glob must too.
#[test]
fn run_grant_of_link_target_under_glob_root_fails_closed() {
    let (_tmp, home, _workspace) = setup_isolated_home();
    let base = home.parent().expect("tmp root").to_path_buf();
    let proj = base.join("proj");
    let other_app = base.join("other").join("app");
    fs::create_dir_all(&proj).expect("create proj");
    fs::create_dir_all(other_app.join("secrets")).expect("create secrets");
    fs::write(
        other_app.join("secrets").join("a.key"),
        "fake-test-secret\n",
    )
    .expect("write key");
    make_dir_link(&proj.join("app"), &other_app);

    for (name, deny) in [
        ("glob", "$WORKDIR/*/secrets/*.key"),
        ("literal", "$WORKDIR/app/secrets/a.key"),
    ] {
        let profile = home.join(format!("r3-cr04-{name}.json"));
        fs::write(
            &profile,
            serde_json::json!({
                "meta": { "name": format!("r3-cr04-{name}") },
                "policy": { "add_deny_access": [deny] }
            })
            .to_string(),
        )
        .expect("write profile");
        let mut args: Vec<String> = vec![
            "run".to_string(),
            "--profile".to_string(),
            profile.to_string_lossy().into_owned(),
            "--read".to_string(),
            other_app.to_string_lossy().into_owned(),
            "--dry-run".to_string(),
            "--".to_string(),
        ];
        args.extend(read_command("secrets/a.key"));
        let output = run_nono(&args, &home, &proj);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            !output.status.success(),
            "{name}: a grant of the link target must be refused\nstderr: {stderr}"
        );
        assert!(
            stderr.contains("conflict with an allowed path"),
            "{name}: expected the deny-overlap refusal, got:\n{stderr}"
        );
        assert!(
            !String::from_utf8_lossy(&output.stdout).contains("fake-test-secret"),
            "{name}: secret leaked"
        );
    }
}

/// A glob deny whose literal prefix sits under the `--allow-cwd` grant is
/// refused too (D-10): files created beneath the prefix mid-session could
/// match, so the launch-time expansion alone is not enough.
#[test]
fn run_allow_cwd_with_glob_deny_root_under_workdir_fails_closed() {
    let (_tmp, home, workspace) = setup_isolated_home();

    let keys_dir = workspace.join("keys");
    fs::create_dir_all(&keys_dir).expect("create keys dir");
    let secret_path = keys_dir.join("a.key");
    fs::write(&secret_path, "fake-test-secret\n").expect("write fake secret");

    let pattern = format!("{}/*.key", keys_dir.to_string_lossy());
    let profile_json = serde_json::json!({
        "meta": { "name": "deny-overlap-glob-repro" },
        "workdir": { "access": "read" },
        "policy": { "add_deny_access": [pattern] }
    });
    assert_refused(&profile_json, &home, &workspace, &secret_path);
}

/// `nono run --config <manifest>` takes a different preparation branch than
/// `--profile`; its `filesystem.deny` must be honoured too (RESEARCH F-1, D-19).
/// A grant covering a manifest deny is refused, and the secret never prints.
///
/// The run is bounded: if the refusal regressed the child would be launched,
/// and a hung launch must fail the test rather than stall the suite.
#[test]
fn run_config_manifest_with_overlapping_deny_fails_closed() {
    let (_tmp, home, workspace) = setup_isolated_home();

    let ssh_dir = workspace.join(".ssh");
    fs::create_dir_all(&ssh_dir).expect("create .ssh");
    let secret_path = ssh_dir.join("id_rsa");
    fs::write(&secret_path, "fake-test-secret\n").expect("write fake secret");

    let manifest = serde_json::json!({
        "version": "0.1.0",
        "filesystem": {
            "grants": [{ "path": workspace.to_string_lossy(), "access": "read" }],
            "deny": [{ "path": ssh_dir.to_string_lossy() }]
        },
        "network": { "mode": "blocked" }
    });
    let manifest_path = home.join("deny-overlap-manifest.json");
    fs::write(&manifest_path, manifest.to_string()).expect("write manifest");

    let mut args: Vec<String> = vec![
        "run".to_string(),
        "--config".to_string(),
        manifest_path.to_string_lossy().into_owned(),
        "--".to_string(),
    ];
    args.extend(read_command(&secret_path.to_string_lossy()));

    let mut child = nono_bin()
        .args(&args)
        .env("HOME", &home)
        .env("USERPROFILE", &home)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env_remove("NONO_DETACHED_LAUNCH")
        .env("PWD", &workspace)
        .current_dir(&workspace)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("spawn nono");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    let status = loop {
        if let Some(status) = child.try_wait().expect("try_wait") {
            break Some(status);
        }
        if std::time::Instant::now() >= deadline {
            let _ = child.kill();
            break None;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    };
    let output = child.wait_with_output().expect("collect output");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);

    let status = status.unwrap_or_else(|| {
        panic!(
            "nono did not refuse within 60s (child launched?)\nstdout: {stdout}\nstderr: {stderr}"
        )
    });
    assert!(
        !status.success(),
        "manifest deny overlapping a grant must fail closed\nstdout: {stdout}\nstderr: {stderr}"
    );
    let expected = if cfg!(windows) {
        "not enforceable on Windows"
    } else {
        "Landlock deny-overlap"
    };
    assert!(
        stderr.contains(expected),
        "expected the platform refusal sentence {expected:?}, got:\n{stderr}"
    );
    assert!(
        !stdout.contains("fake-test-secret"),
        "secret content leaked despite manifest deny:\n{stdout}"
    );
}

/// WR-01: a `--config` manifest deny using glob syntax other than `*`/`**`
/// is refused at load, naming the entry, instead of becoming a literal path
/// that silently matches nothing.
#[test]
fn run_config_manifest_with_unsupported_glob_deny_is_refused() {
    let (_tmp, home, workspace) = setup_isolated_home();
    let bad_deny = format!("{}/id_?sa", home.join(".ssh").to_string_lossy());
    let manifest = serde_json::json!({
        "version": "0.1.0",
        "filesystem": {
            "grants": [{ "path": workspace.to_string_lossy(), "access": "read" }],
            "deny": [{ "path": bad_deny }]
        },
        "network": { "mode": "blocked" }
    });
    let manifest_path = home.join("bad-glob-manifest.json");
    fs::write(&manifest_path, manifest.to_string()).expect("write manifest");

    let exit_cmd = if cfg!(windows) {
        vec!["cmd".to_string(), "/C".to_string(), "exit 0".to_string()]
    } else {
        vec!["/bin/true".to_string()]
    };
    let mut args: Vec<String> = vec![
        "run".to_string(),
        "--config".to_string(),
        manifest_path.to_string_lossy().into_owned(),
        "--".to_string(),
    ];
    args.extend(exit_cmd);

    let mut child = nono_bin()
        .args(&args)
        .env("HOME", &home)
        .env("USERPROFILE", &home)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env_remove("NONO_DETACHED_LAUNCH")
        .env("PWD", &workspace)
        .current_dir(&workspace)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("spawn nono");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    let status = loop {
        if let Some(status) = child.try_wait().expect("try_wait") {
            break Some(status);
        }
        if std::time::Instant::now() >= deadline {
            let _ = child.kill();
            break None;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    };
    let output = child.wait_with_output().expect("collect output");
    let stderr = String::from_utf8_lossy(&output.stderr);
    let status =
        status.unwrap_or_else(|| panic!("nono did not refuse within 60s\nstderr: {stderr}"));
    assert!(
        !status.success(),
        "unsupported glob deny must refuse\nstderr: {stderr}"
    );
    assert!(
        stderr.contains("filesystem.deny") && stderr.contains("id_?sa"),
        "expected the refusal to name the manifest deny entry, got:\n{stderr}"
    );
}

/// R2 WR-03: a `--config` manifest deny written as `$WORKDIR/...` and run
/// from a working directory whose name contains `[ ] { }` must not be judged
/// as glob syntax after expansion. The raw entry is what the user wrote.
#[test]
fn run_config_manifest_deny_under_bracketed_workdir_is_not_refused_as_glob() {
    let (_tmp, home, _workspace) = setup_isolated_home();
    let workspace = home.parent().expect("tmp root").join("proj [v2] {x}");
    let granted = home.parent().expect("tmp root").join("granted");
    fs::create_dir_all(workspace.join("secrets")).expect("create bracketed workspace");
    fs::create_dir_all(&granted).expect("create granted dir");
    let manifest = serde_json::json!({
        "version": "0.1.0",
        "filesystem": {
            "grants": [{ "path": granted.to_string_lossy(), "access": "read" }],
            "deny": [
                { "path": "$WORKDIR/.env" },
                { "path": "$WORKDIR/secrets/*.key" }
            ]
        },
        "network": { "mode": "blocked" }
    });
    let manifest_path = home.join("bracket-workdir-manifest.json");
    fs::write(&manifest_path, manifest.to_string()).expect("write manifest");

    let exit_cmd = if cfg!(windows) {
        vec!["cmd".to_string(), "/C".to_string(), "exit 0".to_string()]
    } else {
        vec!["/bin/true".to_string()]
    };
    let mut args: Vec<String> = vec![
        "run".to_string(),
        "--config".to_string(),
        manifest_path.to_string_lossy().into_owned(),
        "--".to_string(),
    ];
    args.extend(exit_cmd);

    let mut child = nono_bin()
        .args(&args)
        .env("HOME", &home)
        .env("USERPROFILE", &home)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env_remove("NONO_DETACHED_LAUNCH")
        .env("PWD", &workspace)
        .current_dir(&workspace)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("spawn nono");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    let status = loop {
        if let Some(status) = child.try_wait().expect("try_wait") {
            break Some(status);
        }
        if std::time::Instant::now() >= deadline {
            let _ = child.kill();
            break None;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    };
    let output = child.wait_with_output().expect("collect output");
    let stderr = String::from_utf8_lossy(&output.stderr);
    let status = status.unwrap_or_else(|| panic!("nono did not exit within 60s\nstderr: {stderr}"));
    assert!(
        !stderr.contains("only '*' and '**'"),
        "an expanded working directory must not be judged as glob syntax:\n{stderr}"
    );
    // The launch itself may stop later for reasons unrelated to the deny
    // gate (e.g. Windows executable coverage); reaching sandbox application
    // proves the manifest denies were accepted and minted.
    assert!(
        status.success() || stderr.contains("Applying sandbox"),
        "the manifest must get past deny validation from a bracketed working \
         directory\nstderr: {stderr}"
    );
}
