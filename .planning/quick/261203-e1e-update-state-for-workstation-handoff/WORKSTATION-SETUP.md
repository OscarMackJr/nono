# nono developer workstation setup (Windows)

**For:** a developer picking up nono on a new Windows 10/11 workstation.
**Companion:** `WORKSTATION-HANDOFF.md` in this directory says *what to work on next*. This file says *what
to install* and *how to prove the machine is ready*.
**Source of the versions below:** `rust-toolchain.toml`, `.github/workflows/*.yml`,
`.planning/templates/cross-target-verify-checklist.md` (the cross-target runbook, which wins if it and this
note ever disagree), and the tools on the original workstation as of 2026-12-03.

---

## 1. Required tools

| Tool | Version (original workstation) | Why | Install |
|---|---|---|---|
| Git for Windows (includes Git Bash) | 2.56.x | Source control. Git Bash runs the POSIX scripts and Claude Code's Bash tool. | `winget install --id Git.Git` |
| PowerShell 7 | 7.6.x | Windows test harness, UAT scripts, MSI build. Windows PowerShell 5.1 (built in) is also used by some UAT blocks. | `winget install --id Microsoft.PowerShell` |
| Visual Studio 2022 Build Tools | MSVC v143 + Windows 11 SDK | MSVC linker and Windows SDK for the `*-pc-windows-msvc` Rust target. | `winget install --id Microsoft.VisualStudio.2022.BuildTools`, then add the "Desktop development with C++" workload |
| rustup | current | Installs the pinned toolchain automatically. | `winget install --id Rustlang.Rustup` |
| Rust toolchain | **1.98.1**, pinned in `rust-toolchain.toml`, with `clippy` and `rustfmt` | Build, lint, format. Workspace MSRV is 1.95; the build pin is 1.98.1. Keep it in step with `ci.yml`. | Automatic on first `cargo` command in the repo |
| `x86_64-apple-darwin` std target | for toolchain 1.98.1 | apple-darwin cross clippy gate | `rustup target add x86_64-apple-darwin --toolchain 1.98.1` |
| linux-gnu host toolchain | `1.98.1-x86_64-unknown-linux-gnu` | `cross` expects it locally even though compiling happens in Docker | `rustup toolchain add 1.98.1-x86_64-unknown-linux-gnu --profile minimal --force-non-host` |
| Docker Desktop (Linux engine) | 29.x | Runs the `cross` Linux container | `winget install --id Docker.DockerDesktop` |
| `cross` | **0.2.5** | linux-gnu cross clippy gate (mandatory per CLAUDE.md) | `cargo install cross --version 0.2.5 --locked` |
| `zig` | **0.16.0** | Linker for the apple-darwin gate. **Was missing on the original workstation**, so that gate is still open for 126.1 round 8. | `winget install --id zig.zig` |
| `cargo-zigbuild` | **0.23.0** | apple-darwin cross clippy gate (mandatory per CLAUDE.md) | `cargo install cargo-zigbuild --version 0.23.0 --locked` |
| GitHub CLI `gh` | 2.9x | PRs, issues, CI logs | `winget install --id GitHub.cli`, then `gh auth login` |
| Python | 3.12.x | Helper scripts and the r7/UAT tooling. Use `python`: on Windows, `python3` is a Microsoft Store stub that exits 49. | `winget install --id Python.Python.3.12` |
| Claude Code | 2.1.x | Agent CLI; the project uses its GSD workflow | See the Claude Code docs; check with `claude --version` |
| GSD (get-shit-done) | 1.1.0 (`gsd-sdk v1.1.0`) | Planning and execution workflow under `~/.claude/` (skills `gsd-*`, `gsd-sdk` CLI). CLAUDE.md requires GSD for repo edits. | Copy the `~/.claude/get-shit-done/` and `~/.claude/skills/gsd-*` setup from the original workstation, or reinstall GSD 1.1.0 |

## 2. Needed for some tasks only

| Tool | When | Install |
|---|---|---|
| `cargo-audit` 0.22.x | dependency vulnerability check (CI runs it) | `cargo install cargo-audit --locked` |
| WiX 7.0.0 (.NET global tool) | building the MSI (`scripts/build-windows-msi.ps1`; release.yml pins `WIX_VERSION: 7.0.0`) | install the .NET SDK, then `dotnet tool install --global wix --version 7.0.0` |
| Node.js 24 + npm | the `nono-ts` binding repo (napi-rs). Do not use `napi rename`, which is broken in @napi-rs/cli 3.6.0. | `winget install --id OpenJS.NodeJS.LTS` |
| NASM | `nono-ts` Windows build (`aws-lc-sys` via sigstore 0.15). Not installed on the original workstation. | `winget install --id NASM.NASM` |
| maturin >= 1.13.2 | the `nono-py` binding repo | `python -m pip install "maturin>=1.13.2"` |
| Azure CLI | release signing health checks only (Trusted Signing) | `winget install --id Microsoft.AzureCLI` |
| Administrator rights | elevated UAT blocks, the nono-agentd / WFP service reinstall, WFP tests | Local admin account; never run day-to-day work elevated |

**Not needed:** `make`. CLAUDE.md lists `make` targets, but `make` was never installed on the original
Windows workstation; the gates are run as the raw `cargo` commands in section 5.

## 3. Repositories

Clone all of them side by side under one parent folder (the bindings use `..` path dependencies):

| Repo | Remote | Needed for |
|---|---|---|
| `nono` | `https://github.com/OscarMackJr/nono.git` | everything; work on `milestone/v2.13-carryforward-closeout` |
| `nono-py` | `https://github.com/always-further/nono-py.git` | Python binding checks |
| `nono-ts` | `https://github.com/always-further/nono-ts.git` | TypeScript binding checks |
| `liam` | `https://github.com/OscarMackJr/liam.git` (private) | `scripts/nono-reinstall.ps1`, used before the 126.1 UAT |
| `fiskroad` | `https://github.com/OscarMackJr/fiskroad.git` (private) | the spec source; vendor specs from here, never edit them in nono |

## 4. One-time configuration

```powershell
# Identity for DCO sign-off (every commit needs Signed-off-by)
git config --global user.name  "<Your Name>"
git config --global user.email "<you@example.com>"

# GitHub
gh auth login            # HTTPS, browser login
gh auth setup-git

# Rust cross targets (re-run whenever rust-toolchain.toml's channel changes)
rustup target add x86_64-apple-darwin --toolchain 1.98.1
rustup toolchain add 1.98.1-x86_64-unknown-linux-gnu --profile minimal --force-non-host
```

Notes:

- **Line endings.** The repo's `.gitattributes` sets `* text=auto eol=lf`, and Git for Windows' system
  config sets `core.autocrlf=true`. That combination leaves files showing as ` M` with an empty
  `git diff`. Never stage those phantoms; commit only explicit paths.
- **Package names.** The crates are published as `nono-sandbox`, `nono-sandbox-proxy` and
  `nono-sandbox-cli`. `-p nono` or `-p nono-cli` matches nothing and still exits 0. `nono-sandbox-cli`
  has no lib target, so its unit tests run with `--bin nono`.
- **Consoles.** Run supervised `nono run` and the UAT scripts from PowerShell, not Git Bash. Broker
  launches fail with `GLE=87` under MSYS.

## 5. Readiness tests

Run these in order from PowerShell 7 in the `nono` checkout, non-elevated. Each line states what passing
looks like. A `cargo test` passes only if it exits 0 **and** reports at least one test run.

### Level 1: tools present

| # | Command | Pass when |
|---|---|---|
| T1 | `git --version; pwsh --version; gh --version; python --version; claude --version` | each prints a version; Python is 3.12.x |
| T2 | `rustup show active-toolchain` | `1.98.1-x86_64-pc-windows-msvc` (from `rust-toolchain.toml`) |
| T3 | `cargo clippy --version; cargo fmt --version` | both print versions for 1.98.1 |
| T4 | `rustup target list --toolchain 1.98.1 --installed` | lists `x86_64-apple-darwin` |
| T5 | `rustup toolchain list` | lists `1.98.1-x86_64-unknown-linux-gnu` |
| T6 | `cross --version; cargo-zigbuild --version; zig version` | `cross 0.2.5`, `cargo-zigbuild 0.23.0`, `0.16.0` |
| T7 | `docker info --format "{{.ServerVersion}}"` | prints a server version (the engine is running) |
| T8 | `gh auth status` | logged in to github.com |
| T9 | `git config user.name; git config user.email` | both set (needed for `Signed-off-by`) |
| T10 | `gsd-sdk --version` | `gsd-sdk v1.1.0` |

### Level 2: the workspace builds and lints

| # | Command | Pass when |
|---|---|---|
| B1 | `cargo build --workspace` | exit 0 |
| B2 | `cargo fmt --all -- --check` | exit 0, no output |
| B3 | `cargo clippy --workspace --all-targets --all-features -- -D warnings -D clippy::unwrap_used` | exit 0 |

### Level 3: tests run (targeted, a few minutes each)

| # | Command | Pass when |
|---|---|---|
| U1 | `cargo test -p nono-sandbox --lib undo::types` | exit 0, `N passed` with N >= 1 |
| U2 | `cargo test -p nono-sandbox-proxy --lib session_route` | exit 0, N >= 1 |
| U3 | `cargo test -p nono-sandbox-cli --test contract_cites` | exit 0, N >= 1 |
| U4 | `cargo test -p nono-sandbox-cli --bin nono -- --list \| Select-String ": test" \| Measure-Object` | Count > 2000 (confirms the selector resolves) |
| U5 | `pwsh -NoProfile -File scripts/windows-test-harness.ps1 -Suite smoke` | the suite reports success |
| U6 | `powershell -NoProfile -File scripts/uat-126.1-common-selftest.ps1` | all rows PASS. It writes only under `%TEMP%` and removes what it creates. |

Do not run the full `cargo test --workspace` or `--bin nono` sweep as a readiness test. It takes a long
time, `profile_drafts_test` can stall waiting for console input (deferred item 75), and the original
workstation had 9 known baseline failures in `--bin nono`
(`.planning/phases/126.1-agent-key-session-contract/126.1-99-SUMMARY.md`, Task 1).

### Level 4: cross-target gates (mandatory for any change touching cfg-gated Unix code)

| # | Command | Pass when |
|---|---|---|
| X1 | `cross clippy --workspace --all-targets --target x86_64-unknown-linux-gnu -- -D warnings -D clippy::unwrap_used` | exit 0. The first run pulls the pinned image and takes longer. |
| X2 | In a shell where `SDKROOT` is unset: `cargo-zigbuild clippy --workspace --all-targets --target x86_64-apple-darwin -- -D warnings -D clippy::unwrap_used` | exit 0. Use the `cargo-zigbuild` binary, not `cargo zigbuild`. |

X2 is also the step 8 check that is still open for Phase 126.1 round 8; record its result in
`126.1-99-SUMMARY.md` when it passes.

### Level 5: Claude Code and GSD

| # | Check | Pass when |
|---|---|---|
| C1 | Start `claude` in the repo and run `/gsd-progress` | it reads `.planning/STATE.md` and reports v3.8 with Phase 126.1 paused at plan 99 |
| C2 | Ask Claude to read `WORKSTATION-HANDOFF.md` | it summarises the resume order: 126.1 seventh UAT, 126.1 close-out, 126.3, 126.2 |

### Level 6: only before the 126.1 seventh UAT (admin)

| # | Check | Pass when |
|---|---|---|
| A1 | Elevated: `..\liam\scripts\nono-reinstall.ps1 -Stop` | nono-agentd stopped |
| A2 | Decide where the UAT runs (see `WORKSTATION-HANDOFF.md`). On a new machine, run the receipt-sink setup block from `proj/AGENT-KEY-SESSION-CONTRACT.md`, elevated, then run the r7 harness `-Phase prepare` non-elevated | prepare prints `real_sink_verdict=Hardened(None)` |

## 6. When something fails

| Symptom | Cause | Fix |
|---|---|---|
| `error[E0463]: can't find crate for 'core'` on apple-darwin | target added to a different toolchain | redo the `rustup target add ... --toolchain 1.98.1` line |
| `cross` tries to install `1.98.1-x86_64-unknown-linux-gnu` and fails | linux host toolchain missing | redo the `rustup toolchain add ... --force-non-host` line |
| `cross` cannot reach Docker | engine stopped | start Docker Desktop. A stopped daemon is a setup gap, not a reason to skip the gate. |
| `cargo test -p nono ...` passes with 0 tests | wrong package name | use `nono-sandbox`, `nono-sandbox-proxy` or `nono-sandbox-cli` |
| broker runs fail with `GLE=87` | launched from Git Bash/MSYS | run from PowerShell |
| `python3` exits 49 | Microsoft Store alias stub | use `python` |
| test run hangs on `profile_drafts_test` | `nono profile promote` waits for console input | end that child process, or run the test with stdin redirected; known issue (deferred 75) |
