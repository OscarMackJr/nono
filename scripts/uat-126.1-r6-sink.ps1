# uat-126.1-r6-sink.ps1 - round-6 receipt-sink UAT (Phase 126.1, plan 70).
#
# Drives the round-6 operator UAT. Every phase runs NON-elevated and refuses an elevated
# shell; the operator pastes the printed ELEVATED BLOCKs into an ELEVATED PowerShell between
# the phases:
#
#   powershell -NoProfile -File scripts/uat-126.1-r6-sink.ps1 -Phase prepare
#   (elevated) paste BLOCK R6-A, then BLOCK R6-B
#   powershell -NoProfile -File scripts/uat-126.1-r6-sink.ps1 -Phase verify
#   (elevated) paste BLOCK R6-C
#   powershell -NoProfile -File scripts/uat-126.1-r6-sink.ps1 -Phase verify-hint
#   (elevated) paste BLOCK R6-Z (cleanup)
#
# Every elevated step is printed as a NAMED block, and nothing but commands sits between its
# markers:
#   ===== BEGIN ELEVATED BLOCK R6-<X>: <purpose> =====
#   <commands>
#   ===== END ELEVATED BLOCK R6-<X> =====
# The four blocks, in paste order:
#   ===== BEGIN ELEVATED BLOCK R6-A: harden the scratch sink and its parent =====   (after prepare)
#   ===== BEGIN ELEVATED BLOCK R6-B: create the two probe sinks =====              (after prepare)
#   ===== BEGIN ELEVATED BLOCK R6-C: apply the hint's own commands to the hint sink =====  (after verify)
#   ===== BEGIN ELEVATED BLOCK R6-Z: cleanup =====                                  (after verify-hint)
# Each block is also written to %TEMP%\uat-126.1-r6-block-R6-<X>.ps1 for reference. No other
# console line starts with '=====', and the PASTE|/HINT| lines the tests print go to the log
# only, so no step's output can be mistaken for a block.
#
# prepare:
#   (1) sink_acl_shape_live_readonly: the real sink's verdict and reason (READ only);
#   (2) the non-elevated live probes, each line printed: premise_probe_* (plan 54),
#       sink_verdict_* (plans 55-57, the junction and ancestor rules), sink_acl_probe_live_child,
#       sink_acl_probe_live_chain_hold (plan 52), chain_hold_live_real_launch (plan 67),
#       broker_segment_hold_live_low_il (plan 61), and, only when the scratch base is
#       %ProgramData% itself, agent_acl_live_user_created_programdata_dir_refused (plan 55;
#       it creates and removes %ProgramData%\nono-acl-live-<pid>);
#   (3) creates <ScratchBase>\nono-r6-uat\receipts NON-elevated (the legacy shape) and seeds it
#       with sink_acl_seed_legacy, logging the record's hashes and SDDL;
#   (4) BLOCK R6-A "harden the scratch sink and its parent": the code's own
#       sink_setup_commands for that sink, printed by sink_acl_print_setup_block;
#   (5) BLOCK R6-B "create the two probe sinks": nono-r6-hint\receipts with an inherited,
#       administrator-owned DACL, and nono-r6-foreign\receipts in the hardened capped shape
#       under a hardened parent, then owned by LOCAL SERVICE.
# verify:
#   (a) sink_acl_probe_live_root on nono-r6-uat with NO test seam (the real chain, parent
#       included): sink_shape=Hardened and every hardened_ba attempt denied;
#   (b) the seeded record and projection: hashes and effective ACLs unchanged;
#   (c) sink_verdict_live_print on nono-r6-foreign: Legacy(ForeignOwner);
#   (d) sink_hint_live_print on nono-r6-hint: the "cannot guard" hint, ending on the prose
#       terminator that carries (HRESULT: 0x...), with no HRESULT on a command line; its
#       commands become BLOCK R6-C "apply the hint's own commands to the hint sink".
# verify-hint:
#   sink_verdict_live_print on nono-r6-hint: Hardened; then BLOCK R6-Z "cleanup".
# Every phase: the real C:\ProgramData\nono is only READ. A read-only deep snapshot of its
# receipts (Get-SinkSnapshot: owner+DACL SDDL, mandatory labels, recursive content and
# descriptor hashes) is taken at start and end, and `real_sink_untouched` requires them equal.
#
# -ScratchBase (default C:\ProgramData) moves the three scratch roots, e.g. to a %TEMP%
# directory for a local dry run of prepare. It must not be under <ProgramData>\nono.
#
# Exit codes: 0 = every check PASS, 1 = a check FAILED or the harness could not run,
# 2 = refused because the shell is elevated.

param(
    [Parameter(Mandatory = $true)]
    [ValidateSet('prepare', 'verify', 'verify-hint')]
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

Write-Host ("Round-6 receipt-sink UAT (phase 126.1, plan 70), phase: {0}" -f $Phase)
Write-Host ("whoami:   {0}" -f (& whoami))
Write-Host ("Elevated: {0}" -f $isAdmin)

if ($isAdmin) {
    Write-Host "REFUSED: this shell is elevated. Every phase runs NON-elevated; only the named"
    Write-Host "ELEVATED BLOCKs run elevated. Re-run from a standard PowerShell window."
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
$base = [System.IO.Path]::GetFullPath($ScratchBase).TrimEnd('\')
$uatRoot = Join-Path $base 'nono-r6-uat'
$uatSink = Join-Path $uatRoot 'receipts'
$hintRoot = Join-Path $base 'nono-r6-hint'
$hintSink = Join-Path $hintRoot 'receipts'
$foreignRoot = Join-Path $base 'nono-r6-foreign'
$foreignSink = Join-Path $foreignRoot 'receipts'
$statePath = Join-Path $env:TEMP 'uat-126.1-r6-sink-state.json'
$logPath = Join-Path $env:TEMP ("uat-126.1-r6-sink-{0}-{1}.log" -f $Phase, (Get-Date -Format 'yyyyMMdd-HHmmss'))
Write-Host ("Scratch:  {0} (nono-r6-uat, nono-r6-hint, nono-r6-foreign)" -f $base)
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

foreach ($scratch in @($uatRoot, $hintRoot, $foreignRoot)) {
    if (Test-PathUnder $scratch $realNono) {
        Write-Host "FAIL: the scratch root $scratch is under $realNono; this UAT never writes there."
        exit 1
    }
}
$scratchIsProgramData = [string]::Equals($base, $programData.TrimEnd('\'), [StringComparison]::OrdinalIgnoreCase)

function Add-Log {
    param([string[]]$Lines)
    $Lines | Add-Content -LiteralPath $logPath -Encoding UTF8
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

# The console lines a test run shows: progress, measurements and failures. PASTE| and HINT|
# lines are never echoed (they go to the log), so only the named blocks show commands.
$ShownLine = '^(running \d+ test|test .+ \.\.\. |test result:|premise_probe |sink_acl_|chain_hold_|broker_|real_sink_verdict|sink_verdict=|thread .+ panicked|error)'

# Run cargo test; returns @{ Output; Exit; Passed; Ok }. $Selector picks the package and
# target, $Filter the test name; $Exact names one test whose `... ok` line must be present.
function Invoke-CargoTest {
    param(
        [string[]]$Selector,
        [string]$Filter,
        [switch]$Ignored,
        [hashtable]$Env = @{},
        [int]$MinPassed = 1,
        [string]$Exact = ''
    )
    $cargoArgs = @('test') + $Selector + @($Filter, '--')
    if ($Ignored) { $cargoArgs += '--ignored' }
    # No --test-threads=1: with one thread libtest prints `test <name> ... ` BEFORE the
    # test's own output (gluing its first line on) and the verdict on a later line.
    $cargoArgs += '--nocapture'
    Write-Host ("Running: cargo {0}" -f ($cargoArgs -join ' '))
    $saved = @{}
    foreach ($k in $Env.Keys) {
        $saved[$k] = [Environment]::GetEnvironmentVariable($k, 'Process')
        [Environment]::SetEnvironmentVariable($k, $Env[$k], 'Process')
        Write-Host ("  with {0}={1}" -f $k, $Env[$k])
    }
    $prevPref = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        $raw = @(& cargo @cargoArgs 2>&1 | ForEach-Object { "$_" })
        $exit = $LASTEXITCODE
    } finally {
        $ErrorActionPreference = $prevPref
        foreach ($k in $Env.Keys) { [Environment]::SetEnvironmentVariable($k, $saved[$k], 'Process') }
    }
    # Defense in depth: split a test's output glued onto a `test <name> ... ` line, so every
    # measurement, PASTE| and HINT| line starts a line of its own.
    $out = @()
    foreach ($line in $raw) {
        if (($line -match '^(test \S+ \.\.\. )(.+)$') -and ($Matches[2] -notmatch '^(ok|FAILED|ignored)')) {
            $out += $Matches[1].TrimEnd()
            $out += $Matches[2]
        } else {
            $out += $line
        }
    }
    Add-Log (@("----- cargo $($cargoArgs -join ' ') -----") + $raw)
    $text = $out -join "`n"
    $passed = 0
    foreach ($m in [regex]::Matches($text, 'test result: ok\. (\d+) passed')) { $passed += [int]$m.Groups[1].Value }
    $lineOk = $true
    if ($Exact) { $lineOk = $text -match ("test [^\r\n]*::{0} \.\.\. ok" -f $Exact) }
    $out | Where-Object { $_ -match $ShownLine } | ForEach-Object { Write-Host "  $_" }
    return @{ Output = $out; Exit = $exit; Passed = $passed; Ok = (($exit -eq 0) -and ($passed -ge $MinPassed) -and $lineOk) }
}

$CliBin = @('-p', 'nono-sandbox-cli', '--bin', 'nono')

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

function Get-FirstLine {
    param($Output, [string]$Pattern)
    return ($Output | Where-Object { $_ -match $Pattern } | Select-Object -First 1)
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

# The effective ACL of one object, ignoring the inheritance markers (the freeze turns
# inherited ACEs into explicit ones): the owner plus the ACE strings with the ID flag
# removed, sorted (the plan-53 comparison).
function Get-NormalizedAcl {
    param([string]$Path)
    $sddl = Get-ObjectSddl $Path
    $owner = ''
    if ($sddl -match '^O:([^:]+?)(G:|D:)') { $owner = $Matches[1] }
    $aces = @([regex]::Matches($sddl, '\(([^)]*)\)') | ForEach-Object {
        $parts = $_.Groups[1].Value.Split(';')
        if ($parts.Count -ge 2) { $parts[1] = $parts[1].Replace('ID', '') }
        $parts -join ';'
    })
    return @{ Sddl = $sddl; Normalized = ("O:{0} {1}" -f $owner, (@($aces | Sort-Object) -join '')) }
}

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

# Print one named elevated block and save it for reference. Refuses an empty block and any
# command line that could read as a marker.
function Write-ElevatedBlock {
    param([string]$Id, [string]$Purpose, [string[]]$Commands)
    $bad = @($Commands | Where-Object { ($_.Trim() -eq '') -or $_.StartsWith('=====') -or $_.StartsWith('PASTE|') -or $_.StartsWith('HINT|') })
    if (($Commands.Count -eq 0) -or ($bad.Count -gt 0)) { return $false }
    $begin = "===== BEGIN ELEVATED BLOCK {0}: {1} =====" -f $Id, $Purpose
    $end = "===== END ELEVATED BLOCK {0} =====" -f $Id
    $file = Join-Path $env:TEMP ("uat-126.1-r6-block-{0}.ps1" -f $Id)
    $Commands | Set-Content -LiteralPath $file -Encoding UTF8
    Add-Log (@($begin) + $Commands + @($end, "(saved as $file)"))
    Write-Host ""
    Write-Host $begin
    $Commands | ForEach-Object { Write-Host $_ }
    Write-Host $end
    Write-Host ("(block {0} saved as {1})" -f $Id, $file)
    Write-Host ""
    return $true
}

$allOk = $true
$allOk = (Write-Check 'Elevation' (-not $isAdmin) 'shell is non-elevated; an elevated shell is refused with exit 2') -and $allOk
$realBefore = Get-SinkSnapshot $realSink
Add-Log @("===== real sink before (read only): $realSink =====", $realBefore)
Write-Host ("Real sink (read only): {0} [{1}]" -f $realSink, (Get-SinkSnapshotSummary $realBefore))
$residue = @()
$next = ''

if ($Phase -eq 'prepare') {
    # (1) real sink verdict and reason, READ only
    $a = Invoke-CargoTest $CliBin 'sink_acl_shape_live_readonly' -Ignored -Exact 'sink_acl_shape_live_readonly'
    $vLine = Get-FirstLine $a.Output '^real_sink_verdict='
    $allOk = (Write-Check '(1) Real sink verdict read (read-only)' ($a.Ok -and [bool]$vLine) $(if ($vLine) { $vLine } else { 'no real_sink_verdict= line' })) -and $allOk

    # (2) the non-elevated live probes
    $p = Invoke-CargoTest @('-p', 'nono-sandbox', '--lib') 'premise_probe_' -Ignored -MinPassed 5
    $pj = Get-FirstLine $p.Output '^premise_probe junction '
    $ph = Get-FirstLine $p.Output '^premise_probe held_dir '
    $pw = Get-FirstLine $p.Output '^premise_probe walk_junction '
    $premiseOk = $p.Ok -and ((Get-Field $pj 'holding_refused') -eq 'true') -and ((Get-Field $pj 'read_only_refused') -eq 'true') -and ((Get-Field $ph 'holding_child_rename_denied') -eq 'true') -and ((Get-Field $ph 'holding_child_delete_denied') -eq 'true') -and ((Get-Field $pw 'walk_intermediate_junction_refused') -eq 'true')
    $allOk = (Write-Check '(2) Plan-54 premises (5 probes): junction refused, held dir pins its child, walk refuses a junction' $premiseOk ("{0} passed" -f $p.Passed)) -and $allOk

    $sv = Invoke-CargoTest $CliBin 'sink_verdict_' -MinPassed 5
    $allOk = (Write-Check '(2) sink_verdict_* rules (junction, ancestor junction, untrusted ancestor, label read, 8.3)' $sv.Ok ("{0} passed" -f $sv.Passed)) -and $allOk

    $c = Invoke-CargoTest $CliBin 'sink_acl_probe_live_child' -Ignored -Exact 'sink_acl_probe_live_child'
    $hLine = Get-FirstLine $c.Output '^sink_acl_probe shape=hardened_ow '
    $allOk = (Write-Check '(2) Hardened (writer-created) sink: every child attempt denied' ($c.Ok -and (Test-AllDenied $hLine)) $(if ($hLine) { 'sink_acl_probe shape=hardened_ow, every *_denied=true' } else { 'no hardened_ow line' })) -and $allOk
    foreach ($legacyName in @('legacy_real', 'cr01_grant')) {
        $lLine = Get-FirstLine $c.Output ("^sink_acl_probe shape={0} " -f $legacyName)
        $allOk = (Write-Check ("(2) Legacy shape {0} measured" -f $legacyName) ([bool]$lLine) $(if ($lLine) { 'line printed (legacy rows are a measurement, not a pass/fail)' } else { 'no line' })) -and $allOk
    }
    $kept = Get-FirstLine $c.Output 'sink_acl_probe scratch root kept: (\S+)'
    if ($kept -and ($kept -match 'kept: (\S+)')) { $residue += $Matches[1] }

    $h = Invoke-CargoTest $CliBin 'sink_acl_probe_live_chain_hold' -Ignored -Exact 'sink_acl_probe_live_chain_hold'
    $chLine = Get-FirstLine $h.Output '^chain_hold_probe '
    $chOk = $h.Ok -and ((Get-Field $chLine 'own_delete_denied') -eq 'true') -and ((Get-Field $chLine 'foreign_delete_succeeded_control') -eq 'true') -and ((Get-Field $chLine 'writer_append_while_held') -eq 'true')
    $allOk = (Write-Check '(2) Chain-file hold (plan 52): own delete denied, foreign delete control succeeded, writer appends' $chOk $(if ($chLine) { $chLine } else { 'no chain_hold_probe line' })) -and $allOk

    $l = Invoke-CargoTest $CliBin 'chain_hold_live_real_launch' -Ignored -Exact 'chain_hold_live_real_launch'
    $lLine = Get-FirstLine $l.Output '^chain_hold_launch_probe '
    $lOk = $l.Ok -and ((Get-Field $lLine 'own_chain_survived') -eq 'true') -and ((Get-Field $lLine 'foreign_deleted_control') -eq 'true')
    $allOk = (Write-Check '(2) Real-launch chain hold (plan 67): own chain survived, unheld control deleted' $lOk $(if ($lLine) { $lLine } else { 'no chain_hold_launch_probe line' })) -and $allOk

    $b = Invoke-CargoTest @('--workspace', '--bin', 'nono-shell-broker') 'broker_segment_hold_live_low_il' -Ignored -Exact 'broker_segment_hold_live_low_il'
    $bLine = Get-FirstLine $b.Output '^broker_hold_probe '
    $bOk = $b.Ok -and ((Get-Field $bLine 'own_delete_denied') -eq 'true') -and ((Get-Field $bLine 'own_rename_denied') -eq 'true') -and ((Get-Field $bLine 'foreign_delete_succeeded_control') -eq 'true')
    $allOk = (Write-Check '(2) Broker segment hold (plan 61): own delete and rename denied, foreign delete control succeeded' $bOk $(if ($bLine) { $bLine } else { 'no broker_hold_probe line' })) -and $allOk

    foreach ($o in @($c.Output + $h.Output + $l.Output + $b.Output)) {
        if ($o -match "NOT removed \([^)]*\): (\S+)") { $residue += $Matches[1] }
    }

    if ($scratchIsProgramData) {
        $u = Invoke-CargoTest $CliBin 'agent_acl_live_user_created_programdata_dir_refused' -Ignored -Exact 'agent_acl_live_user_created_programdata_dir_refused'
        $allOk = (Write-Check '(2) A user-created %ProgramData% directory is refused for the owner rule (plan 55)' $u.Ok ("{0} passed" -f $u.Passed)) -and $allOk
    } else {
        Write-Host ("[SKIP] (2) agent_acl_live_user_created_programdata_dir_refused - it writes under {0}; runs only with the default -ScratchBase" -f $programData)
    }

    # (3) the scratch legacy sink, created NON-elevated, then seeded
    $state = $null
    if (Test-Path -LiteralPath $uatRoot) {
        $allOk = (Write-Check '(3) Scratch tree is new' $false ("{0} already exists; remove it with BLOCK R6-Z of the last run (elevated) and re-run prepare" -f $uatRoot)) -and $allOk
    } else {
        New-Item -ItemType Directory -Force -Path $uatSink | Out-Null
        $ownerSddl = Get-ObjectSddl $uatSink
        $owner = if ($ownerSddl -match '^O:([^:]+?)(G:|D:)') { $Matches[1] } else { '?' }
        $allOk = (Write-Check '(3) Scratch legacy sink created non-elevated' (Test-Path -LiteralPath $uatSink) ("{0}, owner {1}" -f $uatSink, $owner)) -and $allOk

        $d = Invoke-CargoTest $CliBin 'sink_acl_seed_legacy' -Ignored -Exact 'sink_acl_seed_legacy' -Env @{ NONO_R5_SINK_ROOT = $uatRoot }
        $seedLine = Get-FirstLine $d.Output '^sink_acl_seed '
        $record = Join-Path $uatSink 'legacy-0001.jsonl'
        $projection = Join-Path (Join-Path $uatSink 'legacy-0001') 'legacy-0001.receipt.json'
        $seedOk = $d.Ok -and [bool]$seedLine -and (Test-Path -LiteralPath $record) -and (Test-Path -LiteralPath $projection)
        if ($seedOk) {
            $recordHash = Get-Sha256 $record
            $projectionHash = Get-Sha256 $projection
            $seedOk = ((Get-Field $seedLine 'sha256') -eq $recordHash)
            $recordAcl = Get-NormalizedAcl $record
            $projectionAcl = Get-NormalizedAcl $projection
            Add-Log @("seeded record sddl: $($recordAcl.Sddl)", "seeded projection sddl: $($projectionAcl.Sddl)")
            $inherited = ($recordAcl.Sddl -match ';ID;') -and ($recordAcl.Sddl -notmatch 'D:P')
            $allOk = (Write-Check '(3) Seeded record has an inherited (pre-upgrade) ACL' $inherited $recordAcl.Sddl) -and $allOk
            $state = [ordered]@{
                base = $base; uat_root = $uatRoot; record = $record; projection = $projection
                record_sha256 = $recordHash; projection_sha256 = $projectionHash
                record_acl = $recordAcl.Normalized; projection_acl = $projectionAcl.Normalized
                prepare_log = $logPath
            }
        }
        $allOk = (Write-Check '(3) Legacy record seeded' $seedOk $(if ($seedOk) { "legacy-0001.jsonl sha256=$recordHash; legacy-0001\legacy-0001.receipt.json sha256=$projectionHash" } else { 'seeding test failed or hash mismatch' })) -and $allOk

        # (4) BLOCK R6-A, from the code's own sink_setup_commands
        $s = Invoke-CargoTest $CliBin 'sink_acl_print_setup_block' -Ignored -Exact 'sink_acl_print_setup_block' -Env @{ NONO_R6_SINK = $uatSink }
        $blockA = @($s.Output | Where-Object { $_ -match '^PASTE\| ' } | ForEach-Object { $_.Substring(7) })
        $seedPaste = @($d.Output | Where-Object { $_ -match '^PASTE\| ' } | ForEach-Object { $_.Substring(7) })
        $allOk = (Write-Check '(4) Setup block printed by sink_setup_commands' ($s.Ok -and ($blockA.Count -eq 12)) ("{0} command lines (plan 126.1-58: 2 link checks, create, freeze, link listing, 3 parent, 4 sink)" -f $blockA.Count)) -and $allOk
        $allOk = (Write-Check '(4) The seeding test printed the same block' (($blockA -join "`n") -ceq ($seedPaste -join "`n")) ("{0} = {1} lines" -f $blockA.Count, $seedPaste.Count)) -and $allOk
        $namesSink = @($blockA | Where-Object { $_.Contains("'$uatSink'") }).Count -ge 1
        $allOk = (Write-Check '(4) The block names the scratch sink, never the real one' ($namesSink -and (@($blockA | Where-Object { $_.Contains("'$realSink'") -or $_.Contains("'$realNono'") }).Count -eq 0)) $uatSink) -and $allOk
        if ($blockA.Count -gt 0) {
            $allOk = (Write-Check '(4) BLOCK R6-A printed' (Write-ElevatedBlock 'R6-A' 'harden the scratch sink and its parent' $blockA) 'between its named markers') -and $allOk
        }
    }

    # (5) BLOCK R6-B: the two probe sinks (fixed commands)
    # The owner is set BEFORE the capped DACL. When an object's owner changes,
    # Windows marks its explicit OWNER RIGHTS ACEs inherit-only, so setting
    # the owner last leaves an uncapped foreign owner, which is correctly
    # Legacy(Descriptor), not the Legacy(ForeignOwner) shape (c) probes
    # (fifth UAT run, 2026-10-26).
    $blockB = @(
        "New-Item -ItemType Directory -Force -Path '$hintSink' | Out-Null",
        "New-Item -ItemType Directory -Force -Path '$foreignRoot' | Out-Null",
        "takeown /F '$foreignRoot' /A",
        "icacls '$foreignRoot' /inheritance:r /grant:r `"*S-1-5-18:(OI)(CI)F`" `"*S-1-5-32-544:(OI)(CI)F`" `"*S-1-5-32-545:(OI)(CI)RX`"",
        "icacls '$foreignRoot' /grant `"*S-1-5-32-545:(CI)(WD,AD)`"",
        "New-Item -ItemType Directory -Force -Path '$foreignSink' | Out-Null",
        "icacls '$foreignSink' /setowner *S-1-5-19",
        "icacls '$foreignSink' /inheritance:r /grant:r `"*S-1-5-18:(OI)(CI)(F)`" `"*S-1-5-32-544:(OI)(CI)(F)`" `"*S-1-5-32-545:(RD,X,RA,REA,RC,S,WD,AD)`" `"*S-1-3-4:(RX)`""
    )
    $preexisting = @(@($hintRoot, $foreignRoot) | Where-Object { Test-Path -LiteralPath $_ })
    $allOk = (Write-Check '(5) Probe sink roots are new' ($preexisting.Count -eq 0) $(if ($preexisting.Count -eq 0) { "$hintRoot, $foreignRoot absent" } else { ("already exist: {0}; remove them with BLOCK R6-Z of the last run (elevated) and re-run prepare" -f ($preexisting -join ', ')) })) -and $allOk
    $allOk = (Write-Check '(5) BLOCK R6-B printed' (Write-ElevatedBlock 'R6-B' 'create the two probe sinks' $blockB) 'between its named markers') -and $allOk

    if ($state) {
        $state['residue'] = @($residue)
        $state | ConvertTo-Json | Set-Content -LiteralPath $statePath -Encoding UTF8
        Add-Log @("state written: $statePath")
    }
    $next = 'Next: paste BLOCK R6-A, then BLOCK R6-B, each into an ELEVATED PowerShell, then run -Phase verify'
} else {
    if (-not (Test-Path -LiteralPath $statePath)) {
        Write-Host "FAIL: no prepare state at $statePath; run -Phase prepare first."
        exit 1
    }
    $state = Get-Content -LiteralPath $statePath -Raw | ConvertFrom-Json
    $allOk = (Write-Check 'Prepare state matches this scratch base' ($state.base -eq $base) ("state base {0}" -f $state.base)) -and $allOk
    $residue = @($state.residue | Where-Object { $_ })
}

if ($Phase -eq 'verify') {
    # (a) the administrator-built sink, with NO test seam (the real chain, parent included)
    $jsonlBefore = @(Get-ChildItem -LiteralPath $uatSink -Filter '*.jsonl' -Force -ErrorAction SilentlyContinue).Count
    $v = Invoke-CargoTest $CliBin 'sink_acl_probe_live_root' -Ignored -Exact 'sink_acl_probe_live_root' -Env @{ NONO_R5_SINK_ROOT = $uatRoot }
    $baLine = Get-FirstLine $v.Output '^sink_acl_probe shape=hardened_ba '
    # The test asserts sink_verdict == Hardened (no seam) before it builds the fixture, so a
    # hardened_ba line exists only if the whole chain is trusted.
    if ($v.Ok -and $baLine) { Write-Host ("sink_shape=Hardened sink={0} (asserted by sink_acl_probe_live_root, real chain)" -f $uatSink) }
    $allOk = (Write-Check '(a) BLOCK R6-A produced a trusted chain (sink_shape=Hardened, no seam)' ($v.Ok -and [bool]$baLine) $(if ($baLine) { 'sink_shape=Hardened' } else { 'the probe did not reach the fixture (shape not Hardened, or the test failed)' })) -and $allOk
    $allOk = (Write-Check '(a) Every hardened_ba child attempt denied' ($v.Ok -and (Test-AllDenied $baLine)) $(if ($baLine) { 'sink_acl_probe shape=hardened_ba, every *_denied=true' } else { 'no hardened_ba line' })) -and $allOk
    $jsonlAfter = @(Get-ChildItem -LiteralPath $uatSink -Filter '*.jsonl' -Force -ErrorAction SilentlyContinue).Count
    $allOk = (Write-Check '(a) New chain file written by the probe' ($jsonlAfter -gt $jsonlBefore) ("*.jsonl before {0}, after {1}" -f $jsonlBefore, $jsonlAfter)) -and $allOk

    # (b) the seeded record set is frozen, not changed
    $recordNow = $null; $projectionNow = $null
    if (Test-Path -LiteralPath $state.record) { $recordNow = Get-Sha256 $state.record }
    if (Test-Path -LiteralPath $state.projection) { $projectionNow = Get-Sha256 $state.projection }
    $allOk = (Write-Check '(b) Seeded record unchanged (hash)' ($recordNow -eq $state.record_sha256) ("prepare {0}, now {1}" -f $state.record_sha256, $recordNow)) -and $allOk
    $allOk = (Write-Check '(b) Seeded projection unchanged and not moved (hash)' ($projectionNow -eq $state.projection_sha256) ("prepare {0}, now {1}" -f $state.projection_sha256, $projectionNow)) -and $allOk
    if ($recordNow) {
        $recordAcl = Get-NormalizedAcl $state.record
        $allOk = (Write-Check '(b) Seeded record effective ACL unchanged (owner + ACEs, ID flag ignored)' ($recordAcl.Normalized -eq $state.record_acl) ("prepare [{0}] now [{1}]" -f $state.record_acl, $recordAcl.Normalized)) -and $allOk
    }
    if ($projectionNow) {
        $projectionAcl = Get-NormalizedAcl $state.projection
        $allOk = (Write-Check '(b) Seeded projection effective ACL unchanged (owner + ACEs, ID flag ignored)' ($projectionAcl.Normalized -eq $state.projection_acl) ("prepare [{0}] now [{1}]" -f $state.projection_acl, $projectionAcl.Normalized)) -and $allOk
    }

    # (c) the foreign-owned capped sink is Legacy(ForeignOwner)
    $f = Invoke-CargoTest $CliBin 'sink_verdict_live_print' -Ignored -Exact 'sink_verdict_live_print' -Env @{ NONO_R6_SINK = $foreignSink }
    $fLine = Get-FirstLine $f.Output '^sink_verdict='
    $allOk = (Write-Check '(c) Foreign-owned capped sink is Legacy(ForeignOwner)' ($f.Ok -and ("$fLine" -match '^sink_verdict=Legacy\(ForeignOwner\) ')) $(if ($fLine) { $fLine } else { 'no sink_verdict= line' })) -and $allOk

    # (d) the "cannot guard" hint on the administrator-owned legacy sink, and BLOCK R6-C
    $g = Invoke-CargoTest $CliBin 'sink_hint_live_print' -Ignored -Exact 'sink_hint_live_print' -Env @{ NONO_R6_SINK = $hintSink }
    $hint = @($g.Output | Where-Object { $_.StartsWith('HINT| ') } | ForEach-Object { $_.Substring(6) })
    $header = 'Run from an ELEVATED PowerShell, one line at a time:'
    $headerAt = [array]::IndexOf($hint, $header)
    $last = if ($hint.Count -gt 0) { $hint[$hint.Count - 1] } else { '' }
    $causeOk = ($hint.Count -gt 0) -and ($hint[0] -match 'is not in the hardened shape, and this account cannot guard it\.')
    $termOk = $last.StartsWith('End of the elevated commands;') -and ($last -match '\(HRESULT: 0x[0-9A-F]{8}\)$')
    $blockC = @()
    if (($headerAt -ge 0) -and ($hint.Count -ge ($headerAt + 2))) { $blockC = @($hint[($headerAt + 1)..($hint.Count - 2)]) }
    $noHresult = (@($blockC | Where-Object { $_ -match 'HRESULT' }).Count -eq 0)
    $namesHint = (@($blockC | Where-Object { $_.Contains("'$hintSink'") }).Count -ge 1) -and (@($blockC | Where-Object { $_.Contains("'$realSink'") -or $_.Contains("'$realNono'") }).Count -eq 0)
    if ($hint.Count -gt 0) { Write-Host ("  hint, first line: {0}" -f $hint[0]); Write-Host ("  hint, last line:  {0}" -f $last) }
    $allOk = (Write-Check '(d) Hint names the "cannot guard" cause' ($g.Ok -and $causeOk) $(if ($hint.Count -gt 0) { 'first line names LegacyGuardFailed' } else { 'no HINT| lines' })) -and $allOk
    $allOk = (Write-Check '(d) Hint ends on the prose terminator carrying (HRESULT: 0x...)' $termOk $last) -and $allOk
    $allOk = (Write-Check '(d) No command line contains HRESULT' (($blockC.Count -gt 0) -and $noHresult) ("{0} command lines" -f $blockC.Count)) -and $allOk
    $allOk = (Write-Check '(d) The hint commands name the hint sink, never the real one' (($blockC.Count -eq 12) -and $namesHint) ("{0} lines for {1}" -f $blockC.Count, $hintSink)) -and $allOk
    if ($blockC.Count -gt 0) {
        $allOk = (Write-Check '(d) BLOCK R6-C printed' (Write-ElevatedBlock 'R6-C' "apply the hint's own commands to the hint sink" $blockC) 'between its named markers') -and $allOk
    }
    $next = 'Next: paste BLOCK R6-C into an ELEVATED PowerShell, then run -Phase verify-hint'
}

if ($Phase -eq 'verify-hint') {
    $k = Invoke-CargoTest $CliBin 'sink_verdict_live_print' -Ignored -Exact 'sink_verdict_live_print' -Env @{ NONO_R6_SINK = $hintSink }
    $kLine = Get-FirstLine $k.Output '^sink_verdict='
    $allOk = (Write-Check 'Hint sink is Hardened after BLOCK R6-C (real chain)' ($k.Ok -and ("$kLine" -match '^sink_verdict=Hardened\(None\) ')) $(if ($kLine) { $kLine } else { 'no sink_verdict= line' })) -and $allOk
}

$realAfter = Get-SinkSnapshot $realSink
Add-Log @("===== real sink after (read only): $realSink =====", $realAfter)
# Non-vacuity: an existing sink whose own descriptor could not be read would compare equal
# on 'unreadable' alone.
$realReadable = ($realBefore -eq 'absent') -or $realBefore.StartsWith('sddl=O:')
$allOk = (Write-Check 'real_sink_untouched' (($realBefore -eq $realAfter) -and $realReadable) ("{0}: owner+DACL SDDL, mandatory labels and recursive (path, length, LastWriteTimeUtc, content SHA-256, descriptor SHA-256) compared read-only; before {1}, after {2}; snapshots in the log" -f $realSink, (Get-SinkSnapshotSummary $realBefore), (Get-SinkSnapshotSummary $realAfter))) -and $allOk

if ($Phase -eq 'verify-hint') {
    $blockZ = @(@($uatRoot, $hintRoot, $foreignRoot) + @($residue | Where-Object { $_ })) | ForEach-Object { "Remove-Item -Recurse -Force -LiteralPath '$_' -ErrorAction Continue" }
    $allOk = (Write-Check 'BLOCK R6-Z printed' (Write-ElevatedBlock 'R6-Z' 'cleanup' @($blockZ)) ("{0} roots" -f @($blockZ).Count)) -and $allOk
    $next = 'Next: paste BLOCK R6-Z into an ELEVATED PowerShell (cleanup).'
} elseif ($residue.Count -gt 0) {
    Write-Host ("Probe residue so far (removed by BLOCK R6-Z at the end of verify-hint): {0}" -f ($residue -join ', '))
}

Write-Host ""
if ($allOk) {
    Write-Host "RESULT: PASS (all checks). Log: $logPath"
} else {
    Write-Host "RESULT: FAIL (see FAIL rows above). Log: $logPath"
    # Fail secure: a failed phase never directs the operator to an elevated paste.
    $next = 'Next: this phase FAILED; paste no block from this run. Report the FAIL rows and the log path.'
}
if ($next) { Write-Host $next }
if ($allOk) { exit 0 }
exit 1
