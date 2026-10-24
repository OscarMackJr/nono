# uat-126.1-r3-profile-controls.ps1 - round-3 profile controls (Phase 126.1, plan 44).
#
# Positive control: the operator's real profile still launches.
#   nono run --dry-run --profile C:\ProgramData\nono\profiles\liam.nono.json --purpose servicing -- cmd /c exit 0
#   must exit 0.
#
# Negative controls: three agent profiles that break the self-contained rule
# (plans 126.1-35 and 126.1-36) must each be REFUSED at parse time, with the
# phrase "self-contained" and the offending field path in the message, and with
# a unique sentinel (set as the user-key environment variable LIAM_USER_KEY for
# the whole run) absent from all output:
#   - agent-extends.nono.json       -> field `extends`
#   - agent-hook.nono.json          -> field `session_hooks.before`
#   - agent-env-template.nono.json  -> field `filesystem.read` (a $LIAM_USER_KEY template)
#
# The fixtures hold placeholder values only and are never modified by this script.
# Nothing under C:\ProgramData\nono is written.
#
# Invoke with -File (never `powershell -Command "<bare path>"`, which swallows the
# exit code):
#
#   powershell -NoProfile -File scripts/uat-126.1-r3-profile-controls.ps1
#
# Runs under Windows PowerShell 5.1 and PowerShell 7.
#
# Exit codes: 0 = every check PASS, 1 = a check FAILED or the harness could not
# run, 2 = refused because the shell is elevated.

$ErrorActionPreference = 'Stop'
# Native stderr must never be promoted to a terminating error.
$PSNativeCommandUseErrorActionPreference = $false

$LiamProfile = 'C:\ProgramData\nono\profiles\liam.nono.json'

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

Write-Host "Round-3 profile controls (phase 126.1, plan 44)"
Write-Host ("whoami:   {0}" -f (& whoami))
Write-Host ("Elevated: {0}" -f $isAdmin)

if ($isAdmin) {
    Write-Host "REFUSED: this shell is elevated (member of Administrators, elevated token)."
    Write-Host "Re-run from a standard, NON-elevated PowerShell window."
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
if (-not (Test-Path -LiteralPath $LiamProfile)) {
    Write-Host "FAIL: $LiamProfile does not exist (the positive control needs the operator's profile)."
    exit 1
}

Set-Location -LiteralPath $repoRoot
$head = (& git rev-parse --short HEAD 2>$null)
Write-Host ("Repo:     {0}" -f $repoRoot)
Write-Host ("HEAD:     {0}" -f $head)

$logPath = Join-Path $env:TEMP ("uat-126.1-r3-profile-controls-{0}.log" -f (Get-Date -Format 'yyyyMMdd-HHmmss'))
Write-Host ("Log:      {0}" -f $logPath)
Write-Host ""

$allOk = $true
$log = New-Object System.Collections.Generic.List[string]

# A unique sentinel of 32+ characters. It is the value of LIAM_USER_KEY for the
# whole run; it must never appear in any output of nono.
$sentinel = 'r3sentinel-' + ([guid]::NewGuid().ToString('N')) + ([guid]::NewGuid().ToString('N'))
if ($sentinel.Length -lt 32) {
    Write-Host "FAIL: sentinel too short."
    exit 1
}

$priorKey = $env:LIAM_USER_KEY
try {
    $env:LIAM_USER_KEY = $sentinel

    # -----------------------------------------------------------------------
    # 2. Build
    # -----------------------------------------------------------------------
    Write-Host "Running: cargo build -p nono-sandbox-cli --bin nono"
    $prevPref = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    $buildOutput = & cargo build -p nono-sandbox-cli --bin nono 2>&1 | ForEach-Object { if ($_ -is [System.Management.Automation.ErrorRecord]) { $_.Exception.Message } else { "$_" } }
    $buildExit = $LASTEXITCODE
    $ErrorActionPreference = $prevPref
    $log.Add('--- cargo build ---')
    $log.AddRange([string[]]@($buildOutput))
    $nono = Join-Path $repoRoot 'target\debug\nono.exe'
    $buildOk = ($buildExit -eq 0) -and (Test-Path -LiteralPath $nono)
    $allOk = (Write-Check 'Build' $buildOk ("cargo exit {0}, {1}" -f $buildExit, $nono)) -and $allOk

    if (-not $buildOk) {
        $log | Set-Content -LiteralPath $logPath -Encoding UTF8
        Write-Host ""
        Write-Host "RESULT: FAIL (build). Full output: $logPath"
        exit 1
    }

    function Invoke-Nono {
        param([string]$ProfilePath)
        $args2 = @('run', '--dry-run', '--profile', $ProfilePath, '--purpose', 'servicing', '--', 'cmd', '/c', 'exit', '0')
        $prev = $ErrorActionPreference
        $ErrorActionPreference = 'Continue'
        $out = & $nono @args2 2>&1 | ForEach-Object { if ($_ -is [System.Management.Automation.ErrorRecord]) { $_.Exception.Message } else { "$_" } }
        $code = $LASTEXITCODE
        $ErrorActionPreference = $prev
        return [pscustomobject]@{ Exit = $code; Text = ($out -join "`n"); Lines = @($out) }
    }

    # -----------------------------------------------------------------------
    # 3. Positive control: the operator's real profile
    # -----------------------------------------------------------------------
    Write-Host ""
    Write-Host "Positive control: nono run --dry-run --profile $LiamProfile --purpose servicing -- cmd /c exit 0"
    $liam = Invoke-Nono $LiamProfile
    $log.Add('--- liam dry run ---')
    $log.AddRange([string[]]$liam.Lines)
    Write-Host ("liam_dry_run_exit={0}" -f $liam.Exit)
    $liamAbsent = -not $liam.Text.Contains($sentinel)
    $allOk = (Write-Check 'Liam dry run exits 0' ($liam.Exit -eq 0) ("liam_dry_run_exit={0}" -f $liam.Exit)) -and $allOk
    $allOk = (Write-Check 'Liam dry run: sentinel absent from output' $liamAbsent ("sentinel_absent={0}" -f $liamAbsent.ToString().ToLower())) -and $allOk
    if ($liam.Exit -ne 0) {
        Write-Host "  Liam dry-run output (first 40 lines):"
        $liam.Lines | Select-Object -First 40 | ForEach-Object { Write-Host "    $_" }
    }

    # -----------------------------------------------------------------------
    # 4. Negative controls
    # -----------------------------------------------------------------------
    $fixtureDir = Join-Path $PSScriptRoot 'uat-126.1-r3-fixtures'
    $controls = @(
        @{ File = 'agent-extends.nono.json';       Label = 'extends';              Field = 'extends' },
        @{ File = 'agent-hook.nono.json';          Label = 'session_hooks.before'; Field = 'session_hooks.before' },
        @{ File = 'agent-env-template.nono.json';  Label = 'filesystem.read';      Field = 'filesystem.read' }
    )
    foreach ($c in $controls) {
        $path = Join-Path $fixtureDir $c.File
        Write-Host ""
        Write-Host ("Negative control {0}: nono run --dry-run --profile {1} --purpose servicing -- cmd /c exit 0" -f $c.Label, $path)
        if (-not (Test-Path -LiteralPath $path)) {
            $allOk = (Write-Check ("refused {0}" -f $c.Label) $false 'fixture file missing') -and $allOk
            continue
        }
        $r = Invoke-Nono $path
        $log.Add(('--- negative control {0} ---' -f $c.Label))
        $log.AddRange([string[]]$r.Lines)
        $refused = ($r.Exit -ne 0)
        $hasRule = $r.Text.Contains('self-contained')
        $hasField = $r.Text.Contains($c.Field)
        $absent = -not $r.Text.Contains($sentinel)
        $ok = $refused -and $hasRule -and $hasField -and $absent
        $detail = "exit={0} self-contained={1} field_named={2} sentinel_absent={3}" -f $r.Exit, $hasRule.ToString().ToLower(), $hasField.ToString().ToLower(), $absent.ToString().ToLower()
        $allOk = (Write-Check ("refused {0}" -f $c.Label) $ok $detail) -and $allOk
        if (-not $ok) {
            Write-Host "  output (first 20 lines):"
            $r.Lines | Select-Object -First 20 | ForEach-Object { Write-Host "    $_" }
        }
    }
}
finally {
    # Remove the sentinel; restore whatever the operator had.
    if ($null -eq $priorKey) {
        Remove-Item Env:\LIAM_USER_KEY -ErrorAction SilentlyContinue
    } else {
        $env:LIAM_USER_KEY = $priorKey
    }
}

$log | Set-Content -LiteralPath $logPath -Encoding UTF8
Write-Host ""
if ($allOk) {
    Write-Host "RESULT: PASS (all checks). Full output: $logPath"
    exit 0
}
Write-Host "RESULT: FAIL (see FAIL rows above). Full output: $logPath"
exit 1
