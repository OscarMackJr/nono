# uat-126.1-req-end-25.ps1 - REQ-END-25 dev-standard-user UAT (Phase 126.1, plan 13).
#
# Proves, from a NON-elevated PowerShell, that a real confined child can READ its
# agent-session record files but cannot WRITE them. It runs the ignored live test
# `agent_files_acl_live` and (plan 126.1-29) `agent_files_acl_live_grandchild` (crates/nono-cli/src/exec_strategy_windows/agent_e2e_tests.rs):
# popeye stub in-process, real launcher child through execute_direct ->
# spawn_windows_child with the production token arm, real protected-DACL files.
#
# This script never contacts a real popeye. Popeye exists as specs only, and the
# release binary cannot trust the stub certificate. The live real-popeye run is
# Liam gate 1, owned by Liam.
#
# Invoke with -File (never `powershell -Command "<bare path>"`, which swallows the
# exit code):
#
#   powershell -NoProfile -File scripts/uat-126.1-req-end-25.ps1
#
# Exit codes: 0 = every check PASS, 1 = a check FAILED or the harness could not
# run, 2 = refused because the shell is elevated.
#
# Plan 126.1-53: the live tests chain into a SCRATCH sink, never the machine sink.
# The script creates $env:TEMP\nono-r5-live-<pid>, sets NONO_LIVE_SINK_ROOT to it (the
# tests' cfg(test) sink override, plan 126.1-46: the sink is <root>\nono\receipts,
# auto-created hardened by the writer), and removes the variable and the scratch root at
# exit. A hardened sink that holds chain files cannot be removed non-elevated (by
# design); the script then prints the elevated link-safe delete for it as BLOCK R25-Z, only when
# every check passed. No step writes to the real C:\ProgramData\nono by design.
#
# Plan 126.1-86 (R6-C-WR-04/05/06, R6-C-IN-06/08): the snapshot, the scratch-root guard, the
# residue validation and the block writer come from scripts/lib/uat-126.1-common.ps1. What is
# READ: the WHOLE C:\ProgramData\nono tree (receipts, profiles and every other entry), before
# and after, and `real_nono_untouched` compares, per entry: path, attributes, length,
# LastWriteTimeUtc, hard-link count, owner+group+DACL+label SDDL, the SACL where readable
# (unreadable(privilege) non-elevated, stated in the row), every data stream's name and
# SHA-256, and reparse tag+target. Unreadable entries are listed and compared by path, size,
# LastWriteTimeUtc and their other readable fields; a change of the unreadable SET fails. The
# full snapshots go to a log; the console shows their SHA-256, entry and unreadable counts.
# The scratch root is resolved by final path and refused under the real nono before it is
# created. Every residue path (the scratch root and each `residue_path='<path>'` line a test
# prints) is re-validated before it reaches elevated text, and the block file is written only
# when the run passes.
#
# Plan 126.1-96 (round 8; R7-C-WR-01, R7-C-IN-02, R7-C-IN-07):
#   - every BLOCK R25-Z line is the library's Format-LinkSafeDelete line (re-checked at paste
#     time, refused on a reparse point, never traversing a link), and the non-elevated scratch
#     delete in the finally runs that same line in-process; a throw is logged and the path is
#     reported as residue, never swallowed, and it never changes the exit code;
#   - the run clears this harness's earlier block files and transcripts, binds BLOCK R25-Z to a
#     fresh nonce and writes { nonce, log, exit_code, r25z_printed } to
#     %TEMP%\uat-126.1-req-end-25-state.json; uat-126.1-r7-sink.ps1 -Phase verify checks R25-Z's
#     transcript against that nonce and the exercised-shell rule;
#   - the write-class row asserts the measurement line's write_dac_denied, delete_denied,
#     rename_denied and end_create_denied fields, and the token_arm row requires exactly
#     Some(WriteRestricted);
#   - every check row and the RESULT line also go to the run log.
# Paste order: run this script AFTER uat-126.1-r7-sink.ps1 -Phase prepare has printed its pinned
# hash, and paste BLOCK R25-Z with R7-A..R7-S, so the r7 spanning row covers it.

$ErrorActionPreference = 'Stop'
# cargo writes progress to stderr; never promote that to a terminating error.
$PSNativeCommandUseErrorActionPreference = $false

$TestName = 'agent_files_acl_live'
$SessionId = 'e2e-live-acl-0001'

# Write-Check, the deep snapshot, the base resolution, residue validation and the deferred
# elevated-block writer come from the shared library (plan 126.1-86).
. (Join-Path $PSScriptRoot 'lib\uat-126.1-common.ps1')

# ---------------------------------------------------------------------------
# 1. Elevation refusal
# ---------------------------------------------------------------------------
$identity = [Security.Principal.WindowsIdentity]::GetCurrent()
$principal = New-Object Security.Principal.WindowsPrincipal($identity)
$isAdmin = $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)

Write-Host "REQ-END-25 UAT (phase 126.1, plan 13)"
Write-Host ("whoami:   {0}" -f (& whoami))
Write-Host ("Elevated: {0}" -f $isAdmin)

if ($isAdmin) {
    Write-Host "REFUSED: this shell is elevated (member of Administrators, elevated token)."
    Write-Host "An elevated token holds the Administrators ACE on the session files, which"
    Write-Host "makes the write-denial proof meaningless. Re-run from a standard, NON-elevated"
    Write-Host "PowerShell window."
    exit 2
}

$repoRoot = Split-Path -Parent $PSScriptRoot
if (-not (Test-Path -LiteralPath (Join-Path $repoRoot 'Cargo.toml'))) {
    Write-Host "FAIL: repo root not found next to the script ($repoRoot)."
    exit 1
}
if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    Write-Host "FAIL: cargo is not on PATH."
    exit 1
}

Set-Location -LiteralPath $repoRoot
$head = (& git rev-parse --short HEAD 2>$null)
Write-Host ("Repo:     {0}" -f $repoRoot)
Write-Host ("HEAD:     {0}" -f $head)

# READ-only deep snapshot of the WHOLE real C:\ProgramData\nono (receipts, profiles and every
# other entry), through the shared library (plan 126.1-86, R6-C-WR-04 / R6-C-IN-06).
$programData = [Environment]::GetFolderPath('CommonApplicationData')
$realNono = Join-Path $programData 'nono'
$tempRoot = Get-UatTempRoot
if (-not $tempRoot) {
    Write-Host "FAIL: the temp directory cannot be resolved by final path."
    exit 1
}
# Plan 126.1-96 (R7-C-IN-02): clear this harness's earlier block files and transcripts before
# anything else writes, and bind this run's block to a fresh nonce.
$Harness = 'req-end-25'
$cleared = Clear-UatBlockArtifacts -Harness $Harness
$nonce = New-UatNonce
$logPath = Join-Path $tempRoot ("uat-126.1-req-end-25-{0}.log" -f (Get-Date -Format 'yyyyMMdd-HHmmss'))
Set-UatCheckLog $logPath
$r25StatePath = Join-Path $tempRoot 'uat-126.1-req-end-25-state.json'
function Write-R25State {
    param([int]$ExitCode, [bool]$Printed)
    [ordered]@{ nonce = $nonce; log = $logPath; exit_code = $ExitCode; r25z_printed = $Printed } | ConvertTo-Json | Set-Content -LiteralPath $r25StatePath -Encoding UTF8
}
Write-R25State -ExitCode -1 -Printed $false
Write-Host ("Run nonce: uat_nonce={0} (state {1})" -f $nonce, $r25StatePath)
Write-Host ("Earlier block artifacts cleared: {0}" -f $(if (@($cleared).Count -gt 0) { @($cleared) -join ', ' } else { 'none' }))
[System.IO.File]::AppendAllText($logPath, ("uat_nonce={0}`nstate={1}`ncleared={2}`n" -f $nonce, $r25StatePath, (@($cleared) -join ',')), (New-Object System.Text.UTF8Encoding($false)))

# Run one Format-LinkSafeDelete line IN-PROCESS. Returns Ok and Error; never swallows a throw.
function Invoke-R25LinkSafeDeleteInProcess {
    param($Validated)
    try {
        $line = Format-LinkSafeDelete $Validated
        & ([scriptblock]::Create($line))
        return (New-Object PSObject -Property @{ Ok = $true; Error = '' })
    } catch {
        return (New-Object PSObject -Property @{ Ok = $false; Error = $_.Exception.Message })
    }
}

$realLogPath = Join-Path $tempRoot ("uat-126.1-req-end-25-realsink-{0}.log" -f (Get-Date -Format 'yyyyMMdd-HHmmss'))
$realBefore = Get-SinkSnapshot $realNono
@("===== real C:\ProgramData\nono before (read only): $realNono =====", $realBefore) | Add-Content -LiteralPath $realLogPath -Encoding UTF8

# Scratch sink root for the live tests (plan 126.1-53), resolved by final path and refused
# under the real nono BEFORE anything is created (plan 126.1-86, R6-C-WR-05).
$scratchCheck = Resolve-UatBase (Join-Path $tempRoot ("nono-r5-live-{0}" -f $PID))
if (-not $scratchCheck.Ok) {
    Write-Host ("FAIL: scratch root refused: {0}" -f $scratchCheck.Reason)
    exit 1
}
$scratchRoot = $scratchCheck.Path
New-Item -ItemType Directory -Force -Path $scratchRoot | Out-Null
Initialize-UatBlocks -Harness $Harness -Nonce $nonce
$savedLiveRoot = $env:NONO_LIVE_SINK_ROOT
$env:NONO_LIVE_SINK_ROOT = $scratchRoot
Write-Host ("Scratch sink root (NONO_LIVE_SINK_ROOT): {0}" -f $scratchRoot)
Write-Host ("Real tree (read only): {0} [{1}]" -f $realNono, (Get-SinkSnapshotSummary $realBefore))
Write-Host ("Real tree snapshot log: {0}" -f $realLogPath)

# Chain file in the scratch receipt sink; the live run appends a record to it.
$chainPath = Join-Path $scratchRoot ("nono\receipts\{0}.jsonl" -f $SessionId)
$chainLinesBefore = 0
if (Test-Path -LiteralPath $chainPath) {
    $chainLinesBefore = @(Get-Content -LiteralPath $chainPath | Where-Object { $_.Trim() -ne '' }).Count
}
$exitCode = 1
try {

# ---------------------------------------------------------------------------
# 2. Run the live test
# ---------------------------------------------------------------------------
Write-Host ""
Write-Host "Running: cargo test -p nono-sandbox-cli --bin nono $TestName -- --ignored --nocapture"
Write-Host "Log:     $logPath"
Write-Host ""

$prevPref = $ErrorActionPreference
$ErrorActionPreference = 'Continue'
$output = & cargo test -p nono-sandbox-cli --bin nono $TestName -- --ignored --nocapture 2>&1 |
    ForEach-Object { "$_" }
$cargoExit = $LASTEXITCODE
$ErrorActionPreference = $prevPref

# Appended: the log already holds the nonce lines, and every check row follows.
$output | Add-Content -LiteralPath $logPath -Encoding UTF8
$output | Where-Object {
    $_ -match '^(running \d+ test|test .+ \.\.\. |test result:|agent_files_acl_live measurement:|thread .+ panicked|error)'
} | ForEach-Object { Write-Host "  $_" }
Write-Host ""

$text = $output -join "`n"
$allOk = $true

# ---------------------------------------------------------------------------
# 3. Checks
# ---------------------------------------------------------------------------
$allOk = (Write-Check 'Elevation' (-not $isAdmin) 'shell is non-elevated; an elevated shell is refused with exit 2') -and $allOk

$passed = 0
if ($text -match 'test result: ok\. (\d+) passed') { $passed = [int]$Matches[1] }
$testLineOk = $text -match ("test [^\r\n]*::{0} \.\.\. ok" -f $TestName)
$ranOk = ($cargoExit -eq 0) -and ($passed -ge 1) -and $testLineOk
$allOk = (Write-Check 'Test ran' $ranOk ("cargo exit {0}, {1} passed, '{2} ... ok' present: {3}" -f $cargoExit, $passed, $TestName, $testLineOk)) -and $allOk

# The measurement line is printed by the test before its assertions.
$measure = $null
if ($text -match 'agent_files_acl_live measurement: token_arm=(\S+) child_exit=(-?\d+) revoked=(\w+) receipt_bytes=(\d+) agent_bytes=(\d+) receipt_leaf_hash=([0-9a-f]{64})') {
    $m = $Matches.Clone()
    # The test prints the receipt's Option<TokenArm> with {:?}: Some(<arm>) or None.
    $rawArm = $m[1]
    $armValue = if ($rawArm -match '^Some\((.+)\)$') { $Matches[1] } else { $rawArm }
    $measure = [ordered]@{
        token_arm_raw = $rawArm
        token_arm   = $armValue
        child_exit  = [int]$m[2]
        revoked     = $m[3]
        receipt_len = [int]$m[4]
        agent_len   = [int]$m[5]
        leaf_hash   = $m[6]
    }
}

# Child read: the child script exits 14/15/16 when it cannot `type` the receipt,
# the agent record or the control file; the test asserts exit 0.
$readOk = $ranOk -and ($null -ne $measure) -and ($measure.child_exit -eq 0)
$readDetail = if ($measure) { "child exit {0} (14/15/16 = could not read receipt/agent/control)" -f $measure.child_exit } else { 'no measurement line in the test output' }
$allOk = (Write-Check 'Child read both files' $readOk $readDetail) -and $allOk

# Write denial (plan 126.1-96, R7-C-IN-07): the row asserts the measurement line's own fields,
# not only that the test passed. Each of write_dac_denied, delete_denied, rename_denied and
# end_create_denied must be present and exactly 'true'; an absent or false field FAILs. (The
# test itself also asserts no MARK in either file, no file created in the session directory,
# both files still valid JSON, and the positive-control file written.)
$plan19Fields = @('write_dac_denied', 'delete_denied', 'rename_denied', 'end_create_denied')
$measureLine = ($output | Where-Object { $_ -match 'agent_files_acl_live measurement:' } | Select-Object -First 1)
$plan19Values = [ordered]@{}
foreach ($field in $plan19Fields) {
    $value = $null
    if ($measureLine -and ("$measureLine" -match ("\b{0}=(\w+)" -f $field))) { $value = $Matches[1] }
    $plan19Values[$field] = $value
}
$writeOk = $ranOk -and ($plan19Values['write_dac_denied'] -ceq 'true') -and ($plan19Values['delete_denied'] -ceq 'true') -and ($plan19Values['rename_denied'] -ceq 'true') -and ($plan19Values['end_create_denied'] -ceq 'true')
$writeDetail = (@($plan19Fields | ForEach-Object { "{0}={1}" -f $_, $(if ($null -eq $plan19Values[$_]) { '<missing>' } else { $plan19Values[$_] }) }) -join ' ') + ("; test ran ok {0}" -f $ranOk)
$allOk = (Write-Check 'Write-class attempts denied (write_dac, delete, rename, end_create)' $writeOk $writeDetail) -and $allOk

# Hash: the receipt projection the child saw hashes to the leaf_hash of the chain
# record this run appended to the scratch sink.
$hashOk = $false
$hashDetail = 'no measurement line'
if ($measure) {
    if (Test-Path -LiteralPath $chainPath) {
        $lines = @(Get-Content -LiteralPath $chainPath | Where-Object { $_.Trim() -ne '' })
        if ($lines.Count -gt $chainLinesBefore) {
            $last = $lines[$lines.Count - 1] | ConvertFrom-Json
            $hashOk = ($last.leaf_hash -eq $measure.leaf_hash) -and ($last.receipt.outcome -eq 'Ran') -and ("$($last.receipt.token_arm)" -eq $measure.token_arm)
            $hashDetail = "projection hash {0}, chain leaf_hash {1}, chain outcome {2}, chain token_arm {3}" -f $measure.leaf_hash, $last.leaf_hash, $last.receipt.outcome, $last.receipt.token_arm
        } else {
            $hashDetail = "no new chain record in $chainPath"
        }
    } else {
        $hashDetail = "chain file not found: $chainPath"
    }
}
$allOk = (Write-Check 'Hashes unchanged' $hashOk $hashDetail) -and $allOk

# Plan 126.1-19: WRITE_DAC (icacls grant on both files and the directory),
# delete of both files, rename of .agent.json and creation of <sid>.end.json by
# the real child. Each field must be exactly 'true'; a missing field FAILS.
foreach ($field in $plan19Fields) {
    $value = $plan19Values[$field]
    $fieldOk = ($value -eq 'true')
    $fieldDetail = if ($null -eq $value) { 'field missing from the measurement line' } else { "{0}={1}" -f $field, $value }
    Write-Host ("{0}: {1}" -f $field, $(if ($null -eq $value) { '<missing>' } else { $value }))
    $allOk = (Write-Check ("Child {0}" -f $field) $fieldOk $fieldDetail) -and $allOk
}

# token_arm: printed by the test from the receipt it read back. The test pins the
# ExecConfig shape `nono run` builds without windows_low_il_broker, for which
# select_windows_token_arm returns WriteRestricted.
# Plan 126.1-96 (R7-C-IN-07): PASS only on exactly Some(WriteRestricted), the value the sixth run
# measured; the detail names the value seen.
$armOk = $false
$armSeen = if ($measure) { $measure.token_arm_raw } else { '<not recorded>' }
if ($measure) {
    $arm = $measure.token_arm
    $armOk = ($measure.token_arm_raw -ceq 'Some(WriteRestricted)')
    Write-Host ""
    Write-Host ("token_arm (recorded by the test from the receipt): {0}" -f $arm)
    Write-Host "Copy this value into 126.1-UAT.md (O1 input for Liam)."
} else {
    Write-Host ""
    Write-Host "token_arm: NOT RECORDED (no measurement line). The arm this test pins is"
    Write-Host "WriteRestricted (non-PTY, no windows_low_il_broker), but it was not observed."
}
$allOk = (Write-Check 'token_arm is exactly Some(WriteRestricted)' $armOk ("token_arm={0} (required: Some(WriteRestricted))" -f $armSeen)) -and $allOk

# ---------------------------------------------------------------------------
# 4. Plan 126.1-29 (R2-B-CR-02): a grandchild that outlives the main child
# ---------------------------------------------------------------------------
# The real child starts a delete-looping grandchild with the same token and
# exits; ProcessContainment must keep the record hold until the job is empty.
# The test prints its measurement line BEFORE its assertions, and appends a
# unique-session chain record (e2e-gc-<pid>-<epoch>) to the scratch sink.
$GcTestName = 'agent_files_acl_live_grandchild'
$gcLogPath = Join-Path $env:TEMP ("uat-126.1-req-end-25-gc-{0}.log" -f (Get-Date -Format 'yyyyMMdd-HHmmss'))
Write-Host ""
Write-Host "Running: cargo test -p nono-sandbox-cli --bin nono $GcTestName -- --ignored --nocapture"
Write-Host "Log:     $gcLogPath"
Write-Host ""

$prevPref = $ErrorActionPreference
$ErrorActionPreference = 'Continue'
$gcOutput = & cargo test -p nono-sandbox-cli --bin nono $GcTestName -- --ignored --nocapture 2>&1 |
    ForEach-Object { "$_" }
$gcExit = $LASTEXITCODE
$ErrorActionPreference = $prevPref

$gcOutput | Set-Content -LiteralPath $gcLogPath -Encoding UTF8
$gcOutput | Where-Object {
    $_ -match '^(running \d+ test|test .+ \.\.\. |test result:|agent_files_acl_live_grandchild measurement:|thread .+ panicked|error)'
} | ForEach-Object { Write-Host "  $_" }
Write-Host ""

$gcText = $gcOutput -join "`n"
$gcPassed = 0
if ($gcText -match 'test result: ok\. (\d+) passed') { $gcPassed = [int]$Matches[1] }
$gcTestLineOk = $gcText -match ("test [^\r\n]*::{0} \.\.\. ok" -f $GcTestName)
$gcRanOk = ($gcExit -eq 0) -and ($gcPassed -ge 1) -and $gcTestLineOk
$allOk = (Write-Check 'Grandchild test ran' $gcRanOk ("cargo exit {0}, {1} passed, '{2} ... ok' present: {3}" -f $gcExit, $gcPassed, $GcTestName, $gcTestLineOk)) -and $allOk

$gcLine = ($gcOutput | Where-Object { $_ -match 'agent_files_acl_live_grandchild measurement:' } | Select-Object -First 1)
function Get-GcField {
    param([string]$Line, [string]$Field)
    if ($Line -and ("$Line" -match ("\b{0}=(\S+)" -f $Field))) { return $Matches[1] }
    return $null
}

$gcDenied = Get-GcField $gcLine 'grandchild_delete_denied'
$allOk = (Write-Check 'Grandchild delete denied' ($gcDenied -eq 'true') $(if ($null -eq $gcDenied) { 'field missing from the measurement line' } else { "grandchild_delete_denied=$gcDenied" })) -and $allOk

$gcIntact = Get-GcField $gcLine 'records_intact'
$allOk = (Write-Check 'Records intact after the run' ($gcIntact -eq 'true') $(if ($null -eq $gcIntact) { 'field missing from the measurement line' } else { "records_intact=$gcIntact" })) -and $allOk

$gcOutcome = Get-GcField $gcLine 'last_chain_outcome'
$allOk = (Write-Check 'Last chain record is Ran' ($gcOutcome -eq 'Ran') $(if ($null -eq $gcOutcome) { 'field missing from the measurement line' } else { "last_chain_outcome=$gcOutcome" })) -and $allOk

# Non-vacuity: the grandchild must actually have looped (>= 3 heartbeats).
$gcBeats = Get-GcField $gcLine 'heartbeats'
$beatsOk = ($null -ne $gcBeats) -and ([int]$gcBeats -ge 3)
$allOk = (Write-Check 'Grandchild was running (heartbeats>=3)' $beatsOk $(if ($null -eq $gcBeats) { 'field missing from the measurement line' } else { "heartbeats=$gcBeats" })) -and $allOk

# Plan 126.1-42 (R3-B-IN-04): the grandchild must have OUTLIVED the main child.
# The main child's last step creates a main_exit marker; the test samples the
# job's process list while the real launch runs and counts the samples that show
# a process alive after the main child left the job. A grandchild that died with
# the main child cannot satisfy this, however many heartbeats it wrote earlier.
$gcMarker = Get-GcField $gcLine 'main_exit_marker'
$allOk = (Write-Check 'Main child reached its last step (main_exit_marker=true)' ($gcMarker -eq 'true') $(if ($null -eq $gcMarker) { 'field missing from the measurement line' } else { "main_exit_marker=$gcMarker" })) -and $allOk

$gcAfter = Get-GcField $gcLine 'liveness_samples_after_main_exit'
$afterOk = $false
if ($null -ne $gcAfter) { $afterParsed = 0; if ([int]::TryParse($gcAfter, [ref]$afterParsed)) { $afterOk = ($afterParsed -ge 1) } }
$allOk = (Write-Check 'Grandchild outlived the main child (liveness_samples_after_main_exit>=1)' $afterOk $(if ($null -eq $gcAfter) { 'field missing from the measurement line' } else { "liveness_samples_after_main_exit=$gcAfter" })) -and $allOk

$realAfter = Get-SinkSnapshot $realNono
@("===== real C:\ProgramData\nono after (read only): $realNono =====", $realAfter) | Add-Content -LiteralPath $realLogPath -Encoding UTF8
# PASS only when both snapshots are present, byte-equal and the root's own descriptor was
# readable (non-vacuity); the PASS text names every compared field and the unreadable count.
$realCmp = Compare-SinkSnapshot $realBefore $realAfter $realNono
$allOk = (Write-Check 'real_nono_untouched' ($realCmp.Verdict -eq 'PASS') ("{0} [{1}]; snapshots in {2}" -f $realCmp.Text, $realCmp.Verdict, $realLogPath)) -and $allOk

Write-Host ""
Write-UatResult $allOk
Write-Host "Full cargo output and every check row: $logPath"
if ($allOk) { $exitCode = 0 } else { $exitCode = 1 }
} finally {
    $env:NONO_LIVE_SINK_ROOT = $savedLiveRoot
    # R7-C-WR-01: the non-elevated scratch delete is the link-safe line, run in-process. A throw
    # (a writer-created hardened sink, by design; a ReadOnly file, W7) is logged and the path is
    # reported as residue below; it never changes $exitCode.
    if ($null -ne (Get-UatAttributes $scratchRoot)) {
        $sv = Test-UatResiduePath -Path $scratchRoot -Residue
        if ($sv.Ok) {
            $sd = Invoke-R25LinkSafeDeleteInProcess $sv
            if (-not $sd.Ok) { Write-UatWarn 'scratch root not removed non-elevated (link-safe delete)' ("{0}; residue_path='{1}' (a writer-created hardened sink cannot be removed non-elevated, by design; BLOCK R25-Z removes it)" -f $sd.Error, $scratchRoot) }
        } else {
            Write-UatWarn 'scratch root not removed non-elevated (validation refused it)' ("{0}; residue_path='{1}'" -f $sv.Reason, $scratchRoot)
        }
    }
    # Residue: the scratch root (a writer-created hardened sink with chain files cannot be
    # removed non-elevated, by design) and every `residue_path='<path>'` a live test printed.
    # Each path is re-validated here (Test-UatResiduePath -Residue) and quoted through
    # Format-ElevatedLiteral; the cleanup block is printed only when every check passed.
    $r25zPrinted = $false
    $candidates = @($scratchRoot) + @(Get-UatResidueLines (@($output) + @($gcOutput)))
    $cleanup = New-Object System.Collections.Generic.List[string]
    $refusedResidue = New-Object System.Collections.Generic.List[string]
    foreach ($candidate in $candidates) {
        if (-not $candidate) { continue }
        if (-not (Test-Path -LiteralPath $candidate)) { continue }
        $v = Test-UatResiduePath -Path $candidate -Residue
        if ($v.Ok) {
            $line = Format-LinkSafeDelete $v
            if (-not $cleanup.Contains($line)) { $cleanup.Add($line) }
        } else {
            $refusedResidue.Add($v.Reason)
        }
    }
    foreach ($why in $refusedResidue) { Write-Host ("Residue NOT put in an elevated block (validation refused it): {0}" -f $why) }
    if ($cleanup.Count -gt 0) {
        Write-Host ""
        Write-Host "Scratch residue: a non-elevated user cannot delete a writer-created hardened sink with entries (by design)."
        if (($exitCode -eq 0) -and (Write-ElevatedBlock 'R25-Z' 'cleanup' $cleanup.ToArray())) {
            $r25zPrinted = $true
            Write-Host "Paste BLOCK R25-Z into an ELEVATED PowerShell."
            Write-Host "Paste BLOCK R25-Z after ``uat-126.1-r7-sink.ps1 -Phase prepare`` has printed its pinned hash, with R7-A..R7-S, so the r7 spanning row covers it."
        } else {
            Write-Host "This run did not pass: no elevated block is printed. Report the FAIL rows; the residue stays."
        }
    }
    $completed = Complete-ElevatedBlocks -Passed ($exitCode -eq 0)
    try {
        Write-R25State -ExitCode $exitCode -Printed $r25zPrinted
    } catch {
        Write-Host ("FAIL: the req-end-25 state could not be updated: {0}" -f $_.Exception.Message)
        $exitCode = 1
    }
}
exit $exitCode
