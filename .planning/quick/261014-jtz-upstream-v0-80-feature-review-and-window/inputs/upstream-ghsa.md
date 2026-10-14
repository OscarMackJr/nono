===== GHSA-6542-g6qc-gj95
severity: medium
summary: Trust bundle entry with an unresolvable installed_path silently skips Sigstore verification
## Summary

`verify_stored_bundles` (`crates/nono-cli/src/profile_runtime.rs`) re-verifies each artifact in an installed pack against its stored `.nono-trust.bundle` Sigstore bundle, including a signer-identity pin from the lockfile. Each bundle entry carries an `installed_path` field naming where the artifact lives relative to the pack's install directory. If that path doesn't resolve to a file on disk, the loop treats the entry as nothing to verify and moves to the next one, returning success overall. The artifact-hash loop that runs earlier in `verify_profile_packs` computes its own path directly from the lockfile's artifact name and already requires that file to exist, so a missing path in the bundle loop specifically means the bundle's `installed_path` disagrees with the lockfile, either genuinely tampered with or simply pointing at the wrong file, and the artifact's Sigstore/signer verification is skipped while its SHA256 hash check (computed independently) still passes.

## Details

`crates/nono-cli/src/profile_runtime.rs`, `verify_stored_bundles` (pre-fix):

```rust
let artifact_path = install_dir.join(validate_bundle_relative_path(
    installed_path,
    artifact_name,
    pack_ref,
)?);
if !artifact_path.exists() {
    continue;
}
```

`validate_bundle_relative_path` rejects an absolute path or one with `..`/root components, but does not require `installed_path` to equal `artifact_name` or to match any path actually referenced by the lockfile's hash-verified artifact list. The earlier hash loop in `verify_profile_packs` computes its check path independently:

```rust
for (artifact_name, locked_artifact) in &locked_pkg.artifacts {
    let artifact_path = install_dir.join(artifact_name);
    if !artifact_path.exists() {
        return E
===== GHSA-7cwr-ghvv-24jf
severity: medium
summary: @git:common-dir/@git:worktree follows an unconstrained .git gitdir pointer
Follow-up to https://github.com/nolabs-ai/nono/issues/1773 (closed, refiled privately per SECURITY.md).

resolve_git_dir (dynamic_providers.rs:78) reads a .git file's gitdir: pointer via plain file read and follows it anywhere, with no check against the agent's capability set. run_common_dir then grants the resolved path.

Impact: an agent can plant gitdir: /protected/dir in a .git file in any writable directory and get /protected/dir granted via @git:common-dir/@git:worktree/@git:toplevel-parent.

Fix: reject a resolved gitdir:/commondir target not already covered by the agent's capability set, or validate it against a trusted git invocation's own repository discovery rather than trusting a bare pointer file.
===== GHSA-222m-44fg-jx8g
severity: medium
summary: @git:hooks-path/@git:files provider trusts git config values the agent itself can write
Follow-up to https://github.com/nolabs-ai/nono/issues/1772 (closed, refiled privately per SECURITY.md).

parse_paths_from_stdout (dynamic_providers.rs:418, commit d1d232ef) trusts core.hooksPath, core.attributesFile, core.excludesFile, commit.template, and include(If).path values from global/system scope git config, without checking whether the origin config file is writable by the agent.

Impact: an agent with a writable $HOME can run git config --global core.hooksPath /protected/dir and gain a broker-granted read on /protected/dir via @git:hooks-path.

Fix: thread outer_caps (already passed through the call chain) into parse_paths_from_stdout, skip trusting these values when the origin file is covered by a Write capability. Origin file itself stays granted, since git needs to read it. I have a fix with regression tests ready to submit as a PR.
===== GHSA-8r33-hr9m-69wh
severity: high
summary: `nono`'s endpoint policy enforcement wrongly authorizes paths in network accesses
### Summary

`nono`'s credential proxy enforces an L7 endpoint policy (per-route HTTP method+path allow/deny) by matching a *normalized* form of the request path, but forwards the *raw* path to the upstream (which in turn normalizes it by itself). The two forms mismatch if the normalizer skips or mishandles certain path components. In `nono ≤ v0.72.0`, this happens when the path contains `..`, which the normalizer doesn't "expand" as a parent dir. Therefore, an allowlist pattern `http://server.com/home/**` will incorrectly allow `http://server.com/home/../root`, even though the path isn't under `http://server.com/home/`. This has been fixed in v0.73.0 (the latest version of `nono`). However, a similar problem persists even in 0.73.0. It happens when the path string contains a segment `..;`, e.g., `http://server.com/home/..;someargs=1/root` will be allowed by the allowlist pattern `http://server.com/home/**`. However, `;someargs=1` is a *path parameter* according to [RFC 3986](https://www.rfc-editor.org/info/rfc3986/) and will be stripped from the path by any upstream that implements this RFC. Therefore, the upstream will get the path and normalize it to `http://server.com/root/`.

### Details

Three ingredients in `crates/nono-proxy/` cause the problem:

1. The policy matcher normalizes, but does not resolve dot-segments** (`config.rs:1281`, `normalize_path`):

    ```rust
    fn normalize_path(path: &str) -> String {
        // Strip query string ... then percent-decode ...
        let path = path.split('?').next().unwrap_or(path);
        let binary = urlencoding::decode_binary(path.as_bytes());
        let decoded = String::from_utf8_lossy(&binary);
        // Collapse double slashes by splitting on '/' and filtering empties ...
        let segments:
===== GHSA-wjv5-93q3-xm73
severity: high
summary: Tool-sandbox shim falls through to nono's own CLI when broker env is absent, colliding with live nono subcommands
`main()` in `crates/nono-cli/src/main.rs` only routes a shim-copy invocation through the broker if `maybe_run_internal_tool_sandbox_entrypoint()` returns `true`. That function (`tool-sandbox/platform/{macos,linux}.rs`) requires all three of: `NONO_TOOL_SANDBOX_SOCKET` set, `NONO_TOOL_SANDBOX_SHIM_DIR` set, and the running executable's path starting with that shim dir. If any of these checks fails, the function returns `false` with no error and no refusal, and `main()` proceeds to parse the shim's own argv as an ordinary `nono` CLI invocation (`Cli::parse()`).

Because a tool-sandbox shim is a byte-copy of the `nono` binary, a mediated command invoked with a subcommand-shaped first argument (e.g. `git status`, `git ps`, `git stop <id>`) can, once this fallthrough triggers, be parsed as a genuine `nono` invocation (`nono status`, `nono ps`, `nono stop <id>`). Confirmed real top-level `nono` subcommands that can be collided with this way include `ps`, `stop`, `rollback`, and `session cleanup`. This lets a caller that only intended to run a mediated command inadvertently affect the lifecycle of other, unrelated nono sessions on the same host.

We reproduced this directly: copying the built `nono` binary into a shim-shaped path, unsetting the broker env vars, and running it with a subcommand-shaped argument (`./git status`) reproduces the exact symptom -- `error: unrecognized subcommand 'status'` -- with no mediation error at all.

**Impact:** Violates fail-closed expectations for the tool-sandbox entrypoint -- absent/invalid broker context should refuse to run, not silently degrade to an unrelated command surface with real side effects on other sessions.

**Suggested fix direction (informational only):** Gate the entrypoint on positive evidence that the invocation is a genu
===== GHSA-q7m6-rr8w-vjff
severity: medium
summary: Filesystem denials apply recursively to regular files but not to sockets  
## Overview

On macOS, a recursive `filesystem.deny` rule blocks file access beneath the denied directory but does not block connections to Unix domain sockets within that directory.

Seatbelt classifies `connect(2)` to a Unix socket as a `network-outbound` operation rather than a file operation. nono emitted an exact-path network denial for the configured deny target, so denying a directory did not cover socket paths below it.

## Impact

A sandboxed process could connect to a Unix socket located beneath a denied directory, even though it could not read or write regular files in that directory.

The resulting impact depends on the service exposed by the socket. An accessible socket could allow the sandboxed process to interact with a local service that the profile author intended to isolate.

This issue affects macOS sandbox enforcement. Explicitly denying the socket path itself blocks the connection.

## Reproduction

Create a denied directory containing a regular file and a Unix socket:

```sh
mkdir -p /tmp/nono-socket-repro/denied/nested
printf "restricted\n" > /tmp/nono-socket-repro/denied/nested/secret.txt
```

Create a profile named `repro.json`:

```json
{
  "meta": {
    "name": "socket-directory-deny-repro"
  },
  "workdir": {
    "access": "readwrite"
  },
  "filesystem": {
    "deny": [
      "/tmp/nono-socket-repro/denied"
    ]
  },
  "network": {
    "block": false
  }
}
```

Start a Unix socket listener in another terminal:

```sh
python3 - <<'PY'
import os
import socket

path = "/tmp/nono-socket-repro/denied/nested/service.sock"

try:
    os.unlink(path)
except FileNotFoundError:
    pass

server = socket.socket(socket.AF_UNIX)
server.bind(path)
server.listen(1)

connection, _ = server.accept
