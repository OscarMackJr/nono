# uat-126.1-r5-sink.ps1 - round-5 receipt-sink UAT (Phase 126.1, plan 53).
#
# Measures the hardened receipt-sink model of plans 126.1-45..52 on scratch trees and
# proves that the printed elevated setup block can be pasted verbatim and freezes an
# existing legacy record without changing it. Two phases, both NON-elevated; the operator
# runs the printed block from an ELEVATED PowerShell between them:
#
#   powershell -NoProfile -File scripts/uat-126.1-r5-sink.ps1 -Phase prepare
#   (elevated) paste the lines between BEGIN PASTE and END PASTE
#   powershell -NoProfile -File scripts/uat-126.1-r5-sink.ps1 -Phase verify
#
# prepare:
#   (a) sink_acl_shape_live_readonly: the real sink's shape (READ only) and
#       `icacls <real sink>` (READ only);
#   (b) sink_acl_probe_live_child: a real WriteRestricted child against the writer-created
#       hardened sink (hardened_ow) and the legacy shapes; every hardened row must be denied;
#   (b2) sink_acl_probe_live_chain_hold: the chain-file hold on the legacy_real shape;
#   (c) creates <ScratchBase>\nono-r5-uat\receipts NON-elevated (user-owned: the legacy shape);
#   (d) sink_acl_seed_legacy: seeds one pre-upgrade chain file legacy-0001.jsonl with an
#       inherited DACL and one per-session directory, then logs their SHA-256 and icacls;
#   (e) prints the sink_setup_commands block for that scratch sink between BEGIN PASTE and
#       END PASTE (nothing else between the markers).
# verify:
#   sink_acl_probe_live_root over the administrator-built tree (sink_shape=Hardened, every
#   attempt denied); the seeded record and projection re-hashed (unchanged) and their icacls
#   compared with the prepare log ignoring the (I) inheritance markers; a new chain file
#   written by the probe.
# Both phases: the real C:\ProgramData\nono\receipts is only READ, and a before/after check
# (entry count, newest LastWriteTime) proves it was not touched.
#
# -ScratchBase (default C:\ProgramData) moves the scratch tree, e.g. to $env:TEMP for a
# local dry run of (c)-(e). The scratch root must not be under <ProgramData>\nono.
#
# Exit codes: 0 = every check PASS, 1 = a check FAILED or the harness could not run,
# 2 = refused because the shell is elevated.

param(
    [Parameter(Mandatory = $true)]
    [ValidateSet('prepare', 'verify')]
    [string]$Phase,
    [string]$ScratchBase = 'C:\ProgramData'
)

$ErrorActionPreference = 'Stop'
# cargo writes progress to stderr; never promote that to a terminating error.
$PSNativeCommandUseErrorActionPreference = $false

function Write-Check {
    param([string]$Name, [bool]$Ok, [string]$Detail)
    $verdict = if ($Ok) { 'PASS' } else { 'FAIL' }
    Write-Host ("[{0}] {1} - {2}" -f $verdict, $Name, $Detail)
    return $Ok
}

# ---------------------------------------------------------------------------
# Elevation refusal
# ---------------------------------------------------------------------------
$identity = [Security.Principal.WindowsIdentity]::GetCurrent()
$principal = New-Object Security.Principal.WindowsPrincipal($identity)
$isAdmin = $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)

Write-Host ("Round-5 receipt-sink UAT (phase 126.1, plan 53), phase: {0}" -f $Phase)
Write-Host ("whoami:   {0}" -f (& whoami))
Write-Host ("Elevated: {0}" -f $isAdmin)

if ($isAdmin) {
    Write-Host "REFUSED: this shell is elevated. Both phases run NON-elevated; only the pasted"
    Write-Host "block between them runs elevated. Re-run from a standard PowerShell window."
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
Write-Host ("Repo:     {0}" -f $repoRoot)
Write-Host ("HEAD:     {0}" -f (& git rev-parse --short HEAD 2>$null))

$programData = [Environment]::GetFolderPath('CommonApplicationData')
$realNono = Join-Path $programData 'nono'
$realSink = Join-Path $realNono 'receipts'
$root = Join-Path ([System.IO.Path]::GetFullPath($ScratchBase)) 'nono-r5-uat'
$sink = Join-Path $root 'receipts'
$statePath = Join-Path $env:TEMP 'uat-126.1-r5-sink-state.json'
$logPath = Join-Path $env:TEMP ("uat-126.1-r5-sink-{0}-{1}.log" -f $Phase, (Get-Date -Format 'yyyyMMdd-HHmmss'))
Write-Host ("Scratch:  {0}" -f $root)
Write-Host ("Log:      {0}" -f $logPath)
Write-Host ""

# Component-wise containment (never a string prefix): is $Child equal to or under $Parent?
function Test-PathUnder {
    param([string]$Child, [string]$Parent)
    $c = [System.IO.Path]::GetFullPath($Child).TrimEnd('\').Split('\')
    $p = [System.IO.Path]::GetFullPath($Parent).TrimEnd('\').Split('\')
    if ($c.Count -lt $p.Count) { return $false }
    for ($i = 0; $i -lt $p.Count; $i++) {
        if (-not [string]::Equals($c[$i], $p[$i], [StringComparison]::OrdinalIgnoreCase)) { return $false }
    }
    return $true
}

if (Test-PathUnder $root $realNono) {
    Write-Host "FAIL: the scratch root $root is under $realNono; this UAT never writes there."
    exit 1
}

function Add-Log {
    param([string[]]$Lines)
    $Lines | Add-Content -LiteralPath $logPath -Encoding UTF8
}

# Run one ignored test; returns @{ Output; Exit; Passed; Ok }.
function Invoke-LiveTest {
    param([string]$Name, [hashtable]$Env = @{})
    Write-Host "Running: cargo test -p nono-sandbox-cli --bin nono $Name -- --ignored --nocapture"
    $saved = @{}
    foreach ($k in $Env.Keys) {
        $saved[$k] = [Environment]::GetEnvironmentVariable($k, 'Process')
        [Environment]::SetEnvironmentVariable($k, $Env[$k], 'Process')
        Write-Host ("  with {0}={1}" -f $k, $Env[$k])
    }
    $prevPref = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        $out = & cargo test -p nono-sandbox-cli --bin nono $Name -- --ignored --nocapture 2>&1 |
            ForEach-Object { "$_" }
        $exit = $LASTEXITCODE
    } finally {
        $ErrorActionPreference = $prevPref
        foreach ($k in $Env.Keys) { [Environment]::SetEnvironmentVariable($k, $saved[$k], 'Process') }
    }
    Add-Log (@("===== $Name =====") + $out)
    $text = $out -join "`n"
    $passed = 0
    if ($text -match 'test result: ok\. (\d+) passed') { $passed = [int]$Matches[1] }
    $lineOk = $text -match ("test [^\r\n]*::{0} \.\.\. ok" -f $Name)
    $out | Where-Object {
        $_ -match '^(running \d+ test|test .+ \.\.\. |test result:|sink_acl_|chain_hold_probe|real_sink_shape|thread .+ panicked|error)'
    } | ForEach-Object { Write-Host "  $_" }
    return @{ Output = $out; Exit = $exit; Passed = $passed; Ok = (($exit -eq 0) -and ($passed -ge 1) -and $lineOk) }
}

# Every `<field>_denied=<v>` on a measurement line must be `true` (and at least one exists).
function Test-AllDenied {
    param([string]$Line)
    if (-not $Line) { return $false }
    $found = [regex]::Matches($Line, '\b(\w+_denied)=(\w+)')
    if ($found.Count -eq 0) { return $false }
    foreach ($m in $found) { if ($m.Groups[2].Value -ne 'true') { return $false } }
    return $true
}

function Get-Field {
    param([string]$Line, [string]$Field)
    if ($Line -and ("$Line" -match ("\b{0}=(\S+)" -f $Field))) { return $Matches[1] }
    return $null
}

# READ-only snapshot of the real sink: entry count and newest LastWriteTime.
function Get-RealSinkSnapshot {
    if (-not (Test-Path -LiteralPath $realSink)) { return 'absent' }
    $items = @(Get-ChildItem -LiteralPath $realSink -Force -ErrorAction SilentlyContinue)
    $newest = 0
    foreach ($i in $items) { if ($i.LastWriteTimeUtc.Ticks -gt $newest) { $newest = $i.LastWriteTimeUtc.Ticks } }
    $self = (Get-Item -LiteralPath $realSink -Force).LastWriteTimeUtc.Ticks
    return ("entries={0} newest={1} dir={2}" -f $items.Count, $newest, $self)
}

# Run a native command without letting its stderr become a terminating error
# (Windows PowerShell 5.1 turns redirected stderr into ErrorRecords). Returns
# @{ Out = stdout lines; Err = stderr lines; Exit }.
function Invoke-Native {
    param([string]$Exe, [string[]]$ArgList)
    $prevPref = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        $all = @(& $Exe @ArgList 2>&1)
        $exit = $LASTEXITCODE
    } finally {
        $ErrorActionPreference = $prevPref
    }
    $out = @($all | Where-Object { $_ -isnot [System.Management.Automation.ErrorRecord] } | ForEach-Object { "$_" })
    $err = @($all | Where-Object { $_ -is [System.Management.Automation.ErrorRecord] } | ForEach-Object { "$_" })
    return @{ Out = $out; Err = $err; Exit = $exit }
}

# SHA-256 of a file as lowercase hex, through .NET (no module load).
function Get-Sha256 {
    param([string]$Path)
    $sha = [System.Security.Cryptography.SHA256]::Create()
    try {
        $hash = $sha.ComputeHash([System.IO.File]::ReadAllBytes($Path))
    } finally {
        $sha.Dispose()
    }
    return (($hash | ForEach-Object { $_.ToString('x2') }) -join '')
}

# Owner and DACL of one object as SDDL, through .NET (no module load, no name lookup).
function Get-ObjectSddl {
    param([string]$Path)
    $sections = [System.Security.AccessControl.AccessControlSections]::Owner -bor [System.Security.AccessControl.AccessControlSections]::Access
    $item = Get-Item -LiteralPath $Path -Force
    return $item.GetAccessControl($sections).GetSecurityDescriptorSddlForm($sections)
}

# The effective ACL of one object in two normalized forms, both ignoring the
# inheritance markers (the freeze turns inherited ACEs into explicit ones):
# - Icacls: icacls stdout lines, path prefix and (I) removed, sorted;
# - Sddl:   the owner plus the ACE strings with the ID flag removed, sorted.
function Get-NormalizedAcl {
    param([string]$Path)
    $r = Invoke-Native 'icacls' @($Path)
    $lines = @()
    foreach ($l in $r.Out) {
        $t = $l
        if ($t.StartsWith($Path)) { $t = $t.Substring($Path.Length) }
        $t = $t.Trim()
        if ($t -eq '' -or $t -match '^Successfully processed' -or $t -match 'Failed processing') { continue }
        $lines += ($t -replace '\(I\)', '')
    }
    $sddl = Get-ObjectSddl $Path
    $owner = ''
    if ($sddl -match '^O:([^:]+?)(G:|D:)') { $owner = $Matches[1] }
    $aces = @([regex]::Matches($sddl, '\(([^)]*)\)') | ForEach-Object {
        $parts = $_.Groups[1].Value.Split(';')
        if ($parts.Count -ge 2) { $parts[1] = $parts[1].Replace('ID', '') }
        $parts -join ';'
    })
    return @{
        Raw = @($r.Out + $r.Err)
        Sddl = $sddl
        Icacls = (@($lines | Sort-Object) -join ' | ')
        Normalized = ("O:{0} {1}" -f $owner, (@($aces | Sort-Object) -join ''))
    }
}

$allOk = $true
$allOk = (Write-Check 'Elevation' (-not $isAdmin) 'shell is non-elevated; an elevated shell is refused with exit 2') -and $allOk
$realBefore = Get-RealSinkSnapshot
Add-Log @("real sink before: $realBefore")
$cleanup = @()

if ($Phase -eq 'prepare') {
    # (a) real sink shape and ACL, READ only
    $a = Invoke-LiveTest 'sink_acl_shape_live_readonly'
    $shapeLine = ($a.Output | Where-Object { $_ -match '^real_sink_shape=' } | Select-Object -First 1)
    $allOk = (Write-Check '(a) Real sink shape read (read-only)' ($a.Ok -and [bool]$shapeLine) $(if ($shapeLine) { $shapeLine } else { 'no real_sink_shape= line' })) -and $allOk
    $realAclRun = Invoke-Native 'icacls' @($realSink)
    $realAcl = @($realAclRun.Out)
    Add-Log (@("===== icacls $realSink (read only) =====") + $realAclRun.Out + $realAclRun.Err)
    if ($realAclRun.Err.Count -gt 0) { Write-Host ("  (icacls could not resolve {0} SID name(s); see the log)" -f $realAclRun.Err.Count) }
    Write-Host "  icacls $realSink (read only):"
    $realAcl | ForEach-Object { Write-Host "    $_" }

    # (b) live WriteRestricted child over every shape the executor can build
    $b = Invoke-LiveTest 'sink_acl_probe_live_child'
    $hLine = ($b.Output | Where-Object { $_ -match '^sink_acl_probe shape=hardened_ow ' } | Select-Object -First 1)
    $allOk = (Write-Check '(b) Hardened (writer-created) sink: every child attempt denied' ($b.Ok -and (Test-AllDenied $hLine)) $(if ($hLine) { 'sink_acl_probe shape=hardened_ow, every *_denied=true' } else { 'no hardened_ow line' })) -and $allOk
    foreach ($legacyName in @('legacy_real', 'cr01_grant')) {
        $lLine = ($b.Output | Where-Object { $_ -match ("^sink_acl_probe shape={0} " -f $legacyName) } | Select-Object -First 1)
        $allOk = (Write-Check ("(b) Legacy shape {0} measured" -f $legacyName) ([bool]$lLine) $(if ($lLine) { 'line printed (legacy rows are a measurement, not a pass/fail)' } else { 'no line' })) -and $allOk
    }
    $keptLine = ($b.Output | Where-Object { $_ -match 'sink_acl_probe scratch root kept: (\S+)' } | Select-Object -First 1)
    if ($keptLine -and ($keptLine -match 'kept: (\S+)')) { $cleanup += $Matches[1] }

    # (b2) chain-file hold on the legacy_real shape (plan 126.1-52)
    $h = Invoke-LiveTest 'sink_acl_probe_live_chain_hold'
    $chLine = ($h.Output | Where-Object { $_ -match '^chain_hold_probe ' } | Select-Object -First 1)
    $chOk = $h.Ok -and ((Get-Field $chLine 'own_delete_denied') -eq 'true') -and ((Get-Field $chLine 'foreign_delete_succeeded_control') -eq 'true') -and ((Get-Field $chLine 'writer_append_while_held') -eq 'true')
    $allOk = (Write-Check '(b2) Chain-file hold: own delete denied, foreign delete control succeeded, writer appends' $chOk $(if ($chLine) { $chLine } else { 'no chain_hold_probe line' })) -and $allOk

    # (c) the scratch legacy sink, created NON-elevated
    if (Test-Path -LiteralPath $root) {
        $allOk = (Write-Check '(c) Scratch tree is new' $false ("{0} already exists; remove it from an ELEVATED PowerShell (Remove-Item -Recurse -Force -LiteralPath '{0}') and re-run prepare" -f $root)) -and $allOk
    } else {
        New-Item -ItemType Directory -Force -Path $sink | Out-Null
        $owner = Get-ObjectSddl $sink
        if ($owner -match '^O:([^:]+?)(G:|D:)') { $owner = $Matches[1] }
        $allOk = (Write-Check '(c) Scratch legacy sink created non-elevated' (Test-Path -LiteralPath $sink) ("{0}, owner {1}" -f $sink, $owner)) -and $allOk

        # (d) seed the pre-upgrade record set
        $d = Invoke-LiveTest 'sink_acl_seed_legacy' @{ NONO_R5_SINK_ROOT = $root }
        $seedLine = ($d.Output | Where-Object { $_ -match '^sink_acl_seed ' } | Select-Object -First 1)
        $record = Join-Path $sink 'legacy-0001.jsonl'
        $projection = Join-Path (Join-Path $sink 'legacy-0001') 'legacy-0001.receipt.json'
        $seedOk = $d.Ok -and [bool]$seedLine -and (Test-Path -LiteralPath $record) -and (Test-Path -LiteralPath $projection)
        $recordHash = $null; $projectionHash = $null; $recordAcl = $null; $projectionAcl = $null
        if ($seedOk) {
            $recordHash = (Get-Sha256 $record)
            $projectionHash = (Get-Sha256 $projection)
            $printed = Get-Field $seedLine 'sha256'
            $seedOk = ($printed -eq $recordHash)
            $recordAcl = Get-NormalizedAcl $record
            $projectionAcl = Get-NormalizedAcl $projection
            Add-Log (@("===== icacls seeded record =====") + $recordAcl.Raw + @("===== icacls seeded projection =====") + $projectionAcl.Raw)
            Write-Host "  icacls $record :"
            $recordAcl.Raw | ForEach-Object { Write-Host "    $_" }
            $inherited = ($recordAcl.Sddl -match ';ID;') -and ($recordAcl.Sddl -notmatch 'D:P')
            $allOk = (Write-Check '(d) Seeded record has an inherited (pre-upgrade) ACL' $inherited $recordAcl.Sddl) -and $allOk
        }
        $allOk = (Write-Check '(d) Legacy record seeded' $seedOk $(if ($seedOk) { "legacy-0001.jsonl sha256=$recordHash; legacy-0001\legacy-0001.receipt.json sha256=$projectionHash" } else { 'seeding test failed or hash mismatch' })) -and $allOk

        # (e) the paste block, from the code's own sink_setup_commands
        $paste = @($d.Output | Where-Object { $_ -match '^PASTE\| ' } | ForEach-Object { $_.Substring(7) })
        $allOk = (Write-Check '(e) Setup block printed by sink_setup_commands' ($paste.Count -eq 12) ("{0} command lines (plan 126.1-58 block: 2 link checks, create, freeze, link listing, 3 parent, 4 sink)" -f $paste.Count)) -and $allOk
        if ($seedOk) {
            $state = [ordered]@{
                root = $root; record = $record; projection = $projection
                record_sha256 = $recordHash; projection_sha256 = $projectionHash
                record_acl = $recordAcl.Normalized; projection_acl = $projectionAcl.Normalized
                record_icacls = $recordAcl.Icacls; projection_icacls = $projectionAcl.Icacls
                record_sddl = $recordAcl.Sddl; projection_sddl = $projectionAcl.Sddl
                prepare_log = $logPath
            }
            $state | ConvertTo-Json | Set-Content -LiteralPath $statePath -Encoding UTF8
            Add-Log @("state written: $statePath")
        }
        if ($paste.Count -gt 0) {
            Add-Log (@('BEGIN PASTE') + $paste + @('END PASTE'))
            Write-Host ""
            Write-Host "From an ELEVATED PowerShell, paste the lines between the markers EXACTLY as printed:"
            Write-Host "BEGIN PASTE"
            $paste | ForEach-Object { Write-Host $_ }
            Write-Host "END PASTE"
            Write-Host ""
        }
    }
} else {
    if (-not (Test-Path -LiteralPath $statePath)) {
        Write-Host "FAIL: no prepare state at $statePath; run -Phase prepare first."
        exit 1
    }
    $state = Get-Content -LiteralPath $statePath -Raw | ConvertFrom-Json
    $allOk = (Write-Check 'Prepare state matches this scratch root' ($state.root -eq $root) ("state root {0}" -f $state.root)) -and $allOk
    $jsonlBefore = @(Get-ChildItem -LiteralPath $sink -Filter '*.jsonl' -Force -ErrorAction SilentlyContinue).Count

    $v = Invoke-LiveTest 'sink_acl_probe_live_root' @{ NONO_R5_SINK_ROOT = $root }
    $baLine = ($v.Output | Where-Object { $_ -match '^sink_acl_probe shape=hardened_ba ' } | Select-Object -First 1)
    # The test asserts sink_shape == Hardened before it builds the fixture, so a
    # hardened_ba line exists only if the shape check passed.
    if ($v.Ok -and $baLine) { Write-Host ("sink_shape=Hardened sink={0} (asserted by sink_acl_probe_live_root)" -f $sink) }
    $allOk = (Write-Check 'Administrator-built sink is hardened (sink_shape=Hardened)' ($v.Ok -and [bool]$baLine) $(if ($baLine) { 'sink_shape=Hardened' } else { 'the probe did not reach the fixture (shape not Hardened, or the test failed)' })) -and $allOk
    $allOk = (Write-Check 'Administrator-built sink: every child attempt denied (hardened_ba)' ($v.Ok -and (Test-AllDenied $baLine)) $(if ($baLine) { 'sink_acl_probe shape=hardened_ba, every *_denied=true' } else { 'no hardened_ba line' })) -and $allOk

    $recordNow = $null; $projectionNow = $null
    if (Test-Path -LiteralPath $state.record) { $recordNow = (Get-Sha256 $state.record) }
    if (Test-Path -LiteralPath $state.projection) { $projectionNow = (Get-Sha256 $state.projection) }
    $allOk = (Write-Check 'Seeded record unchanged (hash)' ($recordNow -eq $state.record_sha256) ("prepare {0}, now {1}" -f $state.record_sha256, $recordNow)) -and $allOk
    $allOk = (Write-Check 'Seeded projection unchanged and not moved (hash)' ($projectionNow -eq $state.projection_sha256) ("prepare {0}, now {1}" -f $state.projection_sha256, $projectionNow)) -and $allOk
    if ($recordNow) {
        $recordAcl = Get-NormalizedAcl $state.record
        Add-Log (@("===== icacls seeded record (after the setup) =====") + $recordAcl.Raw)
        Write-Host "  icacls $($state.record) :"
        $recordAcl.Raw | ForEach-Object { Write-Host "    $_" }
        $allOk = (Write-Check 'Seeded record effective ACL unchanged (SDDL owner + ACEs, ID flag ignored)' ($recordAcl.Normalized -eq $state.record_acl) ("prepare [{0}] now [{1}]" -f $state.record_acl, $recordAcl.Normalized)) -and $allOk
        $allOk = (Write-Check 'Seeded record icacls lines unchanged (ignoring (I))' ($recordAcl.Icacls -eq $state.record_icacls) ("prepare [{0}] now [{1}]" -f $state.record_icacls, $recordAcl.Icacls)) -and $allOk
    }
    if ($projectionNow) {
        $projectionAcl = Get-NormalizedAcl $state.projection
        Add-Log (@("===== icacls seeded projection (after the setup) =====") + $projectionAcl.Raw)
        $allOk = (Write-Check 'Seeded projection effective ACL unchanged (SDDL owner + ACEs, ID flag ignored)' ($projectionAcl.Normalized -eq $state.projection_acl) ("prepare [{0}] now [{1}]" -f $state.projection_acl, $projectionAcl.Normalized)) -and $allOk
    }
    $jsonlAfter = @(Get-ChildItem -LiteralPath $sink -Filter '*.jsonl' -Force -ErrorAction SilentlyContinue).Count
    $allOk = (Write-Check 'New chain file written by the probe' ($jsonlAfter -gt $jsonlBefore) ("*.jsonl in the sink: before {0}, after {1}" -f $jsonlBefore, $jsonlAfter)) -and $allOk
    $sinkAcl = Invoke-Native 'icacls' @($sink)
    Add-Log (@("===== icacls $sink (after the setup) =====") + $sinkAcl.Out + $sinkAcl.Err + @("sddl: " + (Get-ObjectSddl $sink)))
}

$realAfter = Get-RealSinkSnapshot
Add-Log @("real sink after: $realAfter")
$allOk = (Write-Check 'real_sink_untouched' ($realBefore -eq $realAfter) ("{0} (before {1}, after {2})" -f $realSink, $realBefore, $realAfter)) -and $allOk

if ($cleanup.Count -gt 0) {
    Write-Host ""
    Write-Host "Probe residue (a hardened sink with entries cannot be removed non-elevated); ELEVATED cleanup:"
    $cleanup | ForEach-Object { Write-Host ("  Remove-Item -Recurse -Force -LiteralPath '{0}'" -f $_) }
}

Write-Host ""
if ($allOk) {
    Write-Host "RESULT: PASS (all checks). Log: $logPath"
    exit 0
}
Write-Host "RESULT: FAIL (see FAIL rows above). Log: $logPath"
exit 1
