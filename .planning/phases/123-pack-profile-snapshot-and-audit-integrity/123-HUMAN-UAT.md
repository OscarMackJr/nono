---
status: partial
phase: 123-pack-profile-snapshot-and-audit-integrity
source: [123-VERIFICATION.md, 123-REVIEW-FIX.md]
started: 2026-10-17T00:00:00Z
updated: 2026-10-17T00:00:00Z
---

## Current Test

[awaiting human testing]

The operator closed Phase 123 on 2026-10-17 and is tracking these checks as outstanding UAT.

## Tests

### 1. CR-01: rollback restores a tracked file that the session replaced with a link

expected: In a supervised session with rollback enabled, the agent replaces a tracked file with a
symlink (Unix) or a junction/symlink (Windows). After rollback, the original file content is back
at the path, the link is gone, and nothing outside the tracked tree is touched.
result: [pending]

why_human: This is a control-flow reorder in `restore_to` (commit 96d9dc0f). The unit test passes
on Windows; a real end-to-end session has not been run, and the Unix path has not been run at all.

### 2. WR-02: finalization failures are labelled by stage

expected: When the final rollback snapshot fails with audit enabled, the message names the
rollback snapshot stage, not audit. `session.json` is still written with
`rollback_status: FailedWarningOnly`. The exit code is 74 when the child exited 0.
result: [pending]

why_human: This changes finalization control flow (commit 083f5810), and the exit-code-74 policy
now covers rollback failures as well as audit failures.

### 3. WR-06: a pulled pack with an extends link goes through pack verification

expected: Pull a real pack with `nono pull`, then use a user profile that `extends` its profile.
`verify_profile_packs` checks the lockfile entry and trust bundle. An `extends` that uses a
backslash or `..` registry ref is refused.
result: [pending]

why_human: This is a behaviour change (commit b8a114ca). Pulled-pack links now carry their pack
key, and no end-to-end test covers it.

### 4. WR-07: restore never deletes under paths the baseline could not read

expected: On Unix, create a chmod-000 directory before the session, then add files under it
during the session. Restore and the preview both leave those files alone and report them as
unverifiable.
result: [pending]

why_human: Run the Unix arm of `restore_never_deletes_files_the_baseline_could_not_read` on a
Unix host; it has been compiled only.

### 5. Unix-gated tests are executed on a Unix host

expected: Run `profile_save_failure_preserves_child_exit_code`, the CR-01 and WR-07 restore
tests, and the plan 15/16/17 `cfg(unix)` rows that were proven only by source scans. All of them
pass on Linux and macOS.
result: [pending]

why_human: The Windows host compiles and lints these tests but never runs them. Only
`env_sanitization::tests::` (44 tests) ran under `cross test`.

### 6. Integration sweep and audit_attestation

expected: Run `cargo test -p nono-sandbox-cli --tests` to completion on a lane that does not
stall, such as GH Actions Linux. `audit_attestation` passes there; its `/bin/pwd` failures are
Windows-host only.
result: [pending]

why_human: The local sweep hit the 1500 s timeout inside the `windows_run_*` live tests.
