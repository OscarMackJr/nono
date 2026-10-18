# Phase 124: Unix-Tier Security Parity - Pattern Map

**Mapped:** 2026-10-18
**Files analyzed:** 17 (new/modified)
**Analogs found:** 17 / 17 (3 are in-file analogs; 1 new module has only an upstream reference)

Line numbers below were read from the tree this session unless marked "(RESEARCH)", which means taken from 124-RESEARCH.md and not re-read.

## File Classification

| New/Modified File | Role | Data Flow | Closest Analog | Match |
|---|---|---|---|---|
| `crates/nono-cli/src/policy.rs` (deny closure -> `emit_macos_deny_rules_for_path`, `escape_seatbelt_regex_path`, bypass rules, #1657 unlink) | policy/utility | transform (string rules) | same file :775-797, :409 | exact |
| `crates/nono-cli/src/protected_paths.rs` (`emit_deny_rules_for_path`) | policy/utility | transform | same file :221-231 | exact |
| `crates/nono/src/sandbox/macos.rs` (platform-rule ordering, #1539, #1637) | service (profile generator) | transform | same file :339, :746-754 | exact |
| network-platform-rule partition helper (new, no cfg) | utility | transform | `cfg!(target_os)` pattern, policy.rs:773 | role-match |
| `crates/nono-cli/src/capability_ext.rs` (`regex_escape_path`, snapshot threading) | service | transform | macos.rs:339 escaper; callers :716-1136 | role-match |
| `crates/nono-cli/tests/socket_access_run.rs` (UNIXP-01 integration tests) | test | request-response (spawn + connect) | same file :195-240 | exact |
| `crates/nono-cli/src/dynamic_tokens.rs` | service | request-response (spawn git, parse stdout) | same file :83-98, :349-374 | exact |
| `crates/nono-cli/src/hook_integrity.rs` (non-test constructor + `extend`) | utility | transform | same file :44-99 | exact |
| `crates/nono/src/sandbox/linux.rs` (arch guard, TcpOnly filter, builders) | service | transform (BPF) | `build_seccomp_block_network_filter` :1848 | exact |
| `crates/nono-cli/src/execution_runtime.rs` (#1631 arm) | config/runtime | request-response | same file :442-470 (RESEARCH) | exact |
| `crates/nono-cli/src/exec_strategy.rs` (`SupervisorConfig` fields) | model | n/a | `proxy_bind_ports` :423 | exact |
| `crates/nono-cli/src/exec_strategy/supervisor_linux.rs` (`decide_network_notification`) | service | event-driven (seccomp notify) | same file :678-760 | exact |
| `crates/nono-cli/src/supervised_runtime.rs` (populate ports) | service | request-response | `proxy_bind_ports` populate :~453 | exact |
| `crates/nono-cli/src/proxy_runtime.rs` (:~641 characterization test only) | test | transform | existing exact-path deny | exact |
| `124-UNIXP03-DISPOSITIONS.md` (new doc) | doc | n/a | `122-NETH05-DISPOSITIONS.md` | exact |
| `124-PERTURBATION-EVIDENCE.md`, `124-HUMAN-UAT.md` (new docs) | doc | n/a | `123-PERTURBATION-EVIDENCE.md` | exact |
| `crates/nono-cli/src/dynamic_tokens.rs` unit tests (fixtures) | test | transform | existing tests :535-858 | exact |

## Pattern Assignments

### UNIXP-01: `policy.rs` deny closure -> shared `emit_macos_deny_rules_for_path`

**Analog:** `crates/nono-cli/src/policy.rs` lines 772-797 (the code being replaced).

**Current core pattern** (policy.rs:773-797). This is the GHSA-q7m6 bug; the comment at :792-794 is deleted with the fix:
```rust
if cfg!(target_os = "macos") {
    let emit_deny_rules = |p: &Path, caps: &mut CapabilitySet| -> Result<()> {
        let escaped = escape_seatbelt_path(path_to_utf8(p)?)?;
        let filter = if p.exists() && p.is_file() {          // -> exists && !is_dir()
            format!("literal \"{}\"", escaped)
        } else {
            format!("subpath \"{}\"", escaped)
        };
        caps.add_platform_rule(format!("(allow file-read-metadata ({}))", filter))?;
        caps.add_platform_rule(format!("(deny file-read-data ({}))", filter))?;
        caps.add_platform_rule(format!("(deny file-write* ({}))", filter))?;
        caps.add_platform_rule(format!("(deny network-outbound (path \"{}\"))", escaped))?; // -> path|subpath
        Ok(())
    };
```
**Target shape:** a free fn `emit_macos_deny_rules_for_path(p, caps)` WITHOUT `#[cfg(target_os)]`, called from the `cfg!(target_os = "macos")` branch (RESEARCH Pattern 2) so it is unit-testable on Windows. Leaf = `exists && !is_dir()` gets `path` for network, dir or missing gets `subpath`. Update the doc comment at ~:710 that also says `(path ...)`.

**Mirror (D-04):** `protected_paths.rs:221-231`. It emits no network rule today and always uses `subpath`:
```rust
#[cfg(target_os = "macos")]
#[allow(dead_code)]
fn emit_deny_rules_for_path(path: &Path, caps: &mut CapabilitySet) -> Result<()> {
    let escaped = crate::policy::escape_seatbelt_path(crate::policy::path_to_utf8(path)?)?;
    let filter = format!("subpath \"{}\"", escaped);
    caps.add_platform_rule(format!("(allow file-read-metadata ({}))", filter))?;
    ...
```
D-16: route through the shared fn, keep `allow(dead_code)` on `emit_protected_root_deny_rules`, do NOT claim protected roots now block sockets. Add a characterization test that it emits a `subpath` network deny.

**Test assertion pattern:** tighten the existing unit test near policy.rs:~2051 to assert `subpath` vs `path` text; copy the existing tests' construction of a `CapabilitySet` and inspect `caps.platform_rules()`.

**Also keep:** the PROF-04 no-op branch in `apply_deny_overrides` (:~917-1000). `apply_deny_overrides` filter selection at ~:1031 uses `op.exists() && op.is_file()`, which is a mirror of the leaf rule, so change it to `!is_dir()` and assert the same rule.

---

### UNIXP-01/03: Seatbelt regex escapers (three mirrors, one corpus; D-14, D-23)

**Analog (the correct one):** `crates/nono/src/sandbox/macos.rs:339-364`. It rejects control chars and escapes `"`:
```rust
fn regex_escape_path_for_seatbelt(path: &str) -> Result<String> {
    for c in path.chars() {
        if c.is_control() {
            return Err(NonoError::SandboxInit(format!(
                "path contains control character 0x{:02X}: {}", c as u32, path)));
        }
    }
    let mut result = String::with_capacity(path.len() * 2);
    for c in path.chars() {
        match c {
            '.' | '+' | '*' | '?' | '(' | ')' | '{' | '}' | '|' | '^' | '$' => {
                result.push('['); result.push(c); result.push(']');
            }
            '[' | ']' => { result.push('\\'); result.push('\\'); result.push(c); }
            // `\`: needs double escaping ...
```

**Defective mirror to fix:** `crates/nono-cli/src/capability_ext.rs:464-476`. No `"` escape, no control-char rejection, returns `String` (no error path):
```rust
fn regex_escape_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len() + 8);
    for c in path.chars() {
        match c {
            '.' | '+' | '*' | '?' | '(' | ')' | '[' | ']' | '{' | '}' | '|' | '^' | '$' | '\\' => {
                out.push('\\'); out.push(c);
            }
            _ => out.push(c),
        }
    }
    out
}
```
Class fix: make it `Result<String>` (fatal on control char, D-02), escape `"`. New `policy.rs::escape_seatbelt_regex_path` (ported from upstream d34f7a28:policy.rs:599) lands in the UNIXP-01 plan, an earlier wave than #1657. One shared corpus (`"`, `\`, `)` `(`, `#`, newline, regex metachars) is run against all three; `"`-escape semantics inside `#"..."` are [ASSUMED] (A1), so macOS HUMAN-UAT applies a profile with a `"` path.

---

### `macos.rs` `generate_profile`: network platform rules after the network section (D-08, D-22)

**Analog:** `crates/nono/src/sandbox/macos.rs:746-754`, the loop to split:
```rust
// SECURITY: Platform deny rules are placed AFTER write rules (last-match-wins ...
for rule in caps.platform_rules() {
    profile.push_str(rule);
    profile.push('\n');
}
// Network rules
```
Change: emit only `!is_network_platform_rule(rule)` here; after the network section (~:836) emit the network ones, then `emit_macos_socket_bypass_rules` output. Port `is_network_platform_rule` + a `partition_platform_rules` helper from upstream d34f7a28 into a module with NO `cfg(target_os)` (whole `macos.rs` is cfg-gated at sandbox/mod.rs:16) so the partition test runs on Windows. Add (a) a macOS-only profile-text test asserting grant < deny < bypass (portable from upstream `test_generate_profile_socket_deny_and_bypass_follow_socket_grant`), and (b) a source-scan test pinning emit order (Phase 123 precedent). Existing tests at macos.rs :1023, :1047, :1180, :2025 use file rules and stay green.

**#1539 (D-13d)** mirror sites: `macos.rs:252-282 has_explicit_keychain_db_access` and `policy.rs:~835-869 apply_macos_keychain_db_exception`. Both need `CapabilitySource::is_user_intent` (capability.rs:32) and a "directory grant covers keychain DB" check. Extract a pure predicate so a host-runnable test exists. Tests reading `HOME` must save/restore.

---

### `socket_access_run.rs` (test, UNIXP-01 integration; D-10)

**Analog:** `crates/nono-cli/tests/socket_access_run.rs:195-240` (`filesystem_deny_blocks_unix_socket_connect_on_macos`). Copy its skeleton and swap the denied target for the parent directory:
```rust
#[test]
#[cfg(target_os = "macos")]
fn filesystem_deny_blocks_unix_socket_connect_on_macos() {
    if !python3_available() { eprintln!("skipping: python3 not available"); return; }
    let (_tmp, home, workspace) = setup_isolated_home("macos-socket-deny");
    let sock_tmp = short_tempdir();
    let socket_path = sock_tmp.path().join("d.sock");
    let _listener = UnixListener::bind(&socket_path).expect("bind test socket");
    let profile_path = home.join("macos-socket-deny.json");
    fs::write(&profile_path, format!(r#"{{"meta":{{"name":"..."}},"workdir":{{"access":"readwrite"}},"filesystem":{{"deny":["{socket_arg}"]}}}}"#))...
    let output = run_nono(&["run","--profile",&profile_path.to_string_lossy(),"--","python3","-c",&py_script], &home, &workspace);
```
New tests: `filesystem_directory_deny_blocks_nested_unix_socket_connect_on_macos` (deny = `sock_tmp.path()`) and the bypass test. File is `#![cfg(any(linux, macos))]`; macOS result goes to 124-HUMAN-UAT.md, NOT recorded verified (D-06). Linux container has no python3, so no Linux python test may be counted.

**D-11 ALREADY SAFE:** proxy_runtime.rs:~641 stays exact `path`; add a characterization test (RED exception).

---

### UNIXP-02: `dynamic_tokens.rs` (service, spawn + parse)

**Analog (spawn site to harden):** dynamic_tokens.rs:83-98. Six bare `Command::new("git")` production sites (:84, :204, :249, :292, RESEARCH):
```rust
fn git_toplevel(cwd: Option<&Path>) -> Option<PathBuf> {
    let mut cmd = Command::new("git");
    cmd.args(["rev-parse", "--show-toplevel"]);
    if let Some(d) = cwd { cmd.current_dir(d); }
    let output = cmd.output().ok()?;
```
Fix per D-20: one `git_command()` helper used by all sites: resolve once with `which::which_in("git", filtered_supervisor_PATH, "/")` (absolute entries only; also drop PATH entries `HookWriteScope::pin_requirement` says are writable), reject non-absolute result, `env_remove` all `GIT_*` BEFORE any `.env()` (the test seam `read_paths_with_global` at :292-300 sets `GIT_CONFIG_GLOBAL`/`GIT_CONFIG_SYSTEM`). Only precedent for `which`: exec_strategy.rs:151 (`which = "8"`, nono-cli/Cargo.toml:60). No Unix absolute-binary helper exists.

**Parser to gate (D-12a/D-18/D-19):** `parse_paths_from_stdout` at :349-374:
```rust
pub(super) fn parse_paths_from_stdout(stdout: &str) -> GitConfigPaths {
    const FILE_PATH_KEYS: &[&str] = &["core.attributesfile","core.excludesfile","commit.template"];
    const DIR_PATH_KEYS: &[&str] = &["core.hookspath"];
    const TRUSTED_SCOPES: &[&str] = &["global", "system"];
    ...
    for line in stdout.lines() {
        let Some((scope, after_scope)) = line.split_once('\t') else { continue; };
        if !TRUSTED_SCOPES.contains(&scope) { continue; }
        let Some((origin, rest)) = after_scope.split_once('\t') else { continue; };
        if let Some(raw_path) = origin.strip_prefix("file:") {
```
Add a write-scope parameter. Upstream 1a089f84 `continue`s before FILE/DIR/include classification when the ORIGIN file is writable; the origin file itself is still recorded in `files`. Thread it via `dispatch_token` (:422) and `expand_dynamic_tokens` (:~441). Keep `unquote_origin_path` (:318, fork-only) and the :1-16 reconciliation note (update it). Drop = `warn!` with token + reason, not fatal, but for deny lists KEEP + warn (D-18).

**7cwr post-resolution check (D-12c):** pure fn over `(workdir, resolved)` comparing canonical results against the canonical workdir's toplevel, not against the same planted `.git` pointer; allow only if `<common>/worktrees/*/gitdir` backlinks to the workdir. Unit-testable on Windows.

**Writable-origin predicate (analog `hook_integrity.rs:44-99`):**
```rust
pub(crate) struct HookWriteScope { roots: Vec<PathBuf> }
pub(crate) fn from_capabilities(workdir: &Path, caps: &CapabilitySet) -> Self { ... Write|ReadWrite caps, resolved + original ... }
#[cfg(test)]
pub(crate) fn from_roots(roots: &[&Path]) -> Self { ... }          // make non-test (pub(crate)) + add `extend`
pub(crate) fn pin_requirement(&self, script: &Path) -> PinRequirement { // NotRequired | UnderWritableRoot | Undetermined(String)
    let trail = match resolution_trail(script) { Ok(t) => t, Err(why) => return PinRequirement::Undetermined(why) };
```
`Undetermined` is treated as writable (D-12b). `mod hook_integrity;` is unconditional (main.rs:44) so it builds and tests on Windows. Assert ONE rule at both call sites (D-04).

**Caller threading (capability_ext.rs, RESEARCH line numbers):** compute the snapshot ONCE at top of `from_profile` (:~688) after `resolve_groups`, before :716; thread to `expand_dynamic_tokens` at :716, :733, :767, :784, :800, :813, :1035 (deny: keep+warn), :1136 (bypass: drop). Snapshot per D-19: workdir + CLI grants (`add_cli_overrides` ~:1018) + `policy.add_allow_*` + non-config token outputs in write lists (`@git:toplevel-parent`); bounded fixed point (cap 4, fail closed). The non-Unix stub at capability_ext.rs:26 stays.

**Test-fixture fallout:** tests at dynamic_tokens.rs :535, :550, :578, :599, :684, :858 use `/home/u/.gitconfig` origins that become "Undetermined = writable". Rewrite to real `tempfile` files, or inject a stub predicate for pure-parse tests with at least one real-file keep and one real-file drop test.

---

### UNIXP-03 Linux: `linux.rs` arch guard and builders (D-12, D-13, D-17, D-21)

**Analog:** `build_seccomp_block_network_filter`, linux.rs:1848-1890, a fixed-size `[SockFilterInsn; N]` array:
```rust
fn build_seccomp_block_network_filter() -> [SockFilterInsn; 10] {
    let errno_ret = SECCOMP_RET_ERRNO | (libc::EPERM as u32);
    [
        SockFilterInsn { code: BPF_LD | BPF_W | BPF_ABS, jt: 0, jf: 0, k: SECCOMP_DATA_NR_OFFSET },
        SockFilterInsn { code: BPF_JMP | BPF_JEQ | BPF_K, jt: 4, jf: 0, k: SYS_SOCKET as u32 },
        ...
        SockFilterInsn { code: BPF_RET | BPF_K, jt: 0, jf: 0, k: SECCOMP_RET_ALLOW },
        SockFilterInsn { code: BPF_RET | BPF_K, jt: 0, jf: 0, k: errno_ret },
```
New `mod arch_guard` with `ArchGuarded<T>` + `prepend_seccomp_arch_guard::<N, M>` (const-assert `M == N + 6`) copied from `git show 5be192ad`; constants next to the BPF block (:1601-1611): `BPF_JSET=0x40`, `SECCOMP_DATA_ARCH_OFFSET=4`, `X32_SYSCALL_BIT=0x4000_0000`, `NATIVE_AUDIT_ARCH` per `cfg(target_arch)` (x86_64 `0xc000_003e`, aarch64 `0xc000_00b7`; any other arch must fail to compile). Install fns take only `&ArchGuarded<_>`, so an unguarded filter is a compile error.

**Builder inventory (only SockFprog sites in workspace; port by enumerating these, not upstream's list):** inline openat notify in `install_seccomp_notify` :1728-1840 (mismatch ALLOW); block-network :1848 (EPERM); proxy :2493 (EACCES); af_unix :2729 (EACCES); **fork-only** `build_seccomp_af_unix_nogrant_filter` :2847 (EPERM); installers :1921, :2807, :2828, :2909 (called from exec_strategy.rs:1629), funnel `install_seccomp_notify_filter` :2948; `probe_seccomp_block_network_support` :1966. New: `build_seccomp_tcp_only_network_filter` (29 insns) and extracted `build_seccomp_openat_notify_filter`. Wire the baseline in `apply_with_abi_inner` after the BlockAll fallback (~:1183-1192): Blocked => BlockAll/TcpOnly, ProxyOnly => TcpOnly; skip `PreparedLandlockSandbox` and `*_raw`.

**Tests:** replace `test_bpf_filter_instruction_count` (:4057; retypes the filter inline, never calls a builder). One table test enumerating ALL builders asserting the per-builder mismatch action (test the TABLE; the openat filter ALLOWs). Add a small test-only `evaluate_static_bpf_with_arch` interpreter (from 291fdb2f) so no seccomp privilege is needed. Index/length updates: :4096 (10->16), :4634 (23->29, indexes shift +6), :4668, :4681 (8->14), :4706 (6->12). Runtime fork tests (:4853, :5040, :5271) self-skip if install fails. No python in Linux tests. Linux-only; runs under `cross test`, not on this host.

---

### #1631 / #2042: runtime plumbing

**#1631 (`execution_runtime.rs:~442-470`):** change only the `else if needs_proxy { !detect_abi().has_network() }` arm to `true`; WSL2 branch untouched. Side effects (RESEARCH): flips `needs_child_ipc` (exec_strategy.rs:772-776) and `linux_network_notify_mode` (supervised_runtime.rs:462); rewrite `test_supervisor_loop_proxy_only_v4_no_deadlock` (exec_strategy.rs:~5794) which documents the old invariant.

**#2042 analog:** `proxy_bind_ports` in `SupervisorConfig` (exec_strategy.rs:423, `#[cfg(target_os = "linux")]`) and its check at supervisor_linux.rs:748-759:
```rust
let allowed = config.proxy_bind_ports.contains(&port) ...
    port, config.proxy_bind_ports, config.proxy_bind_port_ranges
```
Add `proxy_connect_ports` / `proxy_connect_port_ranges` the same way; populate in supervised_runtime.rs:~453 with `caps.localhost_ports().to_vec()` / `caps.localhost_port_ranges().to_vec()`; extend `proxy_bind_ports` with `caps.localhost_ports()` (D-21); keep the `is_loopback` conjunct. `SupervisorConfig` is constructed at 13 sites (10 in exec_strategy.rs tests ~5510-6249, 2 in supervisor_linux.rs tests, 1 production), so all need the new fields. Test helper `make_config` at supervisor_linux.rs:1623-1659 is the pattern for connect-arm tests.

## Shared Patterns

### Testable seam without `cfg(target_os)` attributes
**Source:** `policy.rs:773` and `:1066` (`if cfg!(target_os = "macos")`).
**Apply to:** `emit_macos_deny_rules_for_path`, `emit_macos_socket_bypass_rules`, `socket_bypass_intersection`, `escape_seatbelt_regex_path`, `is_network_platform_rule`, keychain predicate. Define without cfg attributes, reference via `cfg!()` so they are not dead code, unit-test on Windows. `UnixSocketCapability`, `SocketScope`, `covers()` (capability.rs:247, :297, :498) are cross-platform.

### Fail-closed errors, no unwrap
**Source:** `macos.rs:339-347`: `NonoError::SandboxInit(format!(...))` returned via `?`. Malformed security entries are fatal and named (D-02); `#[allow(clippy::unwrap_used)]` only in tests.

### One classification rule asserted at every mirror (D-04)
Leaf rule `exists && !is_dir()`: policy.rs closure, protected_paths, apply_deny_overrides :~1031. Escaper: macos.rs, capability_ext.rs, policy.rs. Arch-mismatch action: the per-builder table. Writable origin: `HookWriteScope` at hook-pin and `@git:` sites.

### RED-first plus perturbation proof; evidence docs
**Source:** `.planning/phases/123-pack-profile-snapshot-and-audit-integrity/123-PERTURBATION-EVIDENCE.md` (format), `122-NETH05-DISPOSITIONS.md` (table format). Perturbations run sequentially, nothing edits `crates/` while one runs. ALREADY SAFE rows get characterization tests.

### Verification commands
`cargo test -p nono-sandbox-cli --bin nono dynamic_tokens::` (32 tests ran on Windows); `cross clippy --workspace --target x86_64-unknown-linux-gnu -- -D warnings -D clippy::unwrap_used`; `cargo-zigbuild clippy --workspace --target x86_64-apple-darwin --all-targets -- -D warnings -D clippy::unwrap_used` (SDKROOT unset); `cargo fmt --all -- --check`. Selectors must run >= 1 test. DCO sign-off on commits.

## No Analog Found

| File / piece | Role | Data Flow | Reason |
|---|---|---|---|
| `mod arch_guard` (`ArchGuarded`, `prepend_seccomp_arch_guard`) | utility | transform | No arch guard in fork; copy from upstream `git show 5be192ad` / 291fdb2f |
| `build_seccomp_tcp_only_network_filter` | service | transform | Not in fork; upstream 291fdb2f; structure copies `build_seccomp_block_network_filter` |
| Unix absolute-path `git` resolver | utility | request-response | Only `which::which` (exec_strategy.rs:151) exists; Windows broker locators don't apply; `sanitize_broker_path_for_binary` absent (deferred) |
| `emit_macos_socket_bypass_rules` / `socket_bypass_intersection` | utility | transform | Upstream d34f7a28 only; ports onto fork's `UnixSocketCapability`/`covers` |
| 7cwr post-resolution repo-membership check | utility | transform | Fork-original (ADAPTED vs upstream #1780) |

## Metadata

**Analog search scope:** crates/nono/src/sandbox, crates/nono-cli/src (policy, protected_paths, capability_ext, dynamic_tokens, hook_integrity, exec_strategy*), crates/nono-cli/tests.
**Files scanned:** ~12 read or grepped directly; remaining line facts from 124-RESEARCH.md (first 354 of 451 lines read; the unread tail is Validation Architecture and sources).
**Pattern extraction date:** 2026-10-18
