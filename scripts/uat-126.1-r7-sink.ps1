# uat-126.1-r7-sink.ps1 - round-7 receipt-sink UAT (Phase 126.1, plan 87).
#
# Every phase runs NON-elevated and refuses an elevated shell (exit 2). Between the phases the
# operator pastes the printed ELEVATED BLOCKs into an ELEVATED Windows PowerShell, in order:
#
#   powershell -NoProfile -ExecutionPolicy Bypass -File scripts/uat-126.1-r7-sink.ps1 -Phase prepare
#   (elevated) BLOCK R7-A, BLOCK R7-P, BLOCK R7-B, BLOCK R7-S
#   powershell -NoProfile -ExecutionPolicy Bypass -File scripts/uat-126.1-r7-sink.ps1 -Phase verify
#   (elevated) BLOCK R7-Z (cleanup)
#   powershell -NoProfile -ExecutionPolicy Bypass -File scripts/uat-126.1-r7-sink.ps1 -Phase cleanup
#
# -Phase prepare -WhatIfPaths prints the resolved roots, the path guards' verdicts and each
# block's line count, and creates nothing (no scratch root, no log, no block file).
#
# Built on scripts/lib/uat-126.1-common.ps1 (plan 86): the deep read-only snapshot, the scratch
# base resolved by FINAL path, validated and quoted elevated text, and the deferred block writer.
# Every elevated block starts with Start-Transcript into a validated %TEMP% path and ends with
# Stop-Transcript; the next phase reads each transcript, attaches it to the log and FAILS when
# it is absent or holds an error record (fifth-run lesson 1). A block is printed, and its file
# written, only when every check of the phase so far has passed.
#
# Fifth-run lesson 2 (refused first): every check that expects a REFUSAL runs, and must pass,
# before any block is printed; each such row asserts that no block has been printed yet.
# Fifth-run lesson 3 (owner first): BLOCK R7-B sets the foreign sink's owner BEFORE its DACL, and
# the harness asserts that line order before it prints the block.
#
# Every cargo row runs ONE test by its full module path with --exact (--ignored for an ignored
# test; broker tests with the selector `--workspace --bin nono-shell-broker`), and requires exit 0,
# `test result: ok. 1 passed` and the test's own `... ok` line.
#
# Scratch roots (never under <ProgramData>\nono, which is only READ):
#   <ScratchBase>\nono-r7-uat      fixture A: profiles + receipts, a foreign explicit ACE on the
#                                  root (R6-B-WR-04), one seeded legacy record
#   <ScratchBase>\nono-r7-foreign  fixture B: a capped sink owned by LOCAL SERVICE (R6-B-WR-01)
#   <ScratchBase>\nono-r7-fresh    UAT row (e): absent until verify creates it non-elevated
#   %TEMP%\nono-r7-symlink-<rand>  fixture S: the FILE-symlink chain segment (R6-B-WR-02)
# -ScratchBase defaults to the OS ProgramData; a %TEMP% base is for a local dry run of prepare
# (row (e) needs the default base).
#
# prepare:
#   (1) the real tree: deep snapshot of <ProgramData>\nono; real_sink_verdict must be
#       Hardened(None); `nono receipt verify --json` (read only) of the newest session must be
#       sink_shape Hardened + protected, and of pre-migration session fd4be8f26f567495 sink_shape
#       Hardened + legacy-unprotected (plan 78); legacy-sink on the real sink is a FAIL;
#   (2) the live probes of plans 74-79 (non-elevated, %TEMP% only) and the r7 path guard;
#   (3) fixture A, non-elevated; REFUSED FIRST: the agent ancestor walk refuses (its block equals
#       the code's setup block for the scratch sink), the scratch sink is Legacy, and the profile
#       directory fails the ProfileObject rule;
#   (4) fixture S, non-elevated, validated by Test-UatSymlinkFixture;
#   (5) the real tree unchanged; then BLOCK R7-A (the 13-line setup block, 9 under a system
#       parent, derived from crates/nono-cli/src/sink_setup_block.txt), BLOCK R7-P (the
#       profile-object remedy with /reset, plan 79), BLOCK R7-B (fixture B, owner first) and
#       BLOCK R7-S (the file symlink).
# verify:
#   the R7-A/R7-P/R7-B/R7-S transcripts; (a) the scratch sink Hardened(None) with no seam and no
#   S-1-5-32-546 ACE left on its parent, and the profile directory accepted with none left;
#   (b) the seeded record and projection unchanged; (c) the agent ancestor walk accepts and the
#   sink is Hardened; (d) the unguarded WRITE path on the foreign-owned sink; (e) the fresh
#   ProgramData sibling; (f) the file symlink refused by the writer, the hold and verify; the real
#   tree unchanged; then BLOCK R7-Z (cleanup).
# cleanup:
#   the R7-Z transcript, each scratch root absent, and any %TEMP% residue still present.
#
# Exit codes: 0 = RESULT: PASS (all checks), 1 = a check FAILED or the harness could not run,
# 2 = refused because the shell is elevated.

param(
    [string]$Phase = '',
    [string]$ScratchBase = '',
    [switch]$WhatIfPaths
)

$ErrorActionPreference = 'Stop'
# cargo writes progress to stderr; never promote that to a terminating error.
$PSNativeCommandUseErrorActionPreference = $false

. (Join-Path $PSScriptRoot 'lib\uat-126.1-common.ps1')

if (@('prepare', 'verify', 'cleanup') -notcontains $Phase) {
    Write-Host 'Usage: uat-126.1-r7-sink.ps1 -Phase prepare|verify|cleanup [-ScratchBase <dir>] [-WhatIfPaths]'
    exit 1
}
if ($WhatIfPaths -and ($Phase -ne 'prepare')) {
    Write-Host 'FAIL: -WhatIfPaths applies to -Phase prepare only.'
    exit 1
}

# ---------------------------------------------------------------------------------------------
# Elevation refusal
# ---------------------------------------------------------------------------------------------
$identity = [Security.Principal.WindowsIdentity]::GetCurrent()
$principal = New-Object Security.Principal.WindowsPrincipal($identity)
$isAdmin = $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)

Write-Host ("Round-7 receipt-sink UAT (phase 126.1, plan 87), phase: {0}{1}" -f $Phase, $(if ($WhatIfPaths) { ' -WhatIfPaths' } else { '' }))
Write-Host ("whoami:   {0}" -f (& whoami))
Write-Host ("Elevated: {0}" -f $isAdmin)
Write-Host ("PowerShell {0}" -f $PSVersionTable.PSVersion)
if ($isAdmin) {
    Write-Host 'REFUSED: this shell is elevated. Every phase runs NON-elevated; only the named'
    Write-Host 'ELEVATED BLOCKs run elevated. Re-run from a standard PowerShell window.'
    exit 2
}

$repoRoot = Split-Path -Parent $PSScriptRoot
if (-not (Test-Path -LiteralPath (Join-Path $repoRoot 'Cargo.toml'))) {
    Write-Host "FAIL: repo root not found next to the script ($repoRoot)."
    exit 1
}
Set-Location -LiteralPath $repoRoot

# ---------------------------------------------------------------------------------------------
# Paths: every root resolved by final path (Resolve-UatBase), never under the real nono
# ---------------------------------------------------------------------------------------------
$programData = [Environment]::GetFolderPath('CommonApplicationData')
$realNono = Join-Path $programData 'nono'
$realSink = Join-Path $realNono 'receipts'
if (-not $ScratchBase) { $ScratchBase = $programData }
$baseCheck = Resolve-UatBase $ScratchBase
if ((-not $baseCheck.Ok) -or (Test-UatMetachar $baseCheck.Path)) {
    Write-Host ("FAIL: scratch base refused: {0}" -f $(if ($baseCheck.Reason) { $baseCheck.Reason } else { 'it holds a metacharacter' }))
    exit 1
}
$base = $baseCheck.Path
$pdCheck = Resolve-UatBase $programData
$baseIsProgramData = $pdCheck.Ok -and [string]::Equals($base, $pdCheck.Path, [StringComparison]::OrdinalIgnoreCase)
$tempRoot = Get-UatTempRoot
if ((-not $tempRoot) -or (Test-UatMetachar $tempRoot)) {
    Write-Host 'FAIL: the temp root cannot be resolved or holds a metacharacter.'
    exit 1
}

$rootNames = [ordered]@{ uat = 'nono-r7-uat'; foreign = 'nono-r7-foreign'; fresh = 'nono-r7-fresh' }
$roots = [ordered]@{}
foreach ($k in $rootNames.Keys) {
    $r = Resolve-UatBase (Join-Path $base $rootNames[$k])
    if ((-not $r.Ok) -or (Test-UatMetachar $r.Path)) {
        Write-Host ("FAIL: scratch root {0} refused: {1}" -f $rootNames[$k], $r.Reason)
        exit 1
    }
    $roots[$k] = $r
}
$uatRoot = $roots['uat'].Path
$uatSink = Join-Path $uatRoot 'receipts'
$uatProfiles = Join-Path $uatRoot 'profiles'
$foreignRoot = $roots['foreign'].Path
$foreignSink = Join-Path $foreignRoot 'receipts'
$freshRoot = $roots['fresh'].Path
$freshSink = Join-Path $freshRoot 'receipts'
$statePath = Join-Path $tempRoot 'uat-126.1-r7-sink-state.json'
$logPath = Join-Path $tempRoot ("uat-126.1-r7-sink-{0}-{1}.log" -f $Phase, (Get-Date -Format 'yyyyMMdd-HHmmss'))
$templatePath = Join-Path $repoRoot 'crates\nono-cli\src\sink_setup_block.txt'
$Harness = 'r7-sink'
$PreMigrationSession = 'fd4be8f26f567495'

Write-Host ("Repo:     {0} (HEAD {1})" -f $repoRoot, (& git rev-parse --short HEAD 2>$null))
Write-Host ("Real:     {0} (read only)" -f $realNono)
Write-Host ("Scratch:  {0} (nono-r7-uat, nono-r7-foreign, nono-r7-fresh)" -f $base)
Write-Host ("Temp:     {0}" -f $tempRoot)
if (-not $WhatIfPaths) { Write-Host ("Log:      {0}" -f $logPath) }
Write-Host ''

function Add-Log {
    param([string[]]$Lines)
    if ($WhatIfPaths) { return }
    $Lines | Add-Content -LiteralPath $logPath -Encoding UTF8
}

# ---------------------------------------------------------------------------------------------
# The setup-block template (crates/nono-cli/src/sink_setup_block.txt, the real sink's block)
# ---------------------------------------------------------------------------------------------
$TemplateSink = "'C:\ProgramData\nono\receipts'"
$TemplateParent = "'C:\ProgramData\nono'"

function Get-QuotedLiterals {
    param([string]$Line)
    return @([regex]::Matches($Line, "'([^']*)'") | ForEach-Object { "'" + $_.Groups[1].Value + "'" })
}

$template = @()
if (Test-Path -LiteralPath $templatePath) {
    $template = @([System.IO.File]::ReadAllText($templatePath) -split "`n" | ForEach-Object { $_.TrimEnd("`r") } | Where-Object { $_.Trim() -ne '' })
}
# The parent lines (`receipt_sink::ancestor_commands`: takeown and the icacls lines on the parent;
# not the parent's link check, which stays under a system parent); the sink DACL line is the
# /inheritance:r one.
function Test-TemplateParentLine {
    param([string]$Line)
    return ($Line.StartsWith("takeown /F $TemplateParent ") -or $Line.StartsWith("icacls $TemplateParent "))
}
$templateParentLines = @($template | Where-Object { Test-TemplateParentLine $_ })
$templateSinkDacl = @($template | Where-Object { $_.StartsWith("icacls $TemplateSink /inheritance:r /grant:r ") })
$templateOtherLiterals = @($template | ForEach-Object { Get-QuotedLiterals $_ } | Where-Object { ($_ -ne $TemplateSink) -and ($_ -ne $TemplateParent) } | Sort-Object -Unique)

# A directory directly under a volume root (or the root itself) is a system directory: the code
# omits the parent lines there (`receipt_sink::is_system_directory`).
function Test-SystemParent {
    param([string]$Path)
    $parts = Split-UatPath $Path
    return (($null -ne $parts) -and ($parts.Count -le 2))
}

# The template converted for a scratch sink: the template's two path literals replaced by the
# validated, quoted scratch literals; the parent lines dropped under a system parent.
function Convert-SetupBlock {
    param([string]$SinkLiteral, [string]$ParentLiteral, [bool]$SystemParent)
    $out = New-Object System.Collections.Generic.List[string]
    foreach ($line in $template) {
        if ($SystemParent -and (Test-TemplateParentLine $line)) { continue }
        $out.Add($line.Replace($TemplateSink, $SinkLiteral).Replace($TemplateParent, $ParentLiteral))
    }
    return , $out.ToArray()
}

# Every quoted literal in a block line is one of $Allowed (validated paths) or a non-path
# literal the template itself carries.
function Test-BlockLiterals {
    param([string[]]$Lines, [string[]]$Allowed)
    foreach ($line in $Lines) {
        foreach ($lit in (Get-QuotedLiterals $line)) {
            if (($Allowed -notcontains $lit) -and ($templateOtherLiterals -notcontains $lit)) { return $false }
        }
    }
    return $true
}

# ---------------------------------------------------------------------------------------------
# Native and cargo runners
# ---------------------------------------------------------------------------------------------
# Returns @{ Out = stdout lines; Err = stderr lines; Exit }. Windows PowerShell 5.1 turns
# redirected stderr into ErrorRecords; they are split out, never terminating.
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

# The console lines a test run shows. PASTE| and HINT| lines and remedy text go to the log only,
# so only the named blocks show commands.
$ShownLine = '^(running \d+ test|test .+ \.\.\. |test result:|real_sink_verdict|sink_verdict=|low_il_arm_real_sink |legacy_guard_low_il_probe |unguarded_probe |fresh_host_unseamed |parent_lines_(live|control) |freeze_hard_link_live |verify_e2e|symlink_privilege=|r7_|r7_path_guard|acl_scratch |acl_profile_dir |sink_acl_seed |residue_path=|thread .+ panicked|error)'

$script:CargoRuns = New-Object System.Collections.Generic.List[string]

# Run ONE test by full module path with --exact. $Target is 'cli' (-p nono-sandbox-cli --bin nono)
# or 'broker' (--workspace --bin nono-shell-broker; `-p nono-shell-broker` needs NASM). Returns
# @{ Output; Exit; Passed; Failed; LineOk; Ok; Command }; Ok needs exit 0, exactly 1 passed,
# 0 failed and the test's own `test <path> ... ok` line.
function Invoke-CargoRow {
    param(
        [string]$Target,
        [string]$Test,
        [switch]$Ignored,
        [hashtable]$Env = @{}
    )
    $selector = @('-p', 'nono-sandbox-cli', '--bin', 'nono')
    if ($Target -eq 'broker') { $selector = @('--workspace', '--bin', 'nono-shell-broker') }
    $cargoArgs = @('test') + $selector + @('--', $Test, '--exact')
    if ($Ignored) { $cargoArgs += '--ignored' }
    $cargoArgs += '--nocapture'
    $command = 'cargo ' + ($cargoArgs -join ' ')
    $script:CargoRuns.Add($command)
    Write-Host ("Running: {0}" -f $command)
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
    # Split a test's output glued onto a `test <name> ... ` line, so every measurement starts a
    # line of its own.
    $out = @()
    foreach ($line in $raw) {
        if (($line -match '^(test \S+ \.\.\. )(.+)$') -and ($Matches[2] -notmatch '^(ok|FAILED|ignored)')) {
            $out += $Matches[1].TrimEnd()
            $out += $Matches[2]
        } else {
            $out += $line
        }
    }
    Add-Log (@("----- $command -----") + @($Env.Keys | ForEach-Object { "env $_=$($Env[$_])" }) + $raw)
    $text = $out -join "`n"
    $passed = 0
    $failed = 0
    foreach ($m in [regex]::Matches($text, 'test result: \w+\. (\d+) passed; (\d+) failed')) {
        $passed += [int]$m.Groups[1].Value
        $failed += [int]$m.Groups[2].Value
    }
    $lineOk = $text -match ('(?m)^test {0} \.\.\. ok\s*$' -f [regex]::Escape($Test))
    $out | Where-Object { $_ -match $ShownLine } | ForEach-Object { Write-Host "  $_" }
    $ok = ($exit -eq 0) -and ($passed -eq 1) -and ($failed -eq 0) -and $lineOk
    return @{ Output = $out; Exit = $exit; Passed = $passed; Failed = $failed; LineOk = $lineOk; Ok = $ok; Command = $command }
}

function Get-Field {
    param([string]$Line, [string]$Field)
    if ($Line -and ("$Line" -match ("\b{0}=(\S+)" -f [regex]::Escape($Field)))) { return $Matches[1] }
    return $null
}

function Get-FirstLine {
    param($Output, [string]$Pattern)
    return ($Output | Where-Object { $_ -match $Pattern } | Select-Object -First 1)
}

# Every `<field>_denied=<v>` on a measurement line is `true` (and at least one exists).
function Test-AllDenied {
    param([string]$Line)
    if (-not $Line) { return $false }
    $found = [regex]::Matches($Line, '\b(\w+_denied)=(\w+)')
    if ($found.Count -eq 0) { return $false }
    foreach ($m in $found) { if ($m.Groups[2].Value -ne 'true') { return $false } }
    return $true
}

function Format-RowDetail {
    param($Run, [string]$Line)
    $d = "{0} passed, {1} failed, exit {2}" -f $Run.Passed, $Run.Failed, $Run.Exit
    if ($Line) { $d += "; $Line" }
    return $d
}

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

# The effective ACL of one object, the ID (inherited) flag ignored: the owner plus the ACE strings,
# sorted (the plan-53 comparison; the freeze turns inherited ACEs into explicit ones).
function Get-NormalizedAcl {
    param([string]$Path)
    $sections = [System.Security.AccessControl.AccessControlSections]::Owner -bor [System.Security.AccessControl.AccessControlSections]::Access
    $item = Get-Item -LiteralPath $Path -Force
    $sddl = $item.GetAccessControl($sections).GetSecurityDescriptorSddlForm($sections)
    $owner = ''
    if ($sddl -match '^O:([^:]+?)(G:|D:)') { $owner = $Matches[1] }
    $aces = @([regex]::Matches($sddl, '\(([^)]*)\)') | ForEach-Object {
        $parts = $_.Groups[1].Value.Split(';')
        if ($parts.Count -ge 2) { $parts[1] = $parts[1].Replace('ID', '') }
        $parts -join ';'
    })
    return @{ Sddl = $sddl; Normalized = ("O:{0} {1}" -f $owner, (@($aces | Sort-Object) -join '')) }
}

# True when the object's own owner+DACL SDDL (no-follow) holds an ACE for Guests (S-1-5-32-546).
function Test-GuestsAce {
    param([string]$Path)
    $sddl = [NonoUat.Native]::GetSddl($Path)
    return @{ Sddl = $sddl; Has = (($sddl -match ';BG\)') -or ($sddl -match ';S-1-5-32-546\)')) }
}

# A path that must NOT exist yet, for elevated text: Resolve-UatBase (final path, never under the
# real nono, no reparse component), no metacharacter, absent, and its leaf one of the reserved
# round-7 names.
function Test-UnbornRoot {
    param([string]$Path)
    $r = Resolve-UatBase $Path
    if (-not $r.Ok) { return $r }
    if (Test-UatMetachar $r.Path) { return (New-UatPathResult $false $null ("metacharacter in {0}" -f $r.Path)) }
    if ($null -ne (Get-UatAttributes $r.Path)) { return (New-UatPathResult $false $null ("{0} already exists" -f $r.Path)) }
    if ((Split-Path -Leaf $r.Path) -cnotmatch $script:UatResidueLeafPattern) { return (New-UatPathResult $false $null ("leaf of {0} is not a reserved round-7 name" -f $r.Path)) }
    return $r
}

# BLOCK R7-B: fixture B, built from the template's parent lines and sink DACL line. The owner is
# set BEFORE the capped DACL: when an object's owner changes, Windows marks its explicit OWNER
# RIGHTS ACEs inherit-only (fifth UAT run, 89d0ecde).
function New-BlockB {
    param([string]$RootLiteral, [string]$SinkLiteral)
    $lines = New-Object System.Collections.Generic.List[string]
    $lines.Add("New-Item -ItemType Directory -Force -Path $RootLiteral | Out-Null")
    foreach ($l in $templateParentLines) { $lines.Add($l.Replace($TemplateParent, $RootLiteral)) }
    $lines.Add("New-Item -ItemType Directory -Force -Path $SinkLiteral | Out-Null")
    $lines.Add("icacls $SinkLiteral /setowner *S-1-5-19")
    foreach ($l in $templateSinkDacl) { $lines.Add($l.Replace($TemplateSink, $SinkLiteral) + ' "*S-1-3-4:(RX)"') }
    return , $lines.ToArray()
}

# The setowner line precedes every DACL line on the sink.
function Test-OwnerFirst {
    param([string[]]$Lines, [string]$SinkLiteral)
    $owner = -1
    $firstDacl = -1
    for ($i = 0; $i -lt $Lines.Count; $i++) {
        $l = $Lines[$i]
        if (-not $l.Contains("icacls $SinkLiteral ")) { continue }
        if ($l.Contains('/setowner')) { if ($owner -lt 0) { $owner = $i } ; continue }
        if (($l -match '/(grant|deny|inheritance|reset|remove|setintegritylevel)') -and ($firstDacl -lt 0)) { $firstDacl = $i }
    }
    return @{ Ok = (($owner -ge 0) -and ($firstDacl -gt $owner)); Owner = $owner; FirstDacl = $firstDacl }
}

# The commands of a printed remedy: the lines strictly between the header and the terminator.
function Get-RemedyCommands {
    param([string[]]$Output)
    $header = 'Run from an ELEVATED PowerShell, one line at a time:'
    $start = -1
    for ($i = 0; $i -lt $Output.Count; $i++) { if ($Output[$i] -ceq $header) { $start = $i; break } }
    if ($start -lt 0) { return , @() }
    $cmds = New-Object System.Collections.Generic.List[string]
    for ($i = $start + 1; $i -lt $Output.Count; $i++) {
        if ($Output[$i].StartsWith('End of the elevated commands;') -or $Output[$i].StartsWith('----- end of remedy block')) { break }
        $cmds.Add($Output[$i])
    }
    return , $cmds.ToArray()
}

$script:R7BlocksPrinted = 0
function Out-R7Block {
    param([string]$Id, [string]$Purpose, [string[]]$Commands)
    $printed = Write-ElevatedBlock $Id $Purpose $Commands
    if ($printed) {
        $script:R7BlocksPrinted++
        Add-Log (@("===== BLOCK $Id ($Purpose) =====") + $Commands)
    }
    return $printed
}

# A refused-expectation row: it must pass, and no block may have been printed before it.
function Write-RefusedCheck {
    param([string]$Name, [bool]$Ok, [string]$Detail)
    $first = ($script:R7BlocksPrinted -eq 0)
    return (Write-Check ("{0} [refused first: blocks printed so far {1}]" -f $Name, $script:R7BlocksPrinted) ($Ok -and $first) $Detail)
}

$Cli = 'cli'
$Broker = 'broker'
$ProbeMod = 'exec_strategy::sink_acl_probe_tests::probe::'
$R7 = 'exec_strategy::sink_acl_probe_tests::probe::r7::'

# ---------------------------------------------------------------------------------------------
# -WhatIfPaths: resolve and count, create nothing
# ---------------------------------------------------------------------------------------------
if ($WhatIfPaths) {
    Initialize-UatBlocks -Harness $Harness -Silent
    $allOk = $true
    $allOk = (Write-Check 'Scratch base resolved by final path' $true ("{0} (as given {1}; the OS ProgramData: {2})" -f $base, $ScratchBase, $baseIsProgramData)) -and $allOk
    foreach ($k in $roots.Keys) {
        $u = Test-UnbornRoot $roots[$k].Path
        $exists = $null -ne (Get-UatAttributes $roots[$k].Path)
        $allOk = (Write-Check ("Root {0}" -f $rootNames[$k]) ($roots[$k].Ok -and -not $exists) ("{0}; Resolve-UatBase ok; exists {1}; unborn-root guard: {2}" -f $roots[$k].Path, $exists, $(if ($u.Ok) { 'ok' } else { $u.Reason }))) -and $allOk
    }
    foreach ($probe in @((Join-Path $realNono 'x'), ('C:\PROGRA~3\nono\x'), (Join-Path $realNono '..\nono\x'))) {
        $g = Resolve-UatBase $probe
        $allOk = (Write-Check ("Guard refuses {0}" -f $probe) (-not $g.Ok) $g.Reason) -and $allOk
    }
    $symCandidate = Join-Path $tempRoot 'nono-r7-symlink-<rand12>'
    Write-Host ("Symlink root (created at prepare): {0}" -f $symCandidate)
    $allOk = (Write-Check 'Setup-block template read' ($template.Count -gt 0) ("{0}: {1} lines, {2} parent lines, {3} sink DACL line" -f $templatePath, $template.Count, $templateParentLines.Count, $templateSinkDacl.Count)) -and $allOk
    $sysParent = Test-SystemParent $uatRoot
    $countA = $template.Count
    if ($sysParent) { $countA = $template.Count - $templateParentLines.Count }
    $wfSink = Resolve-UatBase $foreignSink
    $wfSinkLit = Format-ElevatedLiteral $wfSink
    $blockB = New-BlockB (Format-ElevatedLiteral $roots['foreign']) $wfSinkLit
    $ownerFirst = Test-OwnerFirst $blockB $wfSinkLit
    Write-Host ("Block line counts (commands; each block adds Start-Transcript and Stop-Transcript):")
    Write-Host ("  R7-A setup block: {0} (template {1}; system parent {2}, so {3} parent lines {4})" -f $countA, $template.Count, $sysParent, $templateParentLines.Count, $(if ($sysParent) { 'dropped' } else { 'kept' }))
    Write-Host '  R7-P profile-object remedy: 4 (plan 79; taken from agent_acl_live_profile_dir at run time and checked)'
    Write-Host ("  R7-B fixture B: {0} (owner first: {1}, setowner line {2}, first DACL line {3})" -f $blockB.Count, $ownerFirst.Ok, ($ownerFirst.Owner + 1), ($ownerFirst.FirstDacl + 1))
    Write-Host '  R7-S file symlink: 1'
    Write-Host '  R7-Z cleanup (verify): 4 roots plus every validated residue path'
    $allOk = (Write-Check 'R7-B sets the owner before the DACL' $ownerFirst.Ok ("setowner line {0}, first DACL line {1}" -f ($ownerFirst.Owner + 1), ($ownerFirst.FirstDacl + 1))) -and $allOk
    Write-Host ''
    if ($allOk) { Write-Host 'RESULT: PASS (all checks). Nothing was created.'; exit 0 }
    Write-Host 'RESULT: FAIL (see FAIL rows above). Nothing was created; paste no block from this run.'
    exit 1
}

# ---------------------------------------------------------------------------------------------
# Every phase: elevation row, real-tree snapshot before
# ---------------------------------------------------------------------------------------------
Initialize-UatBlocks -Harness $Harness
$allOk = $true
$allOk = (Write-Check 'Elevation' (-not $isAdmin) 'shell is non-elevated; an elevated shell is refused with exit 2') -and $allOk
$allOk = (Write-Check 'Setup-block template' (($template.Count -gt 0) -and ($templateParentLines.Count -gt 0) -and ($templateSinkDacl.Count -eq 1)) ("{0}: {1} lines, {2} parent lines, {3} sink DACL line" -f $templatePath, $template.Count, $templateParentLines.Count, $templateSinkDacl.Count)) -and $allOk
if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    $allOk = (Write-Check 'cargo on PATH' $false 'cargo is not on PATH') -and $allOk
}
$realBefore = Get-SinkSnapshot $realNono
Add-Log @("===== real tree before (read only): $realNono =====", $realBefore)
Write-Host ("Real tree (read only): {0} [{1}]" -f $realNono, (Get-SinkSnapshotSummary $realBefore))
$residue = New-Object System.Collections.Generic.List[string]
$next = ''
$state = $null

# =============================================================================================
# prepare
# =============================================================================================
if ($Phase -eq 'prepare') {
    # (1) the real tree: verdict, then two read-only verifies through the built binary
    $a = Invoke-CargoRow $Cli ($ProbeMod + 'sink_acl_shape_live_readonly') -Ignored
    $vLine = Get-FirstLine $a.Output '^real_sink_verdict='
    $allOk = (Write-Check '(1) real_sink_verdict=Hardened(None) (read only)' ($a.Ok -and ("$vLine" -match '^real_sink_verdict=Hardened\(None\) ')) (Format-RowDetail $a $vLine)) -and $allOk

    $build = Invoke-Native 'cargo' @('build', '-p', 'nono-sandbox-cli', '--bin', 'nono')
    Add-Log (@('----- cargo build -p nono-sandbox-cli --bin nono -----') + $build.Out + $build.Err)
    $nonoExe = Join-Path $repoRoot 'target\debug\nono.exe'
    $allOk = (Write-Check '(1) nono.exe built' (($build.Exit -eq 0) -and (Test-Path -LiteralPath $nonoExe)) $nonoExe) -and $allOk
    $newest = Get-ChildItem -LiteralPath $realSink -Filter '*.jsonl' -File -Force -ErrorAction SilentlyContinue | Where-Object { $_.Name -notlike '*.broker.jsonl' } | Sort-Object LastWriteTimeUtc -Descending | Select-Object -First 1
    $verifyRows = @()
    if ($newest) { $verifyRows += , @($newest.BaseName, 'protected', 'the newest session') }
    $verifyRows += , @($PreMigrationSession, 'legacy-unprotected', 'the pre-migration session plan 78 recorded (frozen legacy)')
    if (-not $newest) { $allOk = (Write-Check '(1) newest real session found' $false $realSink) -and $allOk }
    $savedUpdate = [Environment]::GetEnvironmentVariable('NONO_NO_UPDATE_CHECK', 'Process')
    [Environment]::SetEnvironmentVariable('NONO_NO_UPDATE_CHECK', '1', 'Process')
    foreach ($row in $verifyRows) {
        $sid = $row[0]
        if ($sid -cnotmatch '^[A-Za-z0-9_-]{1,128}$') {
            $allOk = (Write-Check ("(1) verify {0}" -f $sid) $false 'session id is not filename-safe') -and $allOk
            continue
        }
        $v = Invoke-Native $nonoExe @('receipt', 'verify', $sid, '--json')
        Add-Log (@("----- nono receipt verify $sid --json (exit $($v.Exit)) -----") + $v.Out + $v.Err)
        $j = $null
        try { $j = (($v.Out -join "`n") | ConvertFrom-Json) } catch { $j = $null }
        $shape = if ($j) { "$($j.sink_shape)" } else { '' }
        $prov = if ($j) { "$($j.provenance)" } else { '' }
        $ok = ($null -ne $j) -and ($shape -eq 'Hardened') -and ($prov -eq $row[1]) -and ($prov -ne 'legacy-sink')
        $allOk = (Write-Check ("(1) nono receipt verify {0} ({1}): sink_shape Hardened, provenance {2}" -f $sid, $row[2], $row[1]) $ok ("exit {0}; sink_shape={1} provenance={2} verified={3}" -f $v.Exit, $shape, $prov, $(if ($j) { $j.verified } else { '?' }))) -and $allOk
    }
    [Environment]::SetEnvironmentVariable('NONO_NO_UPDATE_CHECK', $savedUpdate, 'Process')

    # (2) the live probes (non-elevated, %TEMP% only) and the r7 path guard
    $g = Invoke-CargoRow $Cli ($R7 + 'r7_path_guards_refuse_real_nono')
    $gLine = Get-FirstLine $g.Output '^r7_path_guard '
    $allOk = (Write-Check '(2) r7 path guards refuse the real nono (8.3, .., missing tail, symlink root, fresh host)' $g.Ok (Format-RowDetail $g $gLine)) -and $allOk

    $r = Invoke-CargoRow $Cli 'exec_strategy::launch::low_il_arm_sink_tests::low_il_arm_real_sink_readonly' -Ignored
    $arms = @($r.Output | Where-Object { $_ -match '^low_il_arm_real_sink arm=(BrokerLaunch|LowIlPrimary) ' })
    $armsOk = ($arms.Count -eq 2) -and (@($arms | Where-Object { ($_ -match 'decision_ok=true') -and ($_ -match 'shape: Hardened') }).Count -eq 2)
    $allOk = (Write-Check '(2) low_il_arm_real_sink_readonly (plan 76): decision_ok=true on both Low-IL arms' ($r.Ok -and $armsOk) (Format-RowDetail $r ($arms -join ' | '))) -and $allOk

    $b = Invoke-CargoRow $Broker 'broker::hardened_sink_mirror_tests::broker_legacy_guard_low_il_probe' -Ignored
    $bLine = Get-FirstLine $b.Output '^legacy_guard_low_il_probe '
    $bOk = $b.Ok -and ((Get-Field $bLine 'control_create') -eq 'succeeded') -and ((Get-Field $bLine 'test_create_denied') -eq 'true') -and ((Get-Field $bLine 'test_rename_denied') -eq 'true') -and ($null -ne (Get-Field $bLine 'test_delete_denied'))
    $allOk = (Write-Check '(2) broker_legacy_guard_low_il_probe (plan 74): CONTROL create succeeded; TEST create and rename denied; delete measured (W1)' $bOk (Format-RowDetail $b ("test_delete_denied={0} (measured, not asserted); {1}" -f (Get-Field $bLine 'test_delete_denied'), $bLine))) -and $allOk

    $u = Invoke-CargoRow $Cli ($ProbeMod + 'unguarded_shape_write_restricted_probe') -Ignored
    $uLine = Get-FirstLine $u.Output '^unguarded_probe arm=WriteRestricted '
    $uOk = $u.Ok -and (Test-AllDenied $uLine) -and ((Get-Field $uLine 'control_create') -eq 'true') -and ((Get-Field $uLine 'owner_rename_control') -eq 'succeeded')
    $allOk = (Write-Check '(2) unguarded_shape_write_restricted_probe (plan 75 W13): every attempt denied, controls succeeded' $uOk (Format-RowDetail $u $uLine)) -and $allOk
    $ac = Invoke-CargoRow $Broker 'broker::hardened_sink_mirror_tests::unguarded_shape_appcontainer_probe' -Ignored
    $acLine = Get-FirstLine $ac.Output '^unguarded_probe arm=appcontainer '
    $acOk = $ac.Ok -and (Test-AllDenied $acLine) -and ((Get-Field $acLine 'control_create') -eq 'true') -and ((Get-Field $acLine 'owner_rename_control') -eq 'succeeded')
    $allOk = (Write-Check '(2) unguarded_shape_appcontainer_probe (plan 75 W13): every attempt denied, controls succeeded' $acOk (Format-RowDetail $ac $acLine)) -and $allOk
    $li = Invoke-CargoRow $Broker 'broker::hardened_sink_mirror_tests::unguarded_shape_low_il_probe' -Ignored
    $liLine = Get-FirstLine $li.Output '^unguarded_probe arm=lowil '
    $allOk = (Write-Check '(2) unguarded_shape_low_il_probe (plan 75): line recorded (a measurement; plan 76 refuses Low-IL arms beside a non-Hardened sink)' ($li.Ok -and [bool]$liLine) (Format-RowDetail $li $liLine)) -and $allOk

    $f = Invoke-CargoRow $Cli 'receipt_sink::tests::fresh_host_sink_unseamed'
    $fLine = Get-FirstLine $f.Output '^fresh_host_unseamed verdict='
    $fOk = $f.Ok -and ("$fLine" -match 'UntrustedAncestor') -and ((Get-Field $fLine 'receipt_written') -eq 'true') -and ((Get-Field $fLine 'descriptor_unchanged') -eq 'true')
    $allOk = (Write-Check '(2) fresh_host_sink_unseamed (plan 75): Legacy(UntrustedAncestor), written, descriptor unchanged' $fOk (Format-RowDetail $f $fLine)) -and $allOk

    $bg = Invoke-CargoRow $Cli 'receipt_sink::tests::broad_grant_ancestor_refused'
    $allOk = (Write-Check '(2) broad_grant_ancestor_refused (plan 73)' $bg.Ok (Format-RowDetail $bg '')) -and $allOk

    $pl = Invoke-CargoRow $Cli 'receipt_sink::tests::parent_lines_clear_foreign_ace_live'
    $plLine = Get-FirstLine $pl.Output '^parent_lines_live foreign_ace_removed=true ancestor_rule_ok=true rows='
    $allOk = (Write-Check '(2) parent_lines_clear_foreign_ace_live (plan 79): the printed parent lines clear every start state' ($pl.Ok -and ("$plLine" -match 'rows=5$')) (Format-RowDetail $pl $plLine)) -and $allOk
    $pc = Invoke-CargoRow $Cli 'receipt_sink::tests::parent_lines_control_without_reset'
    $pcLines = @($pc.Output | Where-Object { $_ -match '^parent_lines_control ' })
    $pcOk = $pc.Ok -and ($pcLines.Count -eq 5) -and (@($pcLines | Where-Object { $_ -match 'foreign_ace_kept=true' }).Count -eq 5)
    $allOk = (Write-Check '(2) parent_lines_control_without_reset (plan 79): without /reset every start ACE survives' $pcOk (Format-RowDetail $pc ("{0} control rows" -f $pcLines.Count))) -and $allOk
    $fh = Invoke-CargoRow $Cli 'receipt_sink::tests::freeze_hard_link_live'
    $fhLine = Get-FirstLine $fh.Output '^freeze_hard_link_live '
    $allOk = (Write-Check '(2) freeze_hard_link_live (plan 79): hard-linked and plain records frozen' ($fh.Ok -and ((Get-Field $fhLine 'hard_link_frozen') -eq 'true') -and ((Get-Field $fhLine 'plain_frozen') -eq 'true')) (Format-RowDetail $fh $fhLine)) -and $allOk

    foreach ($t in @('verify_low_label_segment_foreign', 'verify_low_label_control')) {
        $vl = Invoke-CargoRow $Cli ('receipt_commands::tests::' + $t)
        $allOk = (Write-Check ("(2) {0} (plan 78)" -f $t) $vl.Ok (Format-RowDetail $vl '')) -and $allOk
    }
    $e2 = Invoke-CargoRow $Cli 'exec_strategy::sink_acl_probe_tests::verify_e2e::verify_e2e_low_il_planted_broker_segment' -Ignored
    $e2Line = Get-FirstLine $e2.Output '^verify_e2e create_succeeded='
    $e2Ok = $e2.Ok -and ((Get-Field $e2Line 'create_succeeded') -eq 'true') -and ((Get-Field $e2Line 'planted_label_rid') -eq '0x1000') -and ("$e2Line" -match 'verified=false provenance="failed"')
    $allOk = (Write-Check '(2) verify_e2e_low_il_planted_broker_segment (plan 78): the Low-IL forgery is planted and verify rejects it' $e2Ok (Format-RowDetail $e2 $e2Line)) -and $allOk
    $ec = Invoke-CargoRow $Cli 'exec_strategy::sink_acl_probe_tests::verify_e2e::verify_e2e_control_unlabelled' -Ignored
    $ecLine = Get-FirstLine $ec.Output '^verify_e2e_control '
    $allOk = (Write-Check '(2) verify_e2e_control_unlabelled (plan 78): the Medium control verifies' ($ec.Ok -and ("$ecLine" -match 'broker_verdict=verified verified=true')) (Format-RowDetail $ec $ecLine)) -and $allOk

    $junction = @(
        @($Cli, 'receipt_sink::tests::resume_refuses_junction_segment'),
        @($Cli, 'receipt_sink::tests::resume_refuses_symlink_segment'),
        @($Cli, 'receipt_sink::tests::append_refuses_link'),
        @($Cli, 'exec_strategy::launch::agent_hold_job_tests::chain_hold_refuses_junction'),
        @($Broker, 'broker::hardened_sink_mirror_tests::broker_resume_refuses_symlink_segment')
    )
    foreach ($jt in $junction) {
        $jr = Invoke-CargoRow $jt[0] $jt[1]
        $priv = Get-FirstLine $jr.Output '^symlink_privilege='
        $allOk = (Write-Check ("(2) {0} (plan 77)" -f ($jt[1] -replace '^.*::', '')) $jr.Ok (Format-RowDetail $jr $(if ($priv) { "$priv (symlink branch: true runs it here, false leaves it to R7-S)" } else { '' }))) -and $allOk
    }

    $probeOutput = @($u.Output + $ac.Output + $li.Output + $b.Output + $f.Output + $e2.Output + $ec.Output + $pl.Output + $pc.Output + $fh.Output)
    foreach ($p in (Get-UatResidueLines $probeOutput)) { if (-not $residue.Contains($p)) { $residue.Add($p) } }

    # (3) fixture A, non-elevated, then the REFUSED-FIRST checks
    $preexisting = @(@($uatRoot, $foreignRoot, $freshRoot) | Where-Object { $null -ne (Get-UatAttributes $_) })
    $allOk = (Write-Check '(3) Scratch roots are new' ($preexisting.Count -eq 0) $(if ($preexisting.Count -eq 0) { "$uatRoot, $foreignRoot, $freshRoot absent" } else { ("already exist: {0}; remove them with BLOCK R7-Z of the last run (elevated) and re-run prepare" -f ($preexisting -join ', ')) })) -and $allOk
    $seedOk = $false
    $recordHash = ''; $projectionHash = ''; $recordAcl = $null; $projectionAcl = $null
    if ($allOk) {
        New-Item -ItemType Directory -Force -Path $uatProfiles | Out-Null
        New-Item -ItemType Directory -Force -Path $uatSink | Out-Null
        $grant = Invoke-Native 'icacls' @($uatRoot, '/grant', '*S-1-5-32-546:(OI)(CI)F')
        $pgrant = Invoke-Native 'icacls' @($uatProfiles, '/grant', '*S-1-5-32-546:(OI)(CI)M')
        Add-Log (@("icacls $uatRoot /grant Guests (exit $($grant.Exit))") + $grant.Out + $grant.Err + @("icacls $uatProfiles /grant Guests (exit $($pgrant.Exit))") + $pgrant.Out + $pgrant.Err)
        $rootGuests = Test-GuestsAce $uatRoot
        $profGuests = Test-GuestsAce $uatProfiles
        $allOk = (Write-Check '(3) Fixture A: user-created root with an explicit Guests (S-1-5-32-546) ACE (R6-B-WR-04)' (($grant.Exit -eq 0) -and $rootGuests.Has) $rootGuests.Sddl) -and $allOk
        $allOk = (Write-Check '(3) Fixture A: the profile directory carries its own explicit Guests ACE (plan 79 profile /reset)' (($pgrant.Exit -eq 0) -and $profGuests.Has) $profGuests.Sddl) -and $allOk

        $d = Invoke-CargoRow $Cli ($ProbeMod + 'sink_acl_seed_legacy') -Ignored -Env @{ NONO_R5_SINK_ROOT = $uatRoot }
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
        }
        $allOk = (Write-Check '(3) Legacy record seeded' $seedOk $(if ($seedOk) { "legacy-0001.jsonl sha256=$recordHash; projection sha256=$projectionHash" } else { 'seeding test failed or hash mismatch' })) -and $allOk
        $seedPaste = @($d.Output | Where-Object { $_ -match '^PASTE\| ' } | ForEach-Object { $_.Substring(7) })

        # REFUSED FIRST (fifth-run lesson 2): each refusal is proven before any block is printed.
        $acl = Invoke-CargoRow $Cli 'profile::agent_acl::tests::agent_acl_live_scratch_root' -Ignored -Env @{ NONO_R3_ACL_ROOT = $uatRoot; NONO_R3_ACL_EXPECT = 'refused' }
        $aclLine = Get-FirstLine $acl.Output '^acl_scratch outcome='
        $aclCmds = Get-RemedyCommands $acl.Output
        Add-Log (@('----- agent_acl_live_scratch_root (refused): whole output above; remedy commands: -----') + $aclCmds)
        $allOk = (Write-RefusedCheck '(3) Agent ancestor walk REFUSES fixture A (agent_acl_live_scratch_root, EXPECT=refused)' ($acl.Ok -and ("$aclLine" -match '^acl_scratch outcome=refused sink_ok=false')) (Format-RowDetail $acl $aclLine)) -and $allOk
        $sv = Invoke-CargoRow $Cli ($R7 + 'r7_sink_verdict') -Ignored -Env @{ NONO_R7_SINK = $uatSink }
        $svLine = Get-FirstLine $sv.Output '^sink_verdict='
        $allOk = (Write-RefusedCheck '(3) Scratch sink is Legacy before the setup block (r7_sink_verdict)' ($sv.Ok -and ("$svLine" -match '^sink_verdict=Legacy\(')) (Format-RowDetail $sv $svLine)) -and $allOk
        $pr = Invoke-CargoRow $Cli 'profile::agent_acl::tests::agent_acl_live_profile_dir' -Ignored -Env @{ NONO_R3_ACL_PROFILE_DIR = $uatProfiles; NONO_R3_ACL_EXPECT = 'refused' }
        $prLine = Get-FirstLine $pr.Output '^acl_profile_dir outcome='
        $prCmds = Get-RemedyCommands $pr.Output
        Add-Log (@('----- agent_acl_live_profile_dir (refused): remedy commands: -----') + $prCmds)
        $allOk = (Write-RefusedCheck '(3) Profile directory REFUSED by the ProfileObject rule (agent_acl_live_profile_dir, EXPECT=refused)' ($pr.Ok -and ("$prLine" -match '^acl_profile_dir outcome=refused')) (Format-RowDetail $pr $prLine)) -and $allOk

        # BLOCK R7-A: derived from the template, equal to the code's own block three ways.
        $s = Invoke-CargoRow $Cli ($ProbeMod + 'sink_acl_print_setup_block') -Ignored -Env @{ NONO_R6_SINK = $uatSink }
        $codeBlock = @($s.Output | Where-Object { $_ -match '^PASTE\| ' } | ForEach-Object { $_.Substring(7) })
        $vRoot = Test-UatResiduePath $uatRoot -ScratchBase $base -Residue
        $vSink = Test-UatResiduePath $uatSink -ScratchBase $base
        $vProf = Test-UatResiduePath $uatProfiles -ScratchBase $base
        $blockA = @()
        $blockP = @()
        if ($vRoot.Ok -and $vSink.Ok -and $vProf.Ok) {
            $rootLit = Format-ElevatedLiteral $vRoot
            $sinkLit = Format-ElevatedLiteral $vSink
            $profLit = Format-ElevatedLiteral $vProf
            $sysParent = Test-SystemParent $uatRoot
            $blockA = Convert-SetupBlock $sinkLit $rootLit $sysParent
            $expectedA = $template.Count
            if ($sysParent) { $expectedA = $template.Count - $templateParentLines.Count }
            $allOk = (Write-Check '(3) BLOCK R7-A line count derived from sink_setup_block.txt' ($blockA.Count -eq $expectedA) ("{0} lines (template {1}; system parent {2})" -f $blockA.Count, $template.Count, $sysParent)) -and $allOk
            $allOk = (Write-Check '(3) BLOCK R7-A equals the code''s block (sink_acl_print_setup_block, the seeding test, the agent refusal)' ($s.Ok -and (($blockA -join "`n") -ceq ($codeBlock -join "`n")) -and (($blockA -join "`n") -ceq ($seedPaste -join "`n")) -and (($blockA -join "`n") -ceq ($aclCmds -join "`n"))) ("derived {0}, printed {1}, seed {2}, agent refusal {3} lines" -f $blockA.Count, $codeBlock.Count, $seedPaste.Count, $aclCmds.Count)) -and $allOk
            $hasReset = ($sysParent) -or (@($blockA | Where-Object { $_ -ceq "icacls $rootLit /reset" }).Count -eq 1)
            $allOk = (Write-Check ("(3) BLOCK R7-A holds icacls {0} /reset (R6-B-WR-04)" -f $rootLit) $hasReset 'the parent reset runs after takeown, before /inheritance:r /grant:r') -and $allOk
            $allOk = (Write-Check '(3) BLOCK R7-A names only the validated scratch paths' (Test-BlockLiterals $blockA @($rootLit, $sinkLit)) ("{0}, {1}" -f $rootLit, $sinkLit)) -and $allOk
            # BLOCK R7-P: the code's profile-object remedy, accepted only in its plan-79 shape.
            $blockP = @($prCmds)
            $pShape = ($blockP.Count -eq 4) -and ($blockP[0] -ceq "New-Item -ItemType Directory -Force -Path $profLit | Out-Null") -and ($blockP[1] -ceq "takeown /F $profLit /A") -and ($blockP[2] -ceq "icacls $profLit /reset") -and $blockP[3].StartsWith("icacls $profLit /inheritance:r /grant:r ")
            $pLits = @($blockP | ForEach-Object { Get-QuotedLiterals $_ } | Where-Object { $_ -ne $profLit })
            $allOk = (Write-Check '(3) BLOCK R7-P is the 4-line profile-object remedy with /reset second-to-last, naming only the profile directory' ($pShape -and ($pLits.Count -eq 0)) ("{0} lines" -f $blockP.Count)) -and $allOk
        } else {
            $allOk = (Write-Check '(3) Fixture A paths validate for elevated text' $false ("root: {0}; sink: {1}; profiles: {2}" -f $vRoot.Reason, $vSink.Reason, $vProf.Reason)) -and $allOk
        }
    }

    # (4) fixture S, non-elevated
    $rand = -join ((48..57) + (65..90) + (97..122) | Get-Random -Count 12 | ForEach-Object { [char]$_ })
    $symCheck = Resolve-UatBase (Join-Path $tempRoot ("nono-r7-symlink-{0}" -f $rand))
    $symRoot = $null
    $blockS = @()
    $fixture = $null
    if ($symCheck.Ok -and ($null -eq (Get-UatAttributes $symCheck.Path))) {
        $symRoot = $symCheck.Path
        $sf = Invoke-CargoRow $Cli ($R7 + 'r7_symlink_fixture_prepare') -Ignored -Env @{ NONO_R7_SYMLINK_ROOT = $symRoot }
        $sfLine = Get-FirstLine $sf.Output '^r7_symlink_fixture '
        $link = $null; $target = $null
        if ("$sfLine" -match '^r7_symlink_fixture sink=(.+) target=(.+) link=(.+)$') { $target = $Matches[2]; $link = $Matches[3] }
        $allOk = (Write-Check '(4) Fixture S built (r7_symlink_fixture_prepare)' ($sf.Ok -and [bool]$link) (Format-RowDetail $sf $sfLine)) -and $allOk
        if ($link) {
            $fixture = Test-UatSymlinkFixture -Root $symRoot -Link $link -Target $target
            $allOk = (Write-Check '(4) Fixture S validated (Test-UatSymlinkFixture: link absent, target a regular file, both under the root, plain leaves)' $fixture.Ok $(if ($fixture.Ok) { "link $($fixture.Link) -> target $($fixture.Target)" } else { $fixture.Reason })) -and $allOk
            if ($fixture.Ok) {
                $blockS = @(("New-Item -ItemType SymbolicLink -Path {0} -Target {1} | Out-Null" -f (Format-ElevatedLiteral $fixture -Property Link), (Format-ElevatedLiteral $fixture -Property Target)))
            }
        }
    } else {
        $allOk = (Write-Check '(4) Fixture S root resolves under %TEMP% and is new' $false $symCheck.Reason) -and $allOk
    }

    # (5) BLOCK R7-B: built from validated literals, owner first (fifth-run lesson 3)
    $uForeign = Test-UnbornRoot $foreignRoot
    $blockB = @()
    if ($uForeign.Ok) {
        $fRootLit = Format-ElevatedLiteral $uForeign
        $fSinkLit = Format-ElevatedLiteral (Resolve-UatBase (Join-Path $uForeign.Path 'receipts'))
        $blockB = New-BlockB $fRootLit $fSinkLit
        $of = Test-OwnerFirst $blockB $fSinkLit
        $allOk = (Write-Check '(5) BLOCK R7-B sets the sink owner BEFORE its DACL' $of.Ok ("setowner line {0}, first DACL line {1} of {2}" -f ($of.Owner + 1), ($of.FirstDacl + 1), $blockB.Count)) -and $allOk
        $allOk = (Write-Check '(5) BLOCK R7-B names only the validated foreign root and sink' (Test-BlockLiterals $blockB @($fRootLit, $fSinkLit)) ("{0}, {1}" -f $fRootLit, $fSinkLit)) -and $allOk
    } else {
        $allOk = (Write-Check '(5) Fixture B root validates (unborn, reserved name, not under the real nono)' $false $uForeign.Reason) -and $allOk
    }
    $uFresh = Test-UnbornRoot $freshRoot
    $allOk = (Write-Check '(5) The fresh-host root is absent (verify row (e) creates it)' $uFresh.Ok $(if ($uFresh.Ok) { $freshRoot } else { $uFresh.Reason })) -and $allOk

    # The real tree, before any block is printed
    $realAfter = Get-SinkSnapshot $realNono
    Add-Log @("===== real tree after (read only): $realNono =====", $realAfter)
    $cmp = Compare-SinkSnapshot $realBefore $realAfter $realNono
    $allOk = (Write-Check 'real_tree_untouched' ($cmp.Verdict -eq 'PASS') $cmp.Text) -and $allOk

    # The blocks: printed only now, and only if every check above passed (the library refuses
    # after the first FAIL row).
    if ($allOk) {
        $allOk = (Write-Check 'BLOCK R7-A printed (harden the scratch sink and its parent)' (Out-R7Block 'R7-A' 'harden the scratch sink and its parent (the setup block)' $blockA) 'between its named markers') -and $allOk
        $allOk = (Write-Check 'BLOCK R7-P printed (the profile-object remedy)' (Out-R7Block 'R7-P' 'lock down the scratch profile directory (profile-object remedy)' $blockP) 'between its named markers') -and $allOk
        $allOk = (Write-Check 'BLOCK R7-B printed (the foreign-owned capped sink, owner first)' (Out-R7Block 'R7-B' 'create the foreign-owned capped sink, owner before DACL' $blockB) 'between its named markers') -and $allOk
        $allOk = (Write-Check 'BLOCK R7-S printed (the file symlink)' (Out-R7Block 'R7-S' 'make the chain-file name a FILE symlink to the protected segment' $blockS) 'between its named markers') -and $allOk
    }

    $state = [ordered]@{
        harness = $Harness; base = $base; prepare_log = $logPath
        record_sha256 = $recordHash; projection_sha256 = $projectionHash
        record_acl = $(if ($recordAcl) { $recordAcl.Normalized } else { '' })
        projection_acl = $(if ($projectionAcl) { $projectionAcl.Normalized } else { '' })
        symlink_root = $(if ($symRoot) { $symRoot } else { '' })
        residue = @($residue)
    }
    $state | ConvertTo-Json | Set-Content -LiteralPath $statePath -Encoding UTF8
    Add-Log @("state written: $statePath")
    $next = 'Next: paste BLOCK R7-A, R7-P, R7-B and R7-S, in that order, each into an ELEVATED Windows PowerShell, then run -Phase verify'
} else {
    # verify / cleanup: the prepare state, every value re-validated before use
    if (-not (Test-Path -LiteralPath $statePath)) {
        Write-Host "FAIL: no prepare state at $statePath; run -Phase prepare first."
        exit 1
    }
    $state = Get-Content -LiteralPath $statePath -Raw | ConvertFrom-Json
    $allOk = (Write-Check 'Prepare state matches this scratch base' ([string]::Equals("$($state.base)", $base, [StringComparison]::OrdinalIgnoreCase)) ("state base {0}" -f $state.base)) -and $allOk
    foreach ($p in @($state.residue)) { if ($p) { $residue.Add("$p") } }
}

# The symlink root from the state, re-validated: a direct temp child named nono-r7-symlink-<rand>.
function Get-StateSymlinkRoot {
    $sr = "$($state.symlink_root)"
    if (-not $sr) { return $null }
    $r = Resolve-UatBase $sr
    if ((-not $r.Ok) -or (Test-UatMetachar $r.Path)) { return $null }
    if (-not [string]::Equals((Split-Path -Parent $r.Path), $tempRoot, [StringComparison]::OrdinalIgnoreCase)) { return $null }
    if ((Split-Path -Leaf $r.Path) -cnotmatch '^nono-r7-symlink-[A-Za-z0-9]{1,16}$') { return $null }
    return $r.Path
}

# =============================================================================================
# verify
# =============================================================================================
if ($Phase -eq 'verify') {
    foreach ($id in @('R7-A', 'R7-P', 'R7-B', 'R7-S')) {
        $t = Read-BlockTranscript -Harness $Harness -Id $id
        Add-Log (@("===== transcript of BLOCK $id ($($t.Path), exists $($t.Exists)) =====") + @($t.Text))
        $allOk = (Write-Check ("Transcript of BLOCK {0} present, no error record" -f $id) ($t.Exists -and -not $t.HasError) ("{0}; exists {1}; error {2}" -f $t.Path, $t.Exists, $t.HasError)) -and $allOk
    }

    # (a) the scratch sink Hardened with no seam; no Guests ACE left on its parent or the profiles
    $a = Invoke-CargoRow $Cli ($R7 + 'r7_sink_verdict') -Ignored -Env @{ NONO_R7_SINK = $uatSink }
    $aLine = Get-FirstLine $a.Output '^sink_verdict='
    $allOk = (Write-Check '(a) Scratch sink Hardened(None) on the real chain, no seam (r7_sink_verdict)' ($a.Ok -and ("$aLine" -match '^sink_verdict=Hardened\(None\) ')) (Format-RowDetail $a $aLine)) -and $allOk
    if (Test-Path -LiteralPath $uatRoot) {
        $rg = Test-GuestsAce $uatRoot
        $allOk = (Write-Check '(a) The parent''s takeown + /reset removed the explicit Guests ACE, owner Administrators (R6-B-WR-04)' ((-not $rg.Has) -and ($rg.Sddl -match '^O:BA')) $rg.Sddl) -and $allOk
    } else {
        $allOk = (Write-Check '(a) Scratch root present' $false $uatRoot) -and $allOk
    }
    $pa = Invoke-CargoRow $Cli 'profile::agent_acl::tests::agent_acl_live_profile_dir' -Ignored -Env @{ NONO_R3_ACL_PROFILE_DIR = $uatProfiles; NONO_R3_ACL_EXPECT = 'accepted' }
    $paLine = Get-FirstLine $pa.Output '^acl_profile_dir outcome='
    $pg = $null
    if (Test-Path -LiteralPath $uatProfiles) { $pg = Test-GuestsAce $uatProfiles }
    $allOk = (Write-Check '(a) Profile directory ACCEPTED by the ProfileObject rule after BLOCK R7-P, no Guests ACE left (plan 79 profile /reset)' ($pa.Ok -and ("$paLine" -match '^acl_profile_dir outcome=accepted') -and ($null -ne $pg) -and (-not $pg.Has)) (Format-RowDetail $pa ("{0}; {1}" -f $paLine, $(if ($pg) { $pg.Sddl } else { 'absent' })))) -and $allOk

    # (b) the seeded record set frozen, not changed
    $record = Join-Path $uatSink 'legacy-0001.jsonl'
    $projection = Join-Path (Join-Path $uatSink 'legacy-0001') 'legacy-0001.receipt.json'
    $hashesValid = ("$($state.record_sha256)" -cmatch '^[0-9a-f]{64}$') -and ("$($state.projection_sha256)" -cmatch '^[0-9a-f]{64}$')
    $recordNow = $null; $projectionNow = $null
    if (Test-Path -LiteralPath $record) { $recordNow = Get-Sha256 $record }
    if (Test-Path -LiteralPath $projection) { $projectionNow = Get-Sha256 $projection }
    $allOk = (Write-Check '(b) Seeded record unchanged (hash)' ($hashesValid -and ($recordNow -eq $state.record_sha256)) ("prepare {0}, now {1}" -f $state.record_sha256, $recordNow)) -and $allOk
    $allOk = (Write-Check '(b) Seeded projection unchanged and not moved (hash)' ($hashesValid -and ($projectionNow -eq $state.projection_sha256)) ("prepare {0}, now {1}" -f $state.projection_sha256, $projectionNow)) -and $allOk
    if ($recordNow) {
        $ra = Get-NormalizedAcl $record
        $allOk = (Write-Check '(b) Seeded record effective ACL unchanged (owner + ACEs, ID flag ignored)' ($ra.Normalized -eq $state.record_acl) ("prepare [{0}] now [{1}]" -f $state.record_acl, $ra.Normalized)) -and $allOk
    }
    if ($projectionNow) {
        $pa2 = Get-NormalizedAcl $projection
        $allOk = (Write-Check '(b) Seeded projection effective ACL unchanged (owner + ACEs, ID flag ignored)' ($pa2.Normalized -eq $state.projection_acl) ("prepare [{0}] now [{1}]" -f $state.projection_acl, $pa2.Normalized)) -and $allOk
    }

    # (c) the agent ancestor walk accepts; the sink is Hardened
    $c = Invoke-CargoRow $Cli 'profile::agent_acl::tests::agent_acl_live_scratch_root' -Ignored -Env @{ NONO_R3_ACL_ROOT = $uatRoot; NONO_R3_ACL_EXPECT = 'accepted' }
    $cLine = Get-FirstLine $c.Output '^acl_scratch outcome='
    $allOk = (Write-Check '(c) Agent ancestor walk ACCEPTS fixture A and the sink is Hardened (agent_acl_live_scratch_root, EXPECT=accepted)' ($c.Ok -and ("$cLine" -match '^acl_scratch outcome=accepted sink_ok=true ') -and ("$cLine" -match 'Hardened')) (Format-RowDetail $c $cLine)) -and $allOk

    # (d) the unguarded WRITE path on the foreign-owned capped sink (plan 75's W13 decision)
    $d = Invoke-CargoRow $Cli ($R7 + 'r7_unguarded_sink_write') -Ignored -Env @{ NONO_R7_SINK = $foreignSink; NONO_R7_EXPECT = 'unguarded' }
    $dLine = Get-FirstLine $d.Output '^r7_unguarded verdict='
    $dOk = $d.Ok -and ("$dLine" -match '^r7_unguarded verdict=Legacy\(ForeignOwner\) guard=Ok receipt_written=true descriptor_unchanged=true unguarded_hint_seen=true')
    $allOk = (Write-Check '(d) Foreign-owned capped sink: Legacy(ForeignOwner), guard Ok, receipt written, descriptor unchanged, LegacyUnguarded warned. This row tests the unguarded WRITE path only; no confined child runs against this sink (the confined-child evidence is plan 75''s probes)' $dOk (Format-RowDetail $d $dLine)) -and $allOk

    # (e) a fresh user-created ProgramData sibling (absent before; refused if present)
    if (-not $baseIsProgramData) {
        $allOk = (Write-Check '(e) Fresh ProgramData sibling' $false ("needs the default scratch base (the OS ProgramData); this run's base is {0}" -f $base)) -and $allOk
    } elseif ($null -ne (Get-UatAttributes $freshRoot)) {
        $allOk = (Write-Check '(e) Fresh ProgramData sibling is absent before the row' $false ("{0} exists; remove it with BLOCK R7-Z (elevated) and re-run prepare" -f $freshRoot)) -and $allOk
    } else {
        $e = Invoke-CargoRow $Cli ($R7 + 'r7_fresh_host_programdata') -Ignored -Env @{ NONO_R7_SINK = $freshSink; NONO_R7_EXPECT = 'unguarded' }
        $eLine = Get-FirstLine $e.Output '^r7_fresh verdict='
        $eOk = $e.Ok -and ("$eLine" -match '^r7_fresh verdict=Legacy\(UntrustedAncestor\(') -and ("$eLine" -match 'guard=Ok receipt_written=true descriptor_unchanged=true unguarded_hint_seen=true')
        $allOk = (Write-Check '(e) Fresh ProgramData sibling: created by the production path, Legacy(UntrustedAncestor), written unguarded, descriptor as created (plan 75)' $eOk (Format-RowDetail $e $eLine)) -and $allOk
    }

    # (f) the file symlink at a chain-file name
    $symRoot = Get-StateSymlinkRoot
    if ($symRoot) {
        $f = Invoke-CargoRow $Cli ($R7 + 'r7_symlink_segment_refused') -Ignored -Env @{ NONO_R7_SYMLINK_ROOT = $symRoot }
        $fLine = Get-FirstLine $f.Output '^r7_symlink writer_refused='
        $fOk = $f.Ok -and ("$fLine" -match '^r7_symlink writer_refused=true hold_refused=true verify_failed=true target_unchanged=true link_follows_control=true ')
        $allOk = (Write-Check '(f) FILE symlink refused by the writer, the chain hold and verify; target unchanged; the link follows (control) (R6-B-WR-02)' $fOk (Format-RowDetail $f $fLine)) -and $allOk
        foreach ($p in (Get-UatResidueLines $f.Output)) { if (-not $residue.Contains($p)) { $residue.Add($p) } }
    } else {
        $allOk = (Write-Check '(f) Fixture S root from the prepare state validates' $false ("{0}" -f $state.symlink_root)) -and $allOk
    }

    $realAfter = Get-SinkSnapshot $realNono
    Add-Log @("===== real tree after (read only): $realNono =====", $realAfter)
    $cmp = Compare-SinkSnapshot $realBefore $realAfter $realNono
    $allOk = (Write-Check 'real_tree_untouched' ($cmp.Verdict -eq 'PASS') $cmp.Text) -and $allOk

    # BLOCK R7-Z: every path validated now (never the state file's text).
    $blockZ = New-Object System.Collections.Generic.List[string]
    $refusedZ = New-Object System.Collections.Generic.List[string]
    foreach ($k in $roots.Keys) {
        if ($null -eq (Get-UatAttributes $roots[$k].Path)) { continue }
        $vz = Test-UatResiduePath $roots[$k].Path -ScratchBase $base -Residue
        if ($vz.Ok) { $blockZ.Add(("Remove-Item -Recurse -Force -LiteralPath {0} -ErrorAction Continue" -f (Format-ElevatedLiteral $vz))) } else { $refusedZ.Add(("{0}: {1}" -f $roots[$k].Path, $vz.Reason)) }
    }
    $zPaths = @($residue)
    if ($symRoot) { $zPaths = @($symRoot) + $zPaths }
    foreach ($p in $zPaths) {
        if ($null -eq (Get-UatAttributes $p)) { continue }
        $vz = Test-UatResiduePath $p -Residue
        if ($vz.Ok) { $blockZ.Add(("Remove-Item -Recurse -Force -LiteralPath {0} -ErrorAction Continue" -f (Format-ElevatedLiteral $vz))) } else { $refusedZ.Add(("{0}: {1}" -f $p, $vz.Reason)) }
    }
    foreach ($rz in $refusedZ) { Write-Host ("  not in BLOCK R7-Z (refused by validation): {0}" -f $rz) }
    Add-Log (@('----- R7-Z candidates refused by validation -----') + @($refusedZ))
    if ($allOk -and ($blockZ.Count -gt 0)) {
        $allOk = (Write-Check 'BLOCK R7-Z printed (cleanup)' (Out-R7Block 'R7-Z' 'cleanup' $blockZ.ToArray()) ("{0} validated paths" -f $blockZ.Count)) -and $allOk
    }
    $next = 'Next: paste BLOCK R7-Z into an ELEVATED Windows PowerShell, then run -Phase cleanup'
}

# =============================================================================================
# cleanup
# =============================================================================================
if ($Phase -eq 'cleanup') {
    $t = Read-BlockTranscript -Harness $Harness -Id 'R7-Z'
    Add-Log (@("===== transcript of BLOCK R7-Z ($($t.Path), exists $($t.Exists)) =====") + @($t.Text))
    $allOk = (Write-Check 'Transcript of BLOCK R7-Z present, no error record' ($t.Exists -and -not $t.HasError) ("{0}; exists {1}; error {2}" -f $t.Path, $t.Exists, $t.HasError)) -and $allOk
    $symRoot = Get-StateSymlinkRoot
    $check = @($uatRoot, $foreignRoot, $freshRoot)
    if ($symRoot) { $check += $symRoot }
    foreach ($p in $check) {
        $allOk = (Write-Check ("Removed: {0}" -f $p) ($null -eq (Get-UatAttributes $p)) $(if ($null -eq (Get-UatAttributes $p)) { 'absent' } else { 'still present' })) -and $allOk
    }
    $left = New-Object System.Collections.Generic.List[string]
    foreach ($p in @($residue)) { if ($null -ne (Get-UatAttributes $p)) { $left.Add($p) } }
    Get-ChildItem -LiteralPath $tempRoot -Directory -Force -Filter 'nono-r7-*' -ErrorAction SilentlyContinue | ForEach-Object { if (-not $left.Contains($_.FullName)) { $left.Add($_.FullName) } }
    if ($left.Count -eq 0) {
        Write-Host '%TEMP% residue left: none'
    } else {
        foreach ($p in $left) { Write-Host ("%TEMP% residue left: residue_path='{0}'" -f $p) }
    }
    $realAfter = Get-SinkSnapshot $realNono
    $cmp = Compare-SinkSnapshot $realBefore $realAfter $realNono
    $allOk = (Write-Check 'real_tree_untouched' ($cmp.Verdict -eq 'PASS') $cmp.Text) -and $allOk
}

if ($residue.Count -gt 0) {
    Write-Host ("Probe residue recorded (BLOCK R7-Z removes it after verify): {0}" -f ($residue -join ', '))
}
Write-Host ''
Write-Host ('Cargo rows run ({0}):' -f $script:CargoRuns.Count)
foreach ($cr in $script:CargoRuns) { Write-Host ("  {0}" -f $cr) }
Add-Log (@('----- cargo rows -----') + @($script:CargoRuns))
$written = Complete-ElevatedBlocks -Passed $allOk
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
