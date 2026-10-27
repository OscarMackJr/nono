# uat-126.1-common-selftest.ps1 - non-elevated self-test of scripts/lib/uat-126.1-common.ps1
# (Phase 126.1, plan 86).
#
#   powershell -NoProfile -File scripts/uat-126.1-common-selftest.ps1
#   powershell -NoProfile -File scripts/uat-126.1-common-selftest.ps1 -ParseCheck
#   pwsh -NoProfile -File scripts/uat-126.1-common-selftest.ps1 -Only D
#
# Plan 126.1-93 rows: P1/P2 (pinned snapshot spans a block; a tampered pin is refused), D1/D1b/
# D2/D2-nocheck (the link-safe delete never traverses a junction or directory symlink at depth 1
# or 2, and refuses a root swapped for a junction at paste time), R1-readonly (a throw stays
# visible and the path stays as residue), E1/E1b (shell stamp), N1 (block nonce), L1 (check log),
# C1 (Clear-UatBlockArtifacts). -Only D runs the D rows alone. Every D-row link and every
# sentinel lives under this run's own %TEMP% root, and before any delete line runs the script
# asserts that the final target of every link left in the tree is under that root (abort
# otherwise). The finally never deletes recursively through a link: a root whose junction removal
# failed is skipped (FAIL row), every other root goes through the link-safe line.
#
# Default mode works ONLY under a fresh %TEMP%\nono-uat-selftest-<rand> tree (plus one
# %TEMP%\nono-r7-symlink-<rand> fixture root and this harness's own block files), and removes
# them at the end. It creates one junction that points at <ProgramData>\nono; creating it writes
# only the junction itself, in %TEMP%, and it is removed with a non-recursive RemoveDirectory.
# Nothing is written under C:\ProgramData. It shows:
#   - the deep snapshot compares EQUAL on an untouched tree (both directions) and DIFFERENT
#     after each of: an ADS write, attrib +h, a hard link from outside the tree, a junction
#     retarget, a same-length rewrite (each with the timestamp restored), and that the
#     differing field is the one each change touches;
#   - unreadable entries are listed and compared, and a change of the unreadable SET fails;
#   - Resolve-UatBase refuses an 8.3 spelling, a '..' spelling and a %TEMP% junction of the real
#     nono, and accepts a plain %TEMP% path without creating it;
#   - Test-UatResiduePath refuses a space-truncated form, an injection name, a path outside
#     %TEMP%, a reparse point and a non-probe leaf, and accepts a real probe-named directory;
#   - Test-UatSymlinkFixture accepts a valid fixture and refuses each of its rules;
#   - the block writer leaves no block file after a failed run.
# -ParseCheck parses the library, this script, req-end-25 and the two retired stubs with this
# PowerShell's own parser, and asserts the copies of the old helpers are gone. -Extra <paths>
# (plan 87) parses more scripts the same way (errors=0, LF only).
#
# Exit codes: 0 = RESULT: PASS (all checks), 1 = a row FAILED, 2 = refused (elevated shell).

param([switch]$ParseCheck, [string[]]$Extra = @(), [string]$Only = '')

$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'lib\uat-126.1-common.ps1')
if ($Only -and ($Only -cne 'D')) { Write-Host ("REFUSED: -Only accepts D only, not {0}" -f $Only); exit 1 }

$script:Fails = New-Object System.Collections.Generic.List[string]
function Row {
    param([string]$Name, [bool]$Ok, [string]$Detail)
    $v = if ($Ok) { 'PASS' } else { 'FAIL' }
    Write-Host ("[{0}] {1} - {2}" -f $v, $Name, $Detail)
    if (-not $Ok) { $script:Fails.Add($Name) }
}

function Finish {
    Write-Host ''
    if ($script:Fails.Count -eq 0) {
        Write-Host 'RESULT: PASS (all checks)'
        exit 0
    }
    Write-Host ("RESULT: FAIL ({0} rows): {1}" -f $script:Fails.Count, ($script:Fails -join '; '))
    exit 1
}

Write-Host ("uat-126.1-common self-test (plans 126.1-86, -93), PowerShell {0} {1}{2}" -f $PSVersionTable.PSVersion, $PSVersionTable.PSEdition, $(if ($Only) { ' -Only ' + $Only } else { '' }))

# ---------------------------------------------------------------------------------------------
# -ParseCheck
# ---------------------------------------------------------------------------------------------
if ($ParseCheck) {
    $files = [ordered]@{
        'lib'        = Join-Path $PSScriptRoot 'lib\uat-126.1-common.ps1'
        'selftest'   = Join-Path $PSScriptRoot 'uat-126.1-common-selftest.ps1'
        'req-end-25' = Join-Path $PSScriptRoot 'uat-126.1-req-end-25.ps1'
        'r5 (stub)'  = Join-Path $PSScriptRoot 'uat-126.1-r5-sink.ps1'
        'r6 (stub)'  = Join-Path $PSScriptRoot 'uat-126.1-r6-sink.ps1'
    }
    # -Extra (plan 126.1-87): more scripts to parse, each by path (relative to the repo root or
    # absolute). A missing file is a FAIL row, never a skip.
    foreach ($x in $Extra) {
        $xp = $x
        if (-not [System.IO.Path]::IsPathRooted($xp)) { $xp = Join-Path (Split-Path -Parent $PSScriptRoot) $xp }
        if (-not (Test-Path -LiteralPath $xp -PathType Leaf)) {
            Row ("parse extra {0}" -f $x) $false 'file not found'
            continue
        }
        $files[('extra ' + (Split-Path -Leaf $xp))] = $xp
    }
    $asts = @{}
    foreach ($k in $files.Keys) {
        $tokens = $null
        $errors = $null
        $ast = [System.Management.Automation.Language.Parser]::ParseFile($files[$k], [ref]$tokens, [ref]$errors)
        $asts[$k] = $ast
        $detail = 'errors={0}' -f @($errors).Count
        if (@($errors).Count -gt 0) { $detail += ' first: ' + $errors[0].Message + ' at line ' + $errors[0].Extent.StartLineNumber }
        $crlf = ([System.IO.File]::ReadAllText($files[$k])).Contains("`r")
        Row ("parse {0}" -f $k) ((@($errors).Count -eq 0) -and -not $crlf) ("{0}; LF only: {1}" -f $detail, (-not $crlf))
    }
    foreach ($k in @('req-end-25', 'r5 (stub)', 'r6 (stub)')) {
        $defs = @($asts[$k].FindAll({ param($n) $n -is [System.Management.Automation.Language.FunctionDefinitionAst] }, $true) | ForEach-Object { $_.Name })
        $own = @($defs | Where-Object { @('Get-SinkSnapshot', 'Test-PathUnder', 'Write-ElevatedBlock') -contains $_ })
        Row ("{0} defines no Get-SinkSnapshot / Test-PathUnder / Write-ElevatedBlock" -f $k) ($own.Count -eq 0) ("own definitions: {0}" -f $(if ($own.Count) { $own -join ', ' } else { 'none' }))
        $text = [System.IO.File]::ReadAllText($files[$k])
        $greps = @($text -split "`n" | Where-Object { ($_ -match '\(\\S\+\)') -and ($_ -match '(kept|NOT removed|residue)') })
        Row ("{0} holds no (\S+) residue grep" -f $k) ($greps.Count -eq 0) ("{0} lines" -f $greps.Count)
    }
    $req = [System.IO.File]::ReadAllText($files['req-end-25'])
    Row 'req-end-25 dot-sources the library' ($req -match "\. \(Join-Path \`$PSScriptRoot 'lib\\uat-126\.1-common\.ps1'\)") 'from $PSScriptRoot'
    foreach ($k in @('r5 (stub)', 'r6 (stub)')) {
        $t = [System.IO.File]::ReadAllText($files[$k])
        Row ("{0} refuses with exit 3 and points at uat-126.1-r7-sink.ps1" -f $k) (($t -match '(?m)^exit 3\s*$') -and ($t -match 'uat-126\.1-r7-sink\.ps1')) 'exit 3 + pointer'
    }
    Finish
}

# ---------------------------------------------------------------------------------------------
# Default mode
# ---------------------------------------------------------------------------------------------
$identity = [Security.Principal.WindowsIdentity]::GetCurrent()
$principal = New-Object Security.Principal.WindowsPrincipal($identity)
if ($principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    Write-Host 'REFUSED: run the self-test from a NON-elevated PowerShell.'
    exit 2
}
$userSid = $identity.User.Value

if (-not ('NonoUatSelfTest.Times' -as [type])) {
    Add-Type -TypeDefinition @'
using System;
using System.ComponentModel;
using System.Runtime.InteropServices;
using Microsoft.Win32.SafeHandles;
namespace NonoUatSelfTest {
    public static class Times {
        [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
        static extern SafeFileHandle CreateFileW(string name, uint access, uint share, IntPtr sa, uint disposition, uint flags, IntPtr template);
        [DllImport("kernel32.dll", SetLastError = true)]
        static extern bool SetFileTime(SafeFileHandle h, IntPtr creation, IntPtr access, ref long write);
        // Set LastWriteTimeUtc on the object itself (a junction is NOT followed). Self-test only.
        public static void SetWriteTimeNoFollow(string path, long fileTimeUtc) {
            using (SafeFileHandle h = CreateFileW(path, 0x100, 7, IntPtr.Zero, 3, 0x02000000 | 0x00200000, IntPtr.Zero)) {
                if (h.IsInvalid) { throw new Win32Exception(Marshal.GetLastWin32Error()); }
                long t = fileTimeUtc;
                if (!SetFileTime(h, IntPtr.Zero, IntPtr.Zero, ref t)) { throw new Win32Exception(Marshal.GetLastWin32Error()); }
            }
        }
    }
}
'@
}

$tempRoot = Get-UatTempRoot
if (-not $tempRoot) { Write-Host 'FAIL: the temp root cannot be resolved.'; exit 1 }
$rand = [guid]::NewGuid().ToString('N').Substring(0, 8)
$sel = Join-Path $tempRoot ("nono-uat-selftest-{0}" -f $rand)
$symRoot = Join-Path $tempRoot ("nono-r7-symlink-{0}" -f $rand)
$harness = "selftest{0}" -f $rand
$tree = Join-Path $sel 'tree'
$outside = Join-Path $sel 'outside'
$junctions = New-Object System.Collections.Generic.List[string]
$denied = New-Object System.Collections.Generic.List[string]

function Invoke-Quiet {
    param([string]$Exe, [string[]]$Arguments)
    $prev = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try { $out = @(& $Exe @Arguments 2>&1 | ForEach-Object { "$_" }); $code = $LASTEXITCODE } finally { $ErrorActionPreference = $prev }
    if ($code -ne 0) { throw ("{0} {1} exited {2}: {3}" -f $Exe, ($Arguments -join ' '), $code, ($out -join ' ')) }
}

function New-Junction {
    param([string]$Link, [string]$Target)
    Invoke-Quiet 'cmd.exe' @('/c', 'mklink', '/J', $Link, $Target)
    $junctions.Add($Link)
}

# Remove a junction itself (RemoveDirectory on the link; the target is never touched).
function Remove-Junction {
    param([string]$Link)
    $a = Get-UatAttributes $Link
    if (($null -ne $a) -and (($a -band [System.IO.FileAttributes]::ReparsePoint) -ne 0)) { [System.IO.Directory]::Delete($Link, $false) }
}

function Get-WriteTicks { param([string]$Path) return (New-Object System.IO.FileInfo($Path)).LastWriteTimeUtc.ToFileTimeUtc() }

function Test-DiffRow {
    param([string]$Name, [string]$Before, [string]$After, [string]$Rel, [string]$Field)
    $c = Compare-SinkSnapshot $Before $After $Name
    $fields = @()
    if ($c.Diff.ContainsKey($Rel)) { $fields = @($c.Diff[$Rel]) }
    $ok = ($c.Verdict -eq 'FAIL') -and ($fields -contains $Field)
    Row $Name $ok ("verdict {0}; {1} differs in: {2} (expected {3})" -f $c.Verdict, $Rel, $(if ($fields.Count) { $fields -join ',' } else { 'nothing' }), $Field)
}

# ---------------------------------------------------------------------------------------------
# Plan 126.1-93 helpers
# ---------------------------------------------------------------------------------------------
$script:ShellTag = '{0} {1}' -f $PSVersionTable.PSEdition, $PSVersionTable.PSVersion
$readOnly = New-Object System.Collections.Generic.List[string]

# Every reparse point under $Tree (the tree itself included), found WITHOUT descending into any
# link, with the final path its target resolves to ('<unresolvable>' when it cannot be opened).
function Get-TreeLinks {
    param([string]$Tree)
    $out = New-Object System.Collections.Generic.List[object]
    $a = Get-UatAttributes $Tree
    if ($null -eq $a) { return , $out.ToArray() }
    $stack = New-Object System.Collections.Generic.Stack[string]
    if (($a -band [System.IO.FileAttributes]::ReparsePoint) -ne 0) {
        $out.Add((Get-LinkFact $Tree))
        return , $out.ToArray()
    }
    if (($a -band [System.IO.FileAttributes]::Directory) -ne 0) { $stack.Push($Tree) }
    while ($stack.Count -gt 0) {
        $d = $stack.Pop()
        foreach ($e in [System.IO.Directory]::GetFileSystemEntries($d)) {
            $ea = Get-UatAttributes $e
            if ($null -eq $ea) { continue }
            if (($ea -band [System.IO.FileAttributes]::ReparsePoint) -ne 0) { $out.Add((Get-LinkFact $e)); continue }
            if (($ea -band [System.IO.FileAttributes]::Directory) -ne 0) { $stack.Push($e) }
        }
    }
    return , $out.ToArray()
}

function Get-LinkFact {
    param([string]$Link)
    $t = '<unresolvable>'
    try { $t = [NonoUat.Native]::FinalPath($Link) } catch { }
    return (New-Object PSObject -Property @{ Link = $Link; Target = $t })
}

# SAFETY (plan 126.1-93): before ANY delete line runs (link-safe or a traversing perturbation),
# every link left in $Tree must resolve to a final path under this run's own %TEMP% root $sel.
# Throws (aborting the row) otherwise, and for a link whose target cannot be resolved.
function Assert-LinksUnderRoot {
    param([string]$Tree)
    foreach ($l in (Get-TreeLinks $Tree)) {
        if (($l.Target -eq '<unresolvable>') -or (-not (Test-UatUnder $l.Target $sel))) {
            throw ("ABORT: link {0} resolves to {1}, not under the self-test root {2}; no delete runs" -f $l.Link, $l.Target, $sel)
        }
    }
}

# Run one delete line in-process; returns the error text ('' when it did not throw).
function Invoke-DeleteLine {
    param([string]$Line, [string]$Tree)
    Assert-LinksUnderRoot $Tree
    try {
        & ([scriptblock]::Create($Line))
        return ''
    } catch {
        return ("{0}" -f $_.Exception.Message)
    }
}

function New-Sentinel {
    param([string]$Dir)
    New-Item -ItemType Directory -Path $Dir -Force | Out-Null
    $k = Join-Path $Dir 'keep.txt'
    [System.IO.File]::WriteAllText($k, ('sentinel ' + [guid]::NewGuid().ToString('N')))
    return [NonoUat.Native]::Sha256Text([System.IO.File]::ReadAllText($k))
}

function Test-Sentinel {
    param([string]$Dir, [string]$Hash)
    $k = Join-Path $Dir 'keep.txt'
    if (-not (Test-Path -LiteralPath $k -PathType Leaf)) { return 'keep.txt DELETED' }
    $h = [NonoUat.Native]::Sha256Text([System.IO.File]::ReadAllText($k))
    if ($h -ne $Hash) { return 'keep.txt CHANGED' }
    return 'keep.txt present, hash unchanged'
}

function New-DirSymlink {
    param([string]$Link, [string]$Target)
    try {
        New-Item -ItemType SymbolicLink -Path $Link -Target $Target -ErrorAction Stop | Out-Null
        $junctions.Add($Link)
        return $true
    } catch {
        return $false
    }
}

# D1, D1b, D2, D2-nocheck: the link-safe delete (plan 126.1-93), run under every shell.
function Invoke-DRows {
    $dBase = Join-Path $sel 'd'
    New-Item -ItemType Directory -Path $dBase | Out-Null

    # ---- D1: depth-1 junction ---------------------------------------------------------------
    $R = Join-Path $dBase 'd1-R'
    $S = Join-Path $dBase 'd1-S'
    New-Item -ItemType Directory -Path (Join-Path $R 'a') | Out-Null
    [System.IO.File]::WriteAllText((Join-Path $R 'a\b.txt'), 'b')
    $hS = New-Sentinel $S
    New-Junction (Join-Path $R 'j') $S
    $v = Test-UatResiduePath -Path $R -ScratchBase $sel
    $line = Format-LinkSafeDelete $v
    $err = Invoke-DeleteLine $line $R
    $st = Test-Sentinel $S $hS
    $gone = -not (Test-Path -LiteralPath $R)
    Row 'D1: the link-safe line removes a tree with a depth-1 junction and leaves the junction target intact' ($gone -and ($st -eq 'keep.txt present, hash unchanged') -and ($err -eq '')) ("shell {0}; R removed {1}; sentinel {2}; error '{3}'" -f $script:ShellTag, $gone, $st, $err)

    # ---- D1b: depth-2 junction, plus a depth-2 directory symlink when the privilege exists --
    $R = Join-Path $dBase 'd1b-R'
    $S = Join-Path $dBase 'd1b-S'
    $S2 = Join-Path $dBase 'd1b-S2'
    New-Item -ItemType Directory -Path (Join-Path $R 'a') | Out-Null
    [System.IO.File]::WriteAllText((Join-Path $R 'a\b.txt'), 'b')
    $hS = New-Sentinel $S
    $hS2 = New-Sentinel $S2
    New-Junction (Join-Path $R 'a\j') $S
    $sym = New-DirSymlink (Join-Path $R 'a\l') $S2
    if (-not $sym) { Write-Host 'symlink_privilege=false' } else { Write-Host 'symlink_privilege=true' }
    $v = Test-UatResiduePath -Path $R -ScratchBase $sel
    $line = Format-LinkSafeDelete $v
    $err = Invoke-DeleteLine $line $R
    $st = Test-Sentinel $S $hS
    $st2 = Test-Sentinel $S2 $hS2
    $gone = -not (Test-Path -LiteralPath $R)
    $ok = $gone -and ($st -eq 'keep.txt present, hash unchanged') -and ($st2 -eq 'keep.txt present, hash unchanged') -and ($err -eq '')
    Row 'D1b: the link-safe line removes a tree with a depth-2 junction (and depth-2 dir symlink) and leaves both targets intact' $ok ("shell {0}; symlink {1}; R removed {2}; junction sentinel {3}; symlink sentinel {4}; error '{5}'" -f $script:ShellTag, $sym, $gone, $st, $st2, $err)

    # ---- D2: the root is swapped for a junction after validation -----------------------------
    $R2 = Join-Path $dBase 'd2-R2'
    $S2 = Join-Path $dBase 'd2-S2'
    New-Item -ItemType Directory -Path $R2 | Out-Null
    [System.IO.File]::WriteAllText((Join-Path $R2 'x.txt'), 'x')
    $hS2 = New-Sentinel $S2
    $v = Test-UatResiduePath -Path $R2 -ScratchBase $sel
    $line = Format-LinkSafeDelete $v
    [System.IO.Directory]::Move($R2, (Join-Path $dBase 'd2-R2-moved'))
    New-Junction $R2 $S2
    $err = Invoke-DeleteLine $line $dBase
    $st = Test-Sentinel $S2 $hS2
    $ja = Get-UatAttributes $R2
    $jStill = ($null -ne $ja) -and (($ja -band [System.IO.FileAttributes]::ReparsePoint) -ne 0)
    Row 'D2: a root swapped for a junction after validation is refused at paste time; target and junction remain' ($v.Ok -and ($err -match 'is a reparse point') -and $jStill -and ($st -eq 'keep.txt present, hash unchanged')) ("shell {0}; validated at print time {1}; error '{2}'; junction still there {3}; sentinel {4}" -f $script:ShellTag, $v.Ok, $err, $jStill, $st)
    Remove-Junction $R2

    # ---- D2-nocheck: the residual window (Directory.Delete on a reparse root, no check) -----
    $Rn = Join-Path $dBase 'd2n-R'
    New-Junction $Rn $S2
    Assert-LinksUnderRoot $dBase
    $err = ''
    try { [System.IO.Directory]::Delete($Rn, $true) } catch { $err = $_.Exception.Message }
    $st = Test-Sentinel $S2 $hS2
    $linkGone = $null -eq (Get-UatAttributes $Rn)
    Row 'D2-nocheck: Directory.Delete(<junction root>, $true) removes the link itself and does not recurse through it' ($linkGone -and ($st -eq 'keep.txt present, hash unchanged') -and ($err -eq '')) ("shell {0}; link removed {1}; sentinel {2}; error '{3}'" -f $script:ShellTag, $linkGone, $st, $err)
    if (-not $linkGone) { Remove-Junction $Rn }
}

# P1, P2, R1-readonly, E1, E1b, N1, L1, C1 (plan 126.1-93).
function Invoke-Plan93Rows {
    $pBase = Join-Path $sel 'p'
    New-Item -ItemType Directory -Path $pBase | Out-Null

    # ---- P1: the pinned compare spans a block; a per-phase compare does not ------------------
    $F = Join-Path $pBase 'F'
    New-Item -ItemType Directory -Path $F | Out-Null
    $fx = Join-Path $F 'x.txt'
    [System.IO.File]::WriteAllText($fx, 'x')
    $pin = Save-UatPinnedSnapshot -Harness $harness -Snapshot (Get-SinkSnapshot $F)
    # The simulated elevated block: an extra ACE for the current user (non-elevated, user-owned).
    Invoke-Quiet 'icacls.exe' @($fx, '/grant', ("*{0}:(RD)" -f $userSid), '/Q')
    $phaseBefore = Get-SinkSnapshot $F
    $now = Get-SinkSnapshot $F
    $perPhase = Compare-SinkSnapshot $phaseBefore $now 'P1 per-phase'
    $rp = Read-UatPinnedSnapshot -Harness $harness -ExpectedSha256 $pin.Sha256
    $pinned = $null
    $pinnedFields = @()
    if ($rp.Ok) {
        $pinned = Compare-SinkSnapshot $rp.Snapshot $now 'P1 pinned'
        if ($pinned.Diff.ContainsKey('x.txt')) { $pinnedFields = @($pinned.Diff['x.txt']) }
    }
    $ok = ($perPhase.Verdict -eq 'PASS') -and $rp.Ok -and ($null -ne $pinned) -and ($pinned.Verdict -eq 'FAIL') -and ($pinnedFields -contains 'sddl')
    Row 'P1: a per-phase compare after a block PASSes (vacuous); the pinned compare FAILs naming sddl' $ok ("per-phase {0}; pin read ok {1} ({2}); pinned {3}, x.txt differs in {4}; pin {5} sha256={6}" -f $perPhase.Verdict, $rp.Ok, $rp.Reason, $(if ($pinned) { $pinned.Verdict } else { '<none>' }), ($pinnedFields -join ','), $pin.Path, $pin.Sha256)

    # ---- P2: a tampered, missing or wrongly-keyed pin is refused -----------------------------
    [System.IO.File]::AppendAllText($pin.Path, 'x')
    $t1 = Read-UatPinnedSnapshot -Harness $harness -ExpectedSha256 $pin.Sha256
    $t2 = Read-UatPinnedSnapshot -Harness $harness -ExpectedSha256 'ABC'
    Remove-Item -LiteralPath $pin.Path -Force
    $t3 = Read-UatPinnedSnapshot -Harness $harness -ExpectedSha256 $pin.Sha256
    $ok = (-not $t1.Ok) -and ($t1.Reason -match 'hash mismatch') -and ($null -eq $t1.Snapshot) -and (-not $t2.Ok) -and (-not $t3.Ok) -and ($t3.Reason -match '^missing')
    Row 'P2: a pinned file with one byte appended is refused (hash mismatch); a bad key and a missing pin too' $ok ("appended: {0}; bad key: {1}; missing: {2}" -f $t1.Reason, $t2.Reason, $t3.Reason)

    # ---- R1-readonly: a throw stays visible and the path stays as residue --------------------
    $R3 = Join-Path $pBase 'r1-R3'
    New-Item -ItemType Directory -Path (Join-Path $R3 'sub') | Out-Null
    $ro = Join-Path $R3 'sub\ro.txt'
    [System.IO.File]::WriteAllText($ro, 'ro')
    (Get-Item -LiteralPath $ro).Attributes = [System.IO.FileAttributes]::ReadOnly
    $readOnly.Add($ro)
    $v = Test-UatResiduePath -Path $R3 -ScratchBase $sel
    $line = Format-LinkSafeDelete $v
    $err = Invoke-DeleteLine $line $R3
    $still = Test-Path -LiteralPath $R3
    Row 'R1-readonly: a ReadOnly file makes the line throw visibly (naming the file); the root stays as reported residue' (($err -ne '') -and ($err -match 'ro\.txt') -and $still) ("error '{0}'; still exists {1}; residue_path='{2}'" -f $err, $still, $R3)
    (Get-Item -LiteralPath $ro).Attributes = [System.IO.FileAttributes]::Normal

    # ---- E1: the shell stamp -----------------------------------------------------------------
    $nA = New-UatNonce
    $nB = New-UatNonce
    Initialize-UatBlocks -Harness $harness -Silent -Nonce $nA
    [void](Write-ElevatedBlock 'ST-E' 'self-test only' @("Write-Output 'self-test only'"))
    $written = @(Complete-ElevatedBlocks -Passed:$true)
    $content = if ($written.Count -eq 1) { @([System.IO.File]::ReadAllText($written[0]).TrimEnd("`n") -split "`n") } else { @() }
    $stampLine = "Write-Output ('ps_version=' + `$PSVersionTable.PSVersion + ' edition=' + `$PSVersionTable.PSEdition)"
    $blockOk = ($content.Count -eq 5) -and ($content[1] -ceq ("Write-Output 'uat_nonce={0}'" -f $nA)) -and ($content[2] -ceq $stampLine)
    $trPath = (Get-UatBlockPaths 'ST-E').Transcript
    $ver = "$($PSVersionTable.PSVersion)"
    $ed = "$($PSVersionTable.PSEdition)"
    [System.IO.File]::WriteAllText($trPath, ("**********`nWindows PowerShell transcript start`n**********`nuat_nonce={0}`nps_version={1} edition={2}`nself-test only`n**********`n" -f $nA, $ver, $ed))
    $tr = Read-BlockTranscript -Harness $harness -Id 'ST-E' -Nonce $nA
    $parsed = ($tr.PsVersion -eq $ver) -and ($tr.Edition -eq $ed)
    $accepts = Test-UatShellExercised -Edition $ed -Version $ver
    $refuses = -not (Test-UatShellExercised -Edition 'Core' -Version '6.0')
    Row 'E1: the block carries the ps_version line after the nonce; the transcript stamp parses; the exercised-shell test accepts this shell and refuses Core 6.0' ($blockOk -and $parsed -and $accepts -and $refuses) ("block lines {0}, line 2: {1}; parsed {2} {3}; accepts {4} {5}: {6}; refuses Core 6.0: {7}" -f $content.Count, $(if ($content.Count -gt 2) { $content[2] } else { '<none>' }), $tr.Edition, $tr.PsVersion, $ed, $ver, $accepts, $refuses)

    # ---- E1b: a REAL transcript from running the block file non-elevated in this same shell --
    Remove-Item -LiteralPath $trPath -Force
    $exe = [System.Diagnostics.Process]::GetCurrentProcess().Path
    $prev = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try { $null = & $exe -NoProfile -File $written[0] 2>&1; $code = $LASTEXITCODE } finally { $ErrorActionPreference = $prev }
    $tr = Read-BlockTranscript -Harness $harness -Id 'ST-E' -Nonce $nA
    Row 'E1b: running the block writes a transcript holding this run''s nonce and this shell''s stamp' ($tr.Exists -and $tr.HasNonce -and (-not $tr.HasError) -and ($tr.PsVersion -eq $ver) -and ($tr.Edition -eq $ed)) ("exit {0}; exists {1}; nonce {2}; error {3}; stamp {4} {5}" -f $code, $tr.Exists, $tr.HasNonce, $tr.HasError, $tr.Edition, $tr.PsVersion)

    # ---- N1: the block nonce -----------------------------------------------------------------
    Initialize-UatBlocks -Harness $harness -Silent -Nonce $nA
    [void](Write-ElevatedBlock 'ST-N' 'self-test only' @("Write-Output 'self-test only'"))
    [void](Complete-ElevatedBlocks -Passed:$true)
    $trN = (Get-UatBlockPaths 'ST-N').Transcript
    $body = "**********`nWindows PowerShell transcript start`n**********`n{0}ps_version={1} edition={2}`nself-test only`n**********`n"
    [System.IO.File]::WriteAllText($trN, ($body -f ("uat_nonce={0}`n" -f $nB), $ver, $ed))
    $older = Read-BlockTranscript -Harness $harness -Id 'ST-N' -Nonce $nA
    [System.IO.File]::WriteAllText($trN, ($body -f '', $ver, $ed))
    $none = Read-BlockTranscript -Harness $harness -Id 'ST-N' -Nonce $nA
    [System.IO.File]::WriteAllText($trN, ($body -f ("uat_nonce={0}`n" -f $nA), $ver, $ed))
    $good = Read-BlockTranscript -Harness $harness -Id 'ST-N' -Nonce $nA
    $badNonce = $false
    try { Initialize-UatBlocks -Harness $harness -Silent -Nonce 'not-hex' } catch { $badNonce = $true }
    $ok = (-not $older.HasNonce) -and $older.HasError -and (-not $none.HasNonce) -and $none.HasError -and $good.HasNonce -and (-not $good.HasError) -and $badNonce
    Row 'N1: a transcript with an older nonce or none is an error; this run''s nonce is accepted; a malformed nonce is refused' $ok ("older: nonce {0} error {1}; none: nonce {2} error {3}; current: nonce {4} error {5}; malformed refused {6}" -f $older.HasNonce, $older.HasError, $none.HasNonce, $none.HasError, $good.HasNonce, $good.HasError, $badNonce)

    # ---- L1: check rows land in the log ------------------------------------------------------
    $log = Join-Path $pBase 'l1.log'
    Set-UatCheckLog -Path $log
    [void](Write-Check 'L1-pass' $true 'logged pass')
    [void](Write-Check 'L1-fail' $false 'deliberate fail (self-test only)')
    Write-UatWarn 'L1-warn' 'logged warn'
    Write-UatResult $false
    Set-UatCheckLog -Path ''
    $script:UatAnyCheckFailed = $false
    $logLines = @()
    if (Test-Path -LiteralPath $log) { $logLines = @([System.IO.File]::ReadAllText($log).TrimEnd("`n") -split "`n") }
    $want = @('[PASS] L1-pass - logged pass', '[FAIL] L1-fail - deliberate fail (self-test only)', '[WARN] L1-warn - logged warn', 'RESULT: FAIL')
    $ok = ($logLines.Count -eq 4)
    for ($k = 0; $ok -and ($k -lt 4); $k++) { if ($logLines[$k] -cne $want[$k]) { $ok = $false } }
    Row 'L1: Write-Check PASS and FAIL rows, a WARN row and the RESULT line land in the check log' $ok ("{0} line(s): {1}" -f $logLines.Count, ($logLines -join ' | '))

    # ---- C1: Clear-UatBlockArtifacts ---------------------------------------------------------
    [void](Save-UatPinnedSnapshot -Harness $harness -Snapshot 'absent')
    $deleted = [string[]](Clear-UatBlockArtifacts -Harness $harness)
    if ($null -eq $deleted) { $deleted = @() }
    $left = @(Get-ChildItem -LiteralPath $tempRoot -Filter ("uat-126.1-{0}-*" -f $harness) -ErrorAction SilentlyContinue)
    Row 'C1: Clear-UatBlockArtifacts deletes this harness''s block files, transcripts and pinned snapshot' (($deleted.Count -ge 5) -and ($left.Count -eq 0) -and ($deleted -contains ('uat-126.1-{0}-real-pinned.txt' -f $harness))) ("deleted {0}: {1}; left {2}" -f $deleted.Count, ($deleted -join ', '), $left.Count)
}

function Invoke-MainRows {
    New-Item -ItemType Directory -Path $tree, $outside, (Join-Path $tree 'sub'), (Join-Path $outside 't1'), (Join-Path $outside 't2') | Out-Null
    [System.IO.File]::WriteAllText((Join-Path $tree 'f.txt'), 'hello world')
    [System.IO.File]::WriteAllText((Join-Path $tree 'sub\g.txt'), 'hello world')
    [System.IO.File]::WriteAllText((Join-Path $outside 't1\x.txt'), 'x')
    New-Junction (Join-Path $tree 'j') (Join-Path $outside 't1')

    # ---- snapshot classes ---------------------------------------------------------------
    $absent = Get-SinkSnapshot (Join-Path $sel 'no-such-dir')
    Row 'S-absent: a missing root is absent; absent vs absent is WARN' (($absent -eq 'absent') -and ((Compare-SinkSnapshot $absent $absent 'absent').Verdict -eq 'WARN')) ("snapshot '{0}'" -f $absent)

    $a = Get-SinkSnapshot $tree
    $b = Get-SinkSnapshot $tree
    $ab = Compare-SinkSnapshot $a $b 'S0'
    $ba = Compare-SinkSnapshot $b $a 'S0'
    Row 'S0: untouched tree compares EQUAL (both directions)' (($ab.Verdict -eq 'PASS') -and ($ba.Verdict -eq 'PASS')) ("before->after {0}, after->before {1}; {2}" -f $ab.Verdict, $ba.Verdict, (Get-SinkSnapshotSummary $a))

    $f = Join-Path $tree 'f.txt'
    $before = Get-SinkSnapshot $tree
    $t = Get-WriteTicks $f
    Set-Content -LiteralPath $f -Stream 'nono-ads' -Value 'hidden'
    [NonoUatSelfTest.Times]::SetWriteTimeNoFollow($f, $t)
    Test-DiffRow 'S1: ADS write (timestamp restored) compares DIFFERENT' $before (Get-SinkSnapshot $tree) 'f.txt' 'streams'

    $g = Join-Path $tree 'sub\g.txt'
    $before = Get-SinkSnapshot $tree
    Invoke-Quiet 'attrib.exe' @('+h', $g)
    Test-DiffRow 'S2: attrib +h compares DIFFERENT' $before (Get-SinkSnapshot $tree) 'sub\g.txt' 'attrs'

    $before = Get-SinkSnapshot $tree
    $t = Get-WriteTicks $f
    Invoke-Quiet 'cmd.exe' @('/c', 'mklink', '/H', (Join-Path $outside 'hl.txt'), $f)
    [NonoUatSelfTest.Times]::SetWriteTimeNoFollow($f, $t)
    Test-DiffRow 'S3: hard link created from outside the tree compares DIFFERENT' $before (Get-SinkSnapshot $tree) 'f.txt' 'links'

    $j = Join-Path $tree 'j'
    $before = Get-SinkSnapshot $tree
    $tj = Get-WriteTicks $j
    $tt = (New-Object System.IO.DirectoryInfo($tree)).LastWriteTimeUtc.ToFileTimeUtc()
    Remove-Junction $j
    New-Junction $j (Join-Path $outside 't2')
    [NonoUatSelfTest.Times]::SetWriteTimeNoFollow($j, $tj)
    [NonoUatSelfTest.Times]::SetWriteTimeNoFollow($tree, $tt)
    Test-DiffRow 'S4: junction retarget (timestamps restored) compares DIFFERENT' $before (Get-SinkSnapshot $tree) 'j' 'reparse'

    $before = Get-SinkSnapshot $tree
    $t = Get-WriteTicks $g
    Invoke-Quiet 'attrib.exe' @('-h', $g)
    $before = Get-SinkSnapshot $tree
    [System.IO.File]::WriteAllText($g, 'HELLO WORLD')
    [NonoUatSelfTest.Times]::SetWriteTimeNoFollow($g, $t)
    Test-DiffRow 'S5: same-length rewrite (timestamp restored) compares DIFFERENT' $before (Get-SinkSnapshot $tree) 'sub\g.txt' 'streams'

    # ---- unreadable entries -------------------------------------------------------------
    $u1 = Join-Path $tree 'u1.txt'
    $u2 = Join-Path $tree 'u2.txt'
    [System.IO.File]::WriteAllText($u1, 'one')
    [System.IO.File]::WriteAllText($u2, 'two')
    Invoke-Quiet 'icacls.exe' @($u1, '/deny', ("*{0}:(RD)" -f $userSid), '/Q')
    $denied.Add($u1)
    $a = Get-SinkSnapshot $tree
    $b = Get-SinkSnapshot $tree
    $c = Compare-SinkSnapshot $a $b 'U1'
    $listed = $a -match '(?m)^unreadable\|u1\.txt\|.*missing=content'
    Row 'U1: an entry unreadable to the user is listed; an untouched pair compares EQUAL' (($c.Verdict -eq 'PASS') -and $listed -and ($c.UnreadableCount -eq 1)) ("verdict {0}; u1.txt listed: {1}; unreadable count {2}" -f $c.Verdict, $listed, $c.UnreadableCount)
    Invoke-Quiet 'icacls.exe' @($u2, '/deny', ("*{0}:(RD)" -f $userSid), '/Q')
    $denied.Add($u2)
    $c = Compare-SinkSnapshot $a (Get-SinkSnapshot $tree) 'U2'
    Row 'U2: a SECOND entry becoming unreadable compares DIFFERENT (set changed)' (($c.Verdict -eq 'FAIL') -and $c.UnreadableSetChanged) ("verdict {0}; unreadable set changed: {1}" -f $c.Verdict, $c.UnreadableSetChanged)

    # ---- Resolve-UatBase ----------------------------------------------------------------
    $pd = [Environment]::GetFolderPath('CommonApplicationData')
    $short = (New-Object -ComObject Scripting.FileSystemObject).GetFolder($pd).ShortPath
    $shortNono = Join-Path $short 'nono\x'
    $r = Resolve-UatBase $shortNono
    Row ("G1: Resolve-UatBase refuses the 8.3 spelling {0}" -f $shortNono) ((-not $r.Ok) -and ($r.Reason -match 'under the real') -and ($short -ne $pd)) ("short form differs: {0}; reason: {1}" -f ($short -ne $pd), $r.Reason)
    $r = Resolve-UatBase (Join-Path $pd 'nono\..\nono\x')
    Row 'G2: Resolve-UatBase refuses <ProgramData>\nono\..\nono\x' ((-not $r.Ok) -and ($r.Reason -match "'\.\.'")) ("reason: {0}" -f $r.Reason)
    # G3 (plan 126.1-93): the junction to the real nono exists only for this read-only probe and
    # is removed immediately in its own finally; the outer finally re-checks it and never deletes
    # recursively through a root that still holds it.
    $jn = Join-Path $sel 'jn-real-nono'
    try {
        New-Junction $jn (Join-Path $pd 'nono')
        $r = Resolve-UatBase (Join-Path $jn 'x')
        Row 'G3: Resolve-UatBase refuses a %TEMP% junction to the real nono (by final path)' ((-not $r.Ok) -and ($r.Reason -match 'under the real')) ("reason: {0}" -f $r.Reason)
    } finally {
        $g3Err = ''
        try { Remove-Junction $jn } catch { $g3Err = $_.Exception.Message }
        $g3Gone = $null -eq (Get-UatAttributes $jn)
        Row 'G3-cleanup: the junction to the real nono is removed right after the probe' $g3Gone ("removed {0}{1}" -f $g3Gone, $(if ($g3Err) { '; error: ' + $g3Err } else { '' }))
    }
    $jt = Join-Path $sel 'jn-temp'
    New-Junction $jt $outside
    $r = Resolve-UatBase (Join-Path $jt 'x')
    Row 'G3b: Resolve-UatBase refuses a reparse point on an existing component' ((-not $r.Ok) -and ($r.Reason -match 'reparse point')) ("reason: {0}" -f $r.Reason)
    $plain = Join-Path $sel 'plain\x'
    $r = Resolve-UatBase $plain
    $created = Test-Path -LiteralPath (Join-Path $sel 'plain')
    Row 'G4: Resolve-UatBase accepts a plain %TEMP% path and creates nothing' ($r.Ok -and (-not $created) -and (Test-UatUnder $r.Path $tempRoot)) ("ok {0}, path {1}, created {2}" -f $r.Ok, $r.Path, $created)

    # ---- Test-UatResiduePath ------------------------------------------------------------
    $spaced = Join-Path $sel 'with space\nono-sink-probe-Ab12Cd'
    New-Item -ItemType Directory -Path $spaced | Out-Null
    $truncated = Join-Path $sel 'with'
    $r = Test-UatResiduePath -Path $truncated -Residue
    Row 'R1: Test-UatResiduePath refuses the space-truncated form' (-not $r.Ok) ("{0}: {1}" -f $truncated, $r.Reason)
    $r = Test-UatResiduePath -Path $spaced -Residue
    Row 'R1b: Test-UatResiduePath accepts the full spaced probe path' $r.Ok ("{0}: ok {1} {2}" -f $spaced, $r.Ok, $r.Reason)
    $inject = Join-Path $sel "nono-sink-probe-x';Start-Process calc;'"
    New-Item -ItemType Directory -Path $inject | Out-Null
    $r = Test-UatResiduePath -Path $inject
    $r2 = Test-UatResiduePath -Path $inject -Residue
    Row "R2: Test-UatResiduePath refuses an existing dir named x';Start-Process calc;'" ((-not $r.Ok) -and (-not $r2.Ok) -and ($r.Reason -match 'metacharacter')) ("reason: {0}" -f $r.Reason)
    $r = Test-UatResiduePath -Path ([Environment]::GetFolderPath('Windows'))
    Row 'R3: Test-UatResiduePath refuses a path outside %TEMP%' ((-not $r.Ok) -and ($r.Reason -match 'not under')) ("reason: {0}" -f $r.Reason)
    $jr = Join-Path $sel 'nono-sink-probe-Jn12Ab'
    New-Junction $jr (Join-Path $outside 't1')
    $r = Test-UatResiduePath -Path $jr -Residue
    Row 'R4: Test-UatResiduePath refuses a reparse point' ((-not $r.Ok) -and ($r.Reason -match 'reparse point')) ("reason: {0}" -f $r.Reason)
    $other = Join-Path $sel 'random-dir'
    New-Item -ItemType Directory -Path $other | Out-Null
    $r = Test-UatResiduePath -Path $other -Residue
    Row 'R5: Test-UatResiduePath -Residue refuses a non-probe leaf' ((-not $r.Ok) -and ($r.Reason -match 'allow-pattern')) ("reason: {0}" -f $r.Reason)
    $probe = Join-Path $sel 'nono-sink-probe-Qw12Er'
    New-Item -ItemType Directory -Path $probe | Out-Null
    $r = Test-UatResiduePath -Path $probe -Residue
    $lit = $null
    if ($r.Ok) { $lit = Format-ElevatedLiteral $r }
    Row 'R6: Test-UatResiduePath accepts a real probe-named dir; Format-ElevatedLiteral quotes it' ($r.Ok -and ($lit -eq ("'{0}'" -f $r.Path))) ("literal: {0}" -f $lit)
    $refusedFormat = $false
    try { Format-ElevatedLiteral (Test-UatResiduePath -Path $other -Residue) | Out-Null } catch { $refusedFormat = $true }
    $refusedRaw = $false
    try { Format-ElevatedLiteral $probe | Out-Null } catch { $refusedRaw = $true }
    Row 'R7: Format-ElevatedLiteral refuses a failed validation and a raw string' ($refusedFormat -and $refusedRaw) ("failed: {0}, raw: {1}" -f $refusedFormat, $refusedRaw)
    $lines = Get-UatResidueLines @("x scratch root NOT removed (Access is denied. (os error 5)): residue_path='$spaced'", 'kept: C:\Users\Some One\x')
    Row 'R8: Get-UatResidueLines takes the quoted residue_path, spaces and all' (($lines.Count -eq 1) -and ($lines[0] -eq $spaced)) ("{0} path(s): {1}" -f $lines.Count, ($lines -join ' | '))

    # ---- Test-UatSymlinkFixture ---------------------------------------------------------
    New-Item -ItemType Directory -Path $symRoot | Out-Null
    $target = Join-Path $symRoot 'target.jsonl'
    [System.IO.File]::WriteAllText($target, '{}')
    $r = Test-UatSymlinkFixture -Root $symRoot -Link (Join-Path $symRoot 'link.jsonl') -Target $target
    Row 'F0: Test-UatSymlinkFixture accepts a valid fixture' $r.Ok ("ok {0} {1}" -f $r.Ok, $r.Reason)
    $exists = Join-Path $symRoot 'exists.jsonl'
    [System.IO.File]::WriteAllText($exists, '{}')
    $r = Test-UatSymlinkFixture -Root $symRoot -Link $exists -Target $target
    Row 'F1: refuses an existing link path' ((-not $r.Ok) -and ($r.Reason -match 'already exists')) ("reason: {0}" -f $r.Reason)
    $dirTarget = Join-Path $symRoot 'dirt.jsonl'
    New-Item -ItemType Directory -Path $dirTarget | Out-Null
    $r = Test-UatSymlinkFixture -Root $symRoot -Link (Join-Path $symRoot 'link.jsonl') -Target $dirTarget
    Row 'F2: refuses a target that is a directory' ((-not $r.Ok) -and ($r.Reason -match 'is a directory')) ("reason: {0}" -f $r.Reason)
    $jTarget = Join-Path $symRoot 'jt.jsonl'
    New-Item -ItemType Directory -Path (Join-Path $symRoot 'jdir') | Out-Null
    New-Junction $jTarget (Join-Path $symRoot 'jdir')
    $r = Test-UatSymlinkFixture -Root $symRoot -Link (Join-Path $symRoot 'link.jsonl') -Target $jTarget
    Row 'F3: refuses a target that is a junction' ((-not $r.Ok) -and ($r.Reason -match '(reparse point|is a directory)')) ("reason: {0}" -f $r.Reason)
    $outTarget = Join-Path $sel 'target.jsonl'
    [System.IO.File]::WriteAllText($outTarget, '{}')
    $r = Test-UatSymlinkFixture -Root $symRoot -Link (Join-Path $symRoot 'link.jsonl') -Target $outTarget
    Row 'F4: refuses a path outside the root' ((-not $r.Ok) -and ($r.Reason -match 'not under the root')) ("reason: {0}" -f $r.Reason)
    $r = Test-UatSymlinkFixture -Root $symRoot -Link (Join-Path $symRoot 'a b.jsonl') -Target $target
    Row "F5: refuses the leaf 'a b.jsonl'" ((-not $r.Ok) -and ($r.Reason -match 'does not match')) ("reason: {0}" -f $r.Reason)
    $r = Test-UatSymlinkFixture -Root $symRoot -Link (Join-Path $symRoot 'a;b.jsonl') -Target $target
    Row "F6: refuses a leaf holding ';'" ((-not $r.Ok) -and ($r.Reason -match 'metacharacter')) ("reason: {0}" -f $r.Reason)

    # ---- block writer -------------------------------------------------------------------
    Initialize-UatBlocks -Harness $harness -Silent
    $stale = (Get-UatBlockPaths 'ST-A').Block
    [System.IO.File]::WriteAllText($stale, "# stale block from an earlier run`n")
    $printedA = Write-ElevatedBlock 'ST-A' 'self-test only' @("Write-Output 'self-test only'")
    Register-UatCheckResult $false
    $printedB = Write-ElevatedBlock 'ST-B' 'self-test only' @("Write-Output 'self-test only'")
    [void](Complete-ElevatedBlocks -Passed:$false)
    $left = @(Get-ChildItem -LiteralPath $tempRoot -Filter ("uat-126.1-{0}-block-*" -f $harness) -ErrorAction SilentlyContinue)
    Row 'B1: a failed run leaves no block file (stale one deleted) and prints nothing after the failed row' ($printedA -and (-not $printedB) -and ($left.Count -eq 0)) ("before failure printed {0}; after failure printed {1}; files left {2}" -f $printedA, $printedB, $left.Count)
    Initialize-UatBlocks -Harness $harness -Silent
    [void](Write-ElevatedBlock 'ST-C' 'self-test only' @("Write-Output 'self-test only'"))
    $written = @(Complete-ElevatedBlocks -Passed:$true)
    $content = if ($written.Count -eq 1) { @([System.IO.File]::ReadAllText($written[0]).TrimEnd("`n") -split "`n") } else { @() }
    # Plan 126.1-93: no nonce was set, so line 2 is the shell stamp.
    $wrapOk = ($content.Count -eq 4) -and ($content[0] -match "^Start-Transcript -LiteralPath '.+uat-126\.1-$harness-block-ST-C\.transcript\.txt' -Force$") -and ($content[1] -match "^Write-Output \('ps_version='") -and ($content[3] -eq 'Stop-Transcript')
    Row 'B2: a passed run writes its block, wrapped in Start-/Stop-Transcript, shell stamp first' $wrapOk ("{0} file(s); first line: {1}" -f $written.Count, $(if ($content.Count) { $content[0] } else { '<none>' }))
    $tr = Read-BlockTranscript -Harness $harness -Id 'ST-C'
    Row 'B3: Read-BlockTranscript flags a missing transcript as an error' ((-not $tr.Exists) -and $tr.HasError) ("exists {0}, error {1}" -f $tr.Exists, $tr.HasError)
    foreach ($w in $written) { Remove-Item -LiteralPath $w -Force }
}

try {
    New-Item -ItemType Directory -Path $sel | Out-Null
    if ($Only -ne 'D') {
        Invoke-MainRows
        Invoke-Plan93Rows
    }
    Invoke-DRows
} catch {
    Row 'self-test ran to the end' $false ("{0} (line {1})" -f $_.Exception.Message, $_.InvocationInfo.ScriptLineNumber)
} finally {
    # Plan 126.1-93: never delete recursively through a link. Every junction/symlink is removed
    # as a link first; a root that still holds a failed one is SKIPPED (FAIL row, residue), and
    # every other root goes through the link-safe line after the links-under-root assertion.
    $failedLinks = New-Object System.Collections.Generic.List[string]
    foreach ($jl in $junctions) {
        try { Remove-Junction $jl } catch { Write-Host ("cleanup: junction {0} not removed: {1}" -f $jl, $_.Exception.Message) }
        $la = Get-UatAttributes $jl
        if (($null -ne $la) -and (($la -band [System.IO.FileAttributes]::ReparsePoint) -ne 0)) { $failedLinks.Add($jl) }
    }
    foreach ($d in $denied) { try { Invoke-Quiet 'icacls.exe' @($d, '/remove:d', ("*{0}" -f $userSid), '/Q') } catch { } }
    foreach ($ro in $readOnly) { try { if (Test-Path -LiteralPath $ro) { (Get-Item -LiteralPath $ro -Force).Attributes = [System.IO.FileAttributes]::Normal } } catch { } }
    foreach ($root in @($sel, $symRoot)) {
        if (-not (Test-Path -LiteralPath $root)) { continue }
        $held = @($failedLinks | Where-Object { Test-UatUnder $_ $root })
        if ($held.Count -gt 0) {
            Row ("cleanup {0}: junction {1} not removed; recursive delete skipped" -f $root, ($held -join ', ')) $false ("residue_path='{0}'" -f $root)
            continue
        }
        try {
            $v = Test-UatResiduePath -Path $root
            if (-not $v.Ok) { throw ("not validated: {0}" -f $v.Reason) }
            $cerr = Invoke-DeleteLine (Format-LinkSafeDelete $v) $root
            if ($cerr) { throw $cerr }
        } catch {
            Row ("cleanup {0}" -f $root) $false ("link-safe delete failed: {0}; residue_path='{1}'" -f $_.Exception.Message, $root)
            continue
        }
        if (Test-Path -LiteralPath $root) { Row ("cleanup {0}" -f $root) $false 'not removed' }
    }
    try { [void](Clear-UatBlockArtifacts -Harness $harness) } catch { Write-Host ("cleanup: block artifacts not cleared: {0}" -f $_.Exception.Message) }
}
Finish
