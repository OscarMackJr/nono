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
# Both phases: no step writes to the real C:\ProgramData\nono\receipts by design. Plan
# 126.1-70 (R5-C-WR-04): `real_sink_untouched` compares a READ-only deep snapshot taken
# before and after (Get-SinkSnapshot: owner+DACL SDDL, mandatory labels, and a recursive
# listing of every entry's length, LastWriteTimeUtc, content SHA-256 and descriptor SHA-256).
#
#   powershell -NoProfile -File scripts/uat-126.1-r5-sink.ps1 -SelfTest
#
# shows, on a fresh %TEMP% scratch tree only, that the snapshot detects (a) an added ACE on a
# nested file, (b) an in-place, same-length content change of a nested file with its
# LastWriteTime restored, and (c) a mandatory label on a nested directory and (c2) on the
# root. It never touches the real sink.
#
# -ScratchBase (default C:\ProgramData) moves the scratch tree, e.g. to $env:TEMP for a
# local dry run of (c)-(e). The scratch root must not be under <ProgramData>\nono.
#
# Exit codes: 0 = every check PASS, 1 = a check FAILED or the harness could not run,
# 2 = refused because the shell is elevated.

param(
    [ValidateSet('prepare', 'verify')]
    [string]$Phase,
    [string]$ScratchBase = 'C:\ProgramData',
    [switch]$SelfTest
)

$ErrorActionPreference = 'Stop'
if ($SelfTest) {
    if ($Phase) { Write-Host "FAIL: -SelfTest takes no -Phase."; exit 1 }
} elseif (-not $Phase) {
    Write-Host "FAIL: give -Phase prepare|verify, or -SelfTest."
    exit 1
}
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

Write-Host ("Round-5 receipt-sink UAT (phase 126.1, plan 53), phase: {0}" -f $(if ($SelfTest) { 'self-test (plan 126.1-70)' } else { $Phase }))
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
$logName = if ($SelfTest) { 'selftest' } else { $Phase }
$logPath = Join-Path $env:TEMP ("uat-126.1-r5-sink-{0}-{1}.log" -f $logName, (Get-Date -Format 'yyyyMMdd-HHmmss'))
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
        $_ -match '^(running \d+ test|test .+ \.\.\. |test result:|sink_acl_|chain_hold_probe|real_sink_shape|real_sink_verdict|thread .+ panicked|error)'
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

# -SelfTest (plan 126.1-70, R5-C-WR-04): every change class the real-sink check claims to see
# is made on a fresh %TEMP% scratch tree and must change the snapshot. Each case starts from a
# restored tree whose snapshot equals the baseline, so each detection is the case's own.
if ($SelfTest) {
    $st = Join-Path $env:TEMP ("uat-snapshot-selftest-{0}" -f $PID)
    if (Test-Path -LiteralPath $st) { Write-Host "FAIL: $st already exists."; exit 1 }
    if (Test-PathUnder $st $realNono) { Write-Host "FAIL: $st is under $realNono."; exit 1 }
    $sub = Join-Path $st 'session-0001'
    $file = Join-Path $sub 'session-0001.receipt.json'
    New-Item -ItemType Directory -Force -Path $sub | Out-Null
    [System.IO.File]::WriteAllText($file, '{"outcome":"Ran"}')
    [System.IO.File]::WriteAllText((Join-Path $st 'session-0001.jsonl'), "{}`n")
    $stOk = $true
    # A detection counts only when the diff is exactly the claimed change: for an entry field
    # (4 = content SHA-256, 5 = descriptor SHA-256) one entry line of $Rel replaced by one
    # that differs in that field alone; for -1, only new `label|<Rel>|` lines.
    function Test-Detects {
        param([string]$Case, [string]$Base, [string]$Changed, [string]$Rel, [int]$Field)
        $b = @($Base -split "`n")
        $c = @($Changed -split "`n")
        $removed = @($b | Where-Object { $c -cnotcontains $_ })
        $added = @($c | Where-Object { $b -cnotcontains $_ })
        $diff = @($removed | ForEach-Object { '<= ' + $_ }) + @($added | ForEach-Object { '=> ' + $_ })
        Add-Log (@("===== self-test $Case =====") + $diff)
        $ok = $false
        if ($Field -lt 0) {
            $ok = ($removed.Count -eq 0) -and ($added.Count -ge 1) -and (@($added | Where-Object { -not $_.StartsWith("label|$Rel|") }).Count -eq 0)
        } elseif (($removed.Count -eq 1) -and ($added.Count -eq 1)) {
            $r = $removed[0].Split('|')
            $a = $added[0].Split('|')
            if (($r.Count -eq 6) -and ($a.Count -eq 6) -and ($r[0] -eq 'entry') -and ($a[0] -eq 'entry') -and ($r[1] -eq $Rel) -and ($a[1] -eq $Rel)) {
                $ok = $true
                for ($i = 2; $i -lt 6; $i++) {
                    if (($i -eq $Field) -ne ($r[$i] -cne $a[$i])) { $ok = $false }
                }
            }
        }
        $detail = if ($ok) { 'detected, and only there: ' + ($diff -join ' ; ') } elseif ($diff.Count -eq 0) { 'snapshot UNCHANGED: the change was not detected' } else { 'the diff is not exactly the claimed change: ' + ($diff -join ' ; ') }
        return (Write-Check ("self-test {0}" -f $Case) $ok $detail)
    }
    try {
        $base = Get-SinkSnapshot $st
        Add-Log @('===== self-test baseline =====', $base)
        $again = Get-SinkSnapshot $st
        $stOk = (Write-Check 'self-test baseline is deterministic' (($base -eq $again) -and $base.StartsWith('sddl=O:')) (Get-SinkSnapshotSummary $base)) -and $stOk

        # (a) an added ACE on the nested file (descriptor only; LastWriteTime is unchanged)
        $r = Invoke-Native 'icacls' @($file, '/grant', '*S-1-5-32-545:(R)')
        if ($r.Exit -ne 0) { $stOk = (Write-Check 'self-test (a) setup' $false ("icacls /grant exit {0}: {1}" -f $r.Exit, ($r.Out + $r.Err -join ' '))) -and $stOk }
        $stOk = (Test-Detects '(a) ACE added to a nested file (DACL change)' $base (Get-SinkSnapshot $st) 'session-0001\session-0001.receipt.json' 5) -and $stOk
        $r = Invoke-Native 'icacls' @($file, '/remove:g', '*S-1-5-32-545')
        $stOk = (Write-Check 'self-test (a) restored' (($r.Exit -eq 0) -and ((Get-SinkSnapshot $st) -eq $base)) 'ACE removed; snapshot equals the baseline again') -and $stOk

        # (b) one byte rewritten in place (same length), LastWriteTime put back
        $mtime = [System.IO.File]::GetLastWriteTimeUtc($file)
        $bytes = [System.IO.File]::ReadAllBytes($file)
        $w = [System.IO.File]::OpenWrite($file)
        try { $w.WriteByte([byte](($bytes[0] + 1) % 256)) } finally { $w.Dispose() }
        [System.IO.File]::SetLastWriteTimeUtc($file, $mtime)
        $changed = Get-SinkSnapshot $st
        $sameLength = ((Get-Item -LiteralPath $file -Force).Length -eq $bytes.Length)
        $stOk = (Write-Check 'self-test (b) setup' $sameLength ("length {0}, LastWriteTimeUtc restored to {1}" -f $bytes.Length, $mtime.Ticks)) -and $stOk
        $stOk = (Test-Detects '(b) nested file content rewritten in place, timestamp restored' $base $changed 'session-0001\session-0001.receipt.json' 4) -and $stOk
        [System.IO.File]::WriteAllBytes($file, $bytes)
        [System.IO.File]::SetLastWriteTimeUtc($file, $mtime)
        $stOk = (Write-Check 'self-test (b) restored' ((Get-SinkSnapshot $st) -eq $base) 'content and timestamp restored; snapshot equals the baseline again') -and $stOk

        # (c) a Low label on the nested directory, (c2) on the root (the owner may lower a label)
        $r = Invoke-Native 'icacls' @($sub, '/setintegritylevel', 'L')
        if ($r.Exit -ne 0) { $stOk = (Write-Check 'self-test (c) setup' $false ("icacls /setintegritylevel exit {0}: {1}" -f $r.Exit, ($r.Out + $r.Err -join ' '))) -and $stOk }
        $afterC = Get-SinkSnapshot $st
        $stOk = (Test-Detects '(c) Low label set on a nested directory (label change)' $base $afterC 'session-0001' -1) -and $stOk
        $r = Invoke-Native 'icacls' @($st, '/setintegritylevel', 'L')
        if ($r.Exit -ne 0) { $stOk = (Write-Check 'self-test (c2) setup' $false ("icacls /setintegritylevel exit {0}" -f $r.Exit)) -and $stOk }
        $stOk = (Test-Detects '(c2) Low label set on the root as well (label change, against the snapshot after c)' $afterC (Get-SinkSnapshot $st) '.' -1) -and $stOk

        # (d) owner: a non-elevated token can only own as itself, so a foreign owner cannot be
        # assigned here. Measured, never counted as a detection.
        $r = Invoke-Native 'icacls' @($file, '/setowner', '*S-1-5-32-544')
        if ($r.Exit -eq 0) {
            $stOk = (Test-Detects '(d) owner changed on a nested file' $base (Get-SinkSnapshot $st) 'session-0001\session-0001.receipt.json' 5) -and $stOk
        } else {
            Write-Host ("[INFO] self-test (d) owner change - not exercisable non-elevated (icacls /setowner exit {0}); the owner is the O: part of the same Owner+Access SDDL whose hash case (a) shows is compared" -f $r.Exit)
        }
    } finally {
        Remove-Item -Recurse -Force -LiteralPath $st -ErrorAction SilentlyContinue
    }
    $gone = -not (Test-Path -LiteralPath $st)
    $stOk = (Write-Check 'self-test scratch removed' $gone $st) -and $stOk
    Write-Host ""
    if ($stOk) {
        Write-Host "RESULT: PASS (all checks). Log: $logPath"
        exit 0
    }
    Write-Host "RESULT: FAIL (see FAIL rows above). Log: $logPath"
    exit 1
}

$allOk = $true
$allOk = (Write-Check 'Elevation' (-not $isAdmin) 'shell is non-elevated; an elevated shell is refused with exit 2') -and $allOk
$realBefore = Get-SinkSnapshot $realSink
Add-Log @("===== real sink before (read only): $realSink =====", $realBefore)
Write-Host ("Real sink (read only): {0} [{1}]" -f $realSink, (Get-SinkSnapshotSummary $realBefore))
$cleanup = @()

if ($Phase -eq 'prepare') {
    # (a) real sink shape and ACL, READ only
    $a = Invoke-LiveTest 'sink_acl_shape_live_readonly'
    # The test prints `real_sink_verdict=<shape>(<reason>)` since plan 126.1-56.
    $shapeLine = ($a.Output | Where-Object { $_ -match '^real_sink_(verdict|shape)=' } | Select-Object -First 1)
    $allOk = (Write-Check '(a) Real sink shape read (read-only)' ($a.Ok -and [bool]$shapeLine) $(if ($shapeLine) { $shapeLine } else { 'no real_sink_verdict= line' })) -and $allOk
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

$realAfter = Get-SinkSnapshot $realSink
Add-Log @("===== real sink after (read only): $realSink =====", $realAfter)
# Non-vacuity: an existing sink whose own descriptor could not be read would compare equal
# on 'unreadable' alone.
$realReadable = ($realBefore -eq 'absent') -or $realBefore.StartsWith('sddl=O:')
$allOk = (Write-Check 'real_sink_untouched' (($realBefore -eq $realAfter) -and $realReadable) ("{0}: owner+DACL SDDL, mandatory labels and recursive (path, length, LastWriteTimeUtc, content SHA-256, descriptor SHA-256) compared read-only; before {1}, after {2}; snapshots in the log" -f $realSink, (Get-SinkSnapshotSummary $realBefore), (Get-SinkSnapshotSummary $realAfter))) -and $allOk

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
