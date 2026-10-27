# uat-126.1-common-selftest.ps1 - non-elevated self-test of scripts/lib/uat-126.1-common.ps1
# (Phase 126.1, plan 86).
#
#   powershell -NoProfile -ExecutionPolicy Bypass -File scripts/uat-126.1-common-selftest.ps1
#   powershell -NoProfile -ExecutionPolicy Bypass -File scripts/uat-126.1-common-selftest.ps1 -ParseCheck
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

param([switch]$ParseCheck, [string[]]$Extra = @())

$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'lib\uat-126.1-common.ps1')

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

Write-Host ("uat-126.1-common self-test (plan 126.1-86), PowerShell {0}" -f $PSVersionTable.PSVersion)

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

try {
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
    $jn = Join-Path $sel 'jn-real-nono'
    New-Junction $jn (Join-Path $pd 'nono')
    $r = Resolve-UatBase (Join-Path $jn 'x')
    Row 'G3: Resolve-UatBase refuses a %TEMP% junction to the real nono (by final path)' ((-not $r.Ok) -and ($r.Reason -match 'under the real')) ("reason: {0}" -f $r.Reason)
    Remove-Junction $jn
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
    $wrapOk = ($content.Count -eq 3) -and ($content[0] -match "^Start-Transcript -LiteralPath '.+uat-126\.1-$harness-block-ST-C\.transcript\.txt' -Force$") -and ($content[2] -eq 'Stop-Transcript')
    Row 'B2: a passed run writes its block, wrapped in Start-/Stop-Transcript' $wrapOk ("{0} file(s); first line: {1}" -f $written.Count, $(if ($content.Count) { $content[0] } else { '<none>' }))
    $tr = Read-BlockTranscript -Harness $harness -Id 'ST-C'
    Row 'B3: Read-BlockTranscript flags a missing transcript as an error' ((-not $tr.Exists) -and $tr.HasError) ("exists {0}, error {1}" -f $tr.Exists, $tr.HasError)
    foreach ($w in $written) { Remove-Item -LiteralPath $w -Force }
} catch {
    Row 'self-test ran to the end' $false ("{0} (line {1})" -f $_.Exception.Message, $_.InvocationInfo.ScriptLineNumber)
} finally {
    foreach ($jl in $junctions) { try { Remove-Junction $jl } catch { Write-Host ("cleanup: junction {0} not removed: {1}" -f $jl, $_.Exception.Message) } }
    foreach ($d in $denied) { try { Invoke-Quiet 'icacls.exe' @($d, '/remove:d', ("*{0}" -f $userSid), '/Q') } catch { } }
    foreach ($root in @($sel, $symRoot)) {
        if (Test-Path -LiteralPath $root) { Remove-Item -LiteralPath $root -Recurse -Force -ErrorAction SilentlyContinue }
        if (Test-Path -LiteralPath $root) { Row ("cleanup {0}" -f $root) $false 'not removed' }
    }
    Get-ChildItem -LiteralPath $tempRoot -Filter ("uat-126.1-{0}-block-*" -f $harness) -ErrorAction SilentlyContinue | Remove-Item -Force
}
Finish
