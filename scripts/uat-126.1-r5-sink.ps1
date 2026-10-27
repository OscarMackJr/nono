# uat-126.1-r5-sink.ps1 - RETIRED (Phase 126.1, plan 86).
#
# This was the round-5 receipt-sink UAT harness (plan 53). Review R6-C-WR-04/05/06 showed its
# snapshot missed whole classes of change, its "never under C:\ProgramData\nono" guard compared
# spellings only, and its elevated text was built from unvalidated paths. Plan 86 retired it
# instead of migrating it: the round-7 UAT runs through scripts/uat-126.1-r7-sink.ps1, which
# uses the shared library scripts/lib/uat-126.1-common.ps1. The file stays so history references
# resolve; its old body is in git history (before plan 86).
#
# Exit code: always 3 (retired).

param(
    [string]$Phase,
    [string]$ScratchBase,
    [switch]$SelfTest
)

Write-Host 'RETIRED: uat-126.1-r5-sink.ps1 no longer runs; use scripts/uat-126.1-r7-sink.ps1 (plan 126.1-86).'
exit 3
