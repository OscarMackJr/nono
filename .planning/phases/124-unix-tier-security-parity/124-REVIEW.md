---
phase: 124-unix-tier-security-parity
reviewed: 2026-10-19T00:00:00Z
depth: standard
files_reviewed: 16
files_reviewed_list:
  - Cross.toml
  - crates/nono-cli/src/capability_ext.rs
  - crates/nono-cli/src/dynamic_tokens.rs
  - crates/nono-cli/src/exec_strategy.rs
  - crates/nono-cli/src/exec_strategy/supervisor_linux.rs
  - crates/nono-cli/src/execution_runtime.rs
  - crates/nono-cli/src/hook_integrity.rs
  - crates/nono-cli/src/policy.rs
  - crates/nono-cli/src/protected_paths.rs
  - crates/nono-cli/src/proxy_runtime.rs
  - crates/nono-cli/src/supervised_runtime.rs
  - crates/nono-cli/tests/socket_access_run.rs
  - crates/nono/src/sandbox/linux.rs
  - crates/nono/src/sandbox/macos.rs
  - crates/nono/src/sandbox/mod.rs
  - crates/nono/src/sandbox/seatbelt_rules.rs
findings:
  critical: 1
  warning: 3
  info: 2
  total: 6
status: issues_found
---

# Phase 124: Code Review Report

**Reviewed:** 2026-10-19
**Depth:** standard
**Files Reviewed:** 16
**Status:** issues_found

## Summary

Reviewed the diff 9b2c0c25..HEAD for all listed files. I traced the BPF programs by hand, checked the Seatbelt ordering and escaping, the ProxyOnly decision function, the dynamic-token write-scope gate, and the Cross.toml command chain.

Verified sound:
- **TCP-only baseline and arch guard:** All jump offsets in `build_seccomp_tcp_only_network_filter` resolve to the intended targets, and the instruction count is 23 + 6 = 29. The arch/x32 prologue (JEQ `jt:1`, JSET `jt:0/jf:1`) is correct. The socket type mask `0xf` strips `SOCK_CLOEXEC` and `SOCK_NONBLOCK`. `SYS_seccomp` is reachable only through `set_mode_filter(&ArchGuarded)`, and install failures are fatal.
- **ProxyOnly decision:** `is_loopback` is a mandatory conjunct for connect/sendto/sendmsg/sendmmsg. Port range bounds are inclusive and use `u16`, so there is no overflow.
- **Seatbelt:** Network platform rules are partitioned after the network section. `"` and control characters are handled by both escapers.
- **Keychain predicate:** It uses `is_user_intent` and `Path::starts_with`.
- **Cross.toml:** The `curl && sha256sum -c && tar` chain fails closed on a hash mismatch.
- **git spawning:** No bare `Command::new("git")` remains in production code. All remaining sites are in test modules.

One fail-open defect was found in the new GHSA-222m gate (CR-01). Three warnings and two info items follow.

## Critical Issues

### CR-01: Config-line injection defeats the agent-writable-origin gate (GHSA-222m bypass)

**File:** `crates/nono-cli/src/dynamic_tokens.rs:699, 785-849`
**Issue:** `run()` calls `git config --list --show-origin --show-scope` without `-z`, and `parse_paths_with_drops` trusts each stdout line independently. Git config values may legally contain `\n` and `\t` escapes. `git config --list` prints such values raw, so one config entry becomes several physical lines, and only the first carries the real scope/origin prefix.

A writable config file can contain an entry like `alias.x = "a\nglobal\tfile:/etc/gitconfig\tcore.hookspath=/home/victim/.ssh"`. The attacker-written continuation line parses as `scope=global`, `origin=file:/etc/gitconfig`, and `key=core.hookspath`. `/etc/gitconfig` is not agent-writable, so the origin verdict is `NotRequired` and the attacker-chosen path becomes a grant.

The writable file can be the repo-local `.git/config` (original 7cwr threat model). The `local` scope filter does not help, because the forged line carries its own `global` scope. The same applies to `include.path` targets and `core.excludesFile`. This defeats the origin gate the phase adds and also the pre-existing local-scope exclusion.
**Fix:** Parse the NUL-delimited form, where each entry is unambiguous, and verify the exact `-z` layout against the installed git. A sketch:
```rust
cmd.args(["config", "-z", "--list", "--show-origin", "--show-scope"]);
// -z output: <scope>\t<origin>\0<key>\n<value>\0 -- split on '\0' first,
// then on the first '\n' for key/value; never split values on '\n'/'\t'.
```
Add a regression test with a config value containing `\n` + `\t` that forges a `global` line from a writable origin, and assert it is dropped. As a defensive minimum, if `-z` is not adopted, reject any stdout line that does not begin with a known scope token followed by `\tfile:` or `\tcommand line:`. That is not sufficient on its own, because the forged line can be well formed.

## Warnings

### WR-01: `@git:toplevel` is not validated against `core.worktree` redirection

**File:** `crates/nono-cli/src/dynamic_tokens.rs:576-581, 906`
**Issue:** `@git:toplevel-parent` is checked with `validate_toplevel_ancestry`, and the code comment names `core.worktree` as the attack. `@git:toplevel` itself goes through `plain(git::read_toplevel(...))` with no check. A repo whose local config sets `core.worktree=/home/victim` makes `git rev-parse --show-toplevel` return that path, and a profile using `@git:toplevel` in a read/write list grants it. This is the same GHSA-7cwr class. D-12c lists only common-dir, worktree and toplevel-parent, but the token has the same exposure.
**Fix:** Return a `TokenOutcome` from `read_toplevel` and drop (via `redirect_drop("git:toplevel", ...)`) any toplevel for which `validate_toplevel_ancestry(workdir, toplevel)` fails, mirroring `read_toplevel_parent`.

### WR-02: Foreign-arch syscalls bypass the openat supervisor (trust/elevation mediation)

**File:** `crates/nono/src/sandbox/linux.rs` (`build_seccomp_openat_notify_filter`, `prepend_seccomp_arch_guard(filter, SECCOMP_RET_ALLOW)`)
**Issue:** D-17 makes the openat-notify filter ALLOW on arch mismatch or the x32 bit, so an i386 or x32 `openat` skips `SECCOMP_RET_USER_NOTIF` entirely. The stated justification is that Landlock still enforces the filesystem. Landlock does not enforce supervisor-side decisions: instruction-file trust interception and capability-elevation approvals are made on the notify path, and Landlock allows exactly the paths the interceptor is meant to gate. If the trust interceptor relies on this filter, a 32-bit static binary can read unsigned instruction files unmediated. The gap existed before this phase, so it is not a regression. The phase adds the arch check but deliberately leaves it open.
**Fix:** When `trust_interceptor` is active (or any supervisor-side deny is relied on), use `SECCOMP_RET_KILL_PROCESS` or `ERRNO` as the mismatch action. Otherwise, document in the disposition table that trust interception is not enforced for compat-ABI processes.

### WR-03: `unquote_origin_path` does not decode git's octal escapes, so non-ASCII paths fail

**File:** `crates/nono-cli/src/dynamic_tokens.rs:725-749`
**Issue:** With default `core.quotePath`, git C-quotes non-ASCII bytes in the origin as `\303\251`. The unquoter only handles `\\`, `\"`, `\n`, `\t`. Other escapes come out as a literal backslash plus digit, giving a nonexistent path. The writability check then returns `Undetermined`, which counts as writable, so every value from that file is withheld. This fails closed. The effect is that profiles on hosts with non-ASCII home paths silently lose `@git:*` grants, and the mangled path is pushed into `files`.
**Fix:** Decode `\NNN` octal bytes into a `Vec<u8>` and convert with `OsString::from_vec` on Unix. This becomes unnecessary if CR-01 is fixed with `-z`, because `-z` output is not quoted.

## Info

### IN-01: ProxyOnly `bind` has no loopback conjunct, and D-21 widens the bind port set

**File:** `crates/nono-cli/src/exec_strategy/supervisor_linux.rs:763-781`, `crates/nono-cli/src/supervised_runtime.rs:644-663`
**Issue:** `SYS_BIND` is allowed on any address when the port matches. `proxy_port_lists` now unions every discrete `--open-port` into `proxy_bind_ports`, so `bind(0.0.0.0:5432)` is permitted where only a loopback listener was probably intended. Landlock V4 also grants bind by port only, so this matches the platform floor.
**Fix:** Require `sockaddr.is_loopback` for bind, or record the behavior as accepted.

### IN-02: `#[allow(dead_code)]` retained on `emit_deny_rules_for_path`

**File:** `crates/nono-cli/src/protected_paths.rs:230-233`
**Issue:** CLAUDE.md discourages `#[allow(dead_code)]`. The function is now `pub(crate)`, has no cfg gate, and has no production caller. Its only user is a unit test, and the NOTE says the root chain is deliberately unwired (DEFER).
**Fix:** Keep the DEFER record, but track removal of the allow once the chain is wired. Alternatively gate the function with `#[cfg(test)]` until it has a caller.

---

_Reviewed: 2026-10-19_
_Reviewer: Claude (gsd-code-reviewer)_
_Depth: standard_
