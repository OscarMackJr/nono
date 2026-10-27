# uat-126.1-r6-sink.ps1 - RETIRED (Phase 126.1, plan 86).
#
# This was the round-6 receipt-sink UAT harness (plan 70). Review R6-C-WR-04/05/06 and
# R6-C-IN-06/08 showed its snapshot missed whole classes of change, its scratch-base guard
# compared spellings only, its elevated text was built from unvalidated paths (some read back
# from a user-writable state file), and its block files were written before the verdict. Plan 86
# retired it instead of migrating it: the round-7 UAT runs through scripts/uat-126.1-r7-sink.ps1,
# which uses the shared library scripts/lib/uat-126.1-common.ps1 (and implements the
# R6-C-IN-06 `--exact` rule and the derived block-line count). The file stays so history
# references resolve; its old body is in git history (before plan 86).
#
# Exit code: always 3 (retired).

param(
    [string]$Phase,
    [string]$ScratchBase
)

Write-Host 'RETIRED: uat-126.1-r6-sink.ps1 no longer runs; use scripts/uat-126.1-r7-sink.ps1 (plan 126.1-86).'
exit 3
