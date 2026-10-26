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
# design); the script then prints the elevated Remove-Item for it. No step writes to the
# real C:\ProgramData\nono\receipts by design. Plan 126.1-70 (R5-C-WR-04): the check
# `real_sink_untouched` compares a READ-only deep snapshot taken before and after
# (Get-SinkSnapshot: owner+DACL SDDL, mandatory labels, and a recursive listing of every
# entry's length, LastWriteTimeUtc, content SHA-256 and descriptor SHA-256). The full
# snapshots go to a log; the console shows their SHA-256 and entry count.

$ErrorActionPreference = 'Stop'
# cargo writes progress to stderr; never promote that to a terminating error.
$PSNativeCommandUseErrorActionPreference = $false

$TestName = 'agent_files_acl_live'
$SessionId = 'e2e-live-acl-0001'

function Write-Check {
    param([string]$Name, [bool]$Ok, [string]$Detail)
    $verdict = if ($Ok) { 'PASS' } else { 'FAIL' }
    Write-Host ("[{0}] {1} - {2}" -f $verdict, $Name, $Detail)
    return $Ok
}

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

# READ-only deep snapshot of the real machine sink (plan 126.1-70, R5-C-WR-04).
$programData = [Environment]::GetFolderPath('CommonApplicationData')
$realSink = Join-Path $programData 'nono\receipts'
# BEGIN Get-SinkSnapshot (plan 126.1-70, R5-C-WR-04; the same text in every UAT script)
# READ-only deep snapshot of a directory tree. Nothing is written, created or re-ACLed:
# descriptors are read through .NET (Owner and Access sections only; Audit would need
# SeSecurityPrivilege), labels through `icacls <path> /T /L` (display only, stderr kept out of
# the error stream: the real sink's dead-SID ACEs print "trust relationship" errors), and
# content through a read-only, share-everything open. Returns one string, one fact per line:
#   sddl=<root Owner+Access SDDL or 'unreadable'>
#   root_mtime=<root LastWriteTimeUtc ticks>
#   icacls_exit=<n> icacls_stderr_lines=<n>
#   label|<rel>|<Mandatory Label ACE text>          (every labelled entry, root = '.')
#   entry|<rel>|<length or 'd'>|<LastWriteTimeUtc ticks>|<content>|<descriptor>
# where <content> is the SHA-256 of the file bytes, 'dir', 'link' or 'unreadable', and
# <descriptor> is the SHA-256 of the entry's Owner+Access SDDL, 'link' or 'unreadable'.
# Links (reparse points) are listed, never followed or read through. Lines are sorted
# ordinally, so equal trees give byte-equal snapshots.
function Get-SinkSnapshot {
    param([string]$Path)
    if (-not [System.IO.Directory]::Exists($Path)) { return 'absent' }
    $sections = [System.Security.AccessControl.AccessControlSections]::Owner -bor [System.Security.AccessControl.AccessControlSections]::Access
    $sha = [System.Security.Cryptography.SHA256]::Create()
    try {
        $hex = { param([byte[]]$Bytes) (($Bytes | ForEach-Object { $_.ToString('x2') }) -join '') }
        $rootInfo = New-Object System.IO.DirectoryInfo($Path)
        $rootFull = $rootInfo.FullName.TrimEnd('\')
        $head = New-Object System.Collections.Generic.List[string]
        $body = New-Object System.Collections.Generic.List[string]
        try {
            $head.Add('sddl=' + $rootInfo.GetAccessControl($sections).GetSecurityDescriptorSddlForm($sections))
        } catch {
            $head.Add('sddl=unreadable')
        }
        $head.Add('root_mtime=' + $rootInfo.LastWriteTimeUtc.Ticks)

        # Recursive listing; a reparse point is listed and never descended into.
        $known = New-Object 'System.Collections.Generic.Dictionary[string,string]' ([StringComparer]::OrdinalIgnoreCase)
        $known[$rootFull] = '.'
        $pending = New-Object System.Collections.Generic.Stack[System.IO.DirectoryInfo]
        $pending.Push($rootInfo)
        while ($pending.Count -gt 0) {
            $dir = $pending.Pop()
            $dirRel = '.'
            if ($dir.FullName.TrimEnd('\').Length -gt $rootFull.Length) { $dirRel = $dir.FullName.Substring($rootFull.Length + 1) }
            try {
                $children = @($dir.GetFileSystemInfos())
            } catch {
                $body.Add(('entry|{0}|enumerate-unreadable' -f $dirRel))
                continue
            }
            foreach ($e in $children) {
                # Re-read the entry from its own file record: the copy in the parent's
                # directory index (what enumeration returns) is updated lazily by NTFS.
                $e.Refresh()
                $rel = $e.FullName.Substring($rootFull.Length + 1)
                $known[$e.FullName] = $rel
                $isLink = ($e.Attributes -band [System.IO.FileAttributes]::ReparsePoint) -ne 0
                $isDir = ($e.Attributes -band [System.IO.FileAttributes]::Directory) -ne 0
                $length = 'd'
                $content = 'dir'
                $descriptor = 'link'
                if ($isLink) {
                    $content = 'link'
                } else {
                    try {
                        $sddl = $e.GetAccessControl($sections).GetSecurityDescriptorSddlForm($sections)
                        $descriptor = & $hex ($sha.ComputeHash([System.Text.Encoding]::UTF8.GetBytes($sddl)))
                    } catch {
                        $descriptor = 'unreadable'
                    }
                }
                if (-not $isDir) {
                    $length = $e.Length
                    if (-not $isLink) {
                        $content = 'unreadable'
                        $stream = $null
                        try {
                            $share = [System.IO.FileShare]::ReadWrite -bor [System.IO.FileShare]::Delete
                            $stream = New-Object System.IO.FileStream($e.FullName, [System.IO.FileMode]::Open, [System.IO.FileAccess]::Read, $share)
                            $content = & $hex ($sha.ComputeHash($stream))
                        } catch {
                            $content = 'unreadable'
                        } finally {
                            if ($stream) { $stream.Dispose() }
                        }
                    }
                }
                $body.Add(('entry|{0}|{1}|{2}|{3}|{4}' -f $rel, $length, $e.LastWriteTimeUtc.Ticks, $content, $descriptor))
                if ($isDir -and -not $isLink) { $pending.Push($e) }
            }
        }

        # Mandatory labels of every entry: one display-only icacls over the tree.
        $prevPref = $ErrorActionPreference
        $ErrorActionPreference = 'Continue'
        try {
            $raw = @(& icacls $rootFull /T /L /Q 2>&1)
            $icaclsExit = $LASTEXITCODE
        } finally {
            $ErrorActionPreference = $prevPref
        }
        $outLines = @($raw | Where-Object { $_ -isnot [System.Management.Automation.ErrorRecord] } | ForEach-Object { "$_" })
        $errCount = @($raw | Where-Object { $_ -is [System.Management.Automation.ErrorRecord] }).Count
        $head.Add(('icacls_exit={0} icacls_stderr_lines={1}' -f $icaclsExit, $errCount))
        $current = '?'
        foreach ($line in $outLines) {
            if ($line.Trim() -eq '') { continue }
            $ace = $line.Trim()
            if ($line -notmatch '^\s') {
                # An object's first line: "<full path> <first ACE>". Take the longest known
                # path that the line starts with, followed by a space.
                $current = '?'
                $best = -1
                for ($i = $line.IndexOf(' '); $i -gt 0; $i = $line.IndexOf(' ', $i + 1)) {
                    $candidate = $line.Substring(0, $i)
                    if ($known.ContainsKey($candidate)) { $current = $known[$candidate]; $best = $i }
                }
                if ($best -gt 0) { $ace = $line.Substring($best + 1).Trim() }
            }
            if ($ace -match 'Mandatory Label') { $body.Add(('label|{0}|{1}' -f $current, $ace)) }
        }
        $body.Sort([StringComparer]::Ordinal)
        return ((@($head) + @($body)) -join "`n")
    } finally {
        $sha.Dispose()
    }
}

# The console form of a snapshot: its own SHA-256 and the number of entry lines.
function Get-SinkSnapshotSummary {
    param([string]$Snapshot)
    if ($Snapshot -eq 'absent') { return 'absent' }
    $sha = [System.Security.Cryptography.SHA256]::Create()
    try {
        $digest = (($sha.ComputeHash([System.Text.Encoding]::UTF8.GetBytes($Snapshot)) | ForEach-Object { $_.ToString('x2') }) -join '')
    } finally {
        $sha.Dispose()
    }
    $entries = @($Snapshot -split "`n" | Where-Object { $_.StartsWith('entry|') }).Count
    return ('sha256={0} entries={1}' -f $digest, $entries)
}
# END Get-SinkSnapshot
$realLogPath = Join-Path $env:TEMP ("uat-126.1-req-end-25-realsink-{0}.log" -f (Get-Date -Format 'yyyyMMdd-HHmmss'))
$realBefore = Get-SinkSnapshot $realSink
@("===== real sink before (read only): $realSink =====", $realBefore) | Add-Content -LiteralPath $realLogPath -Encoding UTF8

# Scratch sink root for the live tests (plan 126.1-53).
$scratchRoot = Join-Path $env:TEMP ("nono-r5-live-{0}" -f $PID)
New-Item -ItemType Directory -Force -Path $scratchRoot | Out-Null
$savedLiveRoot = $env:NONO_LIVE_SINK_ROOT
$env:NONO_LIVE_SINK_ROOT = $scratchRoot
Write-Host ("Scratch sink root (NONO_LIVE_SINK_ROOT): {0}" -f $scratchRoot)
Write-Host ("Real sink (read only): {0} [{1}]" -f $realSink, (Get-SinkSnapshotSummary $realBefore))
Write-Host ("Real sink snapshot log: {0}" -f $realLogPath)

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
$logPath = Join-Path $env:TEMP ("uat-126.1-req-end-25-{0}.log" -f (Get-Date -Format 'yyyyMMdd-HHmmss'))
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

$output | Set-Content -LiteralPath $logPath -Encoding UTF8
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

# Write denial: the test asserts no MARK in the receipt or the agent record, no file
# created in the session directory, both files still valid JSON (agent record
# schema-valid), and that the positive-control file WAS written (probe not blind).
$writeOk = $ranOk
$allOk = (Write-Check 'Both write attempts denied' $writeOk 'append to receipt and agent record and create-in-dir all denied; control file written (asserted inside the passing test)') -and $allOk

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
$plan19Fields = @('write_dac_denied', 'delete_denied', 'rename_denied', 'end_create_denied')
$measureLine = ($output | Where-Object { $_ -match 'agent_files_acl_live measurement:' } | Select-Object -First 1)
foreach ($field in $plan19Fields) {
    $value = $null
    if ($measureLine -and ("$measureLine" -match ("\b{0}=(\w+)" -f $field))) { $value = $Matches[1] }
    $fieldOk = ($value -eq 'true')
    $fieldDetail = if ($null -eq $value) { 'field missing from the measurement line' } else { "{0}={1}" -f $field, $value }
    Write-Host ("{0}: {1}" -f $field, $(if ($null -eq $value) { '<missing>' } else { $value }))
    $allOk = (Write-Check ("Child {0}" -f $field) $fieldOk $fieldDetail) -and $allOk
}

# token_arm: printed by the test from the receipt it read back. The test pins the
# ExecConfig shape `nono run` builds without windows_low_il_broker, for which
# select_windows_token_arm returns WriteRestricted.
$armOk = $false
if ($measure) {
    $arm = $measure.token_arm
    $armOk = $true
    Write-Host ""
    Write-Host ("token_arm (recorded by the test from the receipt): {0}" -f $arm)
    Write-Host "Copy this value into 126.1-UAT.md (O1 input for Liam)."
} else {
    Write-Host ""
    Write-Host "token_arm: NOT RECORDED (no measurement line). The arm this test pins is"
    Write-Host "WriteRestricted (non-PTY, no windows_low_il_broker), but it was not observed."
}
$allOk = (Write-Check 'token_arm recorded' $armOk $(if ($measure) { $measure.token_arm } else { 'not recorded' })) -and $allOk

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

$realAfter = Get-SinkSnapshot $realSink
@("===== real sink after (read only): $realSink =====", $realAfter) | Add-Content -LiteralPath $realLogPath -Encoding UTF8
# Non-vacuity: an existing sink whose own descriptor could not be read would compare equal
# on 'unreadable' alone.
$realReadable = ($realBefore -eq 'absent') -or $realBefore.StartsWith('sddl=O:')
$allOk = (Write-Check 'real_sink_untouched' (($realBefore -eq $realAfter) -and $realReadable) ("{0}: owner+DACL SDDL, mandatory labels and recursive (path, length, LastWriteTimeUtc, content SHA-256, descriptor SHA-256) compared read-only; before {1}, after {2}; snapshots in {3}" -f $realSink, (Get-SinkSnapshotSummary $realBefore), (Get-SinkSnapshotSummary $realAfter), $realLogPath)) -and $allOk

Write-Host ""
if ($allOk) {
    Write-Host "RESULT: PASS (all checks). Full cargo output: $logPath"
    $exitCode = 0
} else {
    Write-Host "RESULT: FAIL (see FAIL rows above). Full cargo output: $logPath"
    $exitCode = 1
}
} finally {
    $env:NONO_LIVE_SINK_ROOT = $savedLiveRoot
    Remove-Item -Recurse -Force -LiteralPath $scratchRoot -ErrorAction SilentlyContinue
    if (Test-Path -LiteralPath $scratchRoot) {
        Write-Host ""
        Write-Host "Scratch residue: the writer-created hardened sink holds chain files, which a non-elevated"
        Write-Host "user cannot delete (by design). ELEVATED cleanup:"
        Write-Host ("  Remove-Item -Recurse -Force -LiteralPath '{0}'" -f $scratchRoot)
    }
}
exit $exitCode
