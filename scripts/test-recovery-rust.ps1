#requires -Version 7
<#
.SYNOPSIS
  Live recovery test for the Rust KeyMate.Recovery.exe (port of the 12 checks in test-recovery.ps1).
.DESCRIPTION
  Builds keymate-recovery (release) plus its crash fixture, stages them as
  artifacts/recovery-fixture-rust/{KeyMate.Recovery.exe,KeyMate.exe}, then crashes the fixture while it has the
  system cursors hidden and RShift held, and checks the watchdog / manual recovery restore everything.
  Holds artifacts/.live-input.lock while it touches real input. Report: artifacts/recovery-test-report-rust.json.
#>
param(
    [string]$TargetDir = $(if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { 'target/release-agent' }),
    [switch]$SkipBuild
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root
if (-not [IO.Path]::IsPathRooted($TargetDir)) { $TargetDir = Join-Path $root $TargetDir }
$artifacts = Join-Path $root 'artifacts'
New-Item -ItemType Directory -Force $artifacts | Out-Null

if (-not $SkipBuild) {
    $env:CARGO_TARGET_DIR = $TargetDir
    cargo build --release -p keymate-recovery --bins --examples
    if ($LASTEXITCODE) { throw "cargo build failed ($LASTEXITCODE)" }
}
$fixtureDir = Join-Path $artifacts 'recovery-fixture-rust'
New-Item -ItemType Directory -Force $fixtureDir | Out-Null
Copy-Item (Join-Path $TargetDir 'release/keymate-recovery.exe') (Join-Path $fixtureDir 'KeyMate.Recovery.exe') -Force
Copy-Item (Join-Path $TargetDir 'release/examples/recovery_fixture.exe') (Join-Path $fixtureDir 'KeyMate.exe') -Force
$recovery = Join-Path $fixtureDir 'KeyMate.Recovery.exe'
$fixture = Join-Path $fixtureDir 'KeyMate.exe'
$dataRoot = Join-Path $env:LOCALAPPDATA 'KeyMate'
$marker = Join-Path $dataRoot 'cursor-hidden.marker'
$log = Join-Path $dataRoot 'logs/recovery.log'
New-Item -ItemType Directory -Force $dataRoot | Out-Null

$tests = [ordered]@{}
$failures = 0
$timings = [ordered]@{}
function Record([string]$name, [bool]$ok, [string]$detail) {
    $script:tests[$name] = [ordered]@{ Result = $(if ($ok) { 'PASS' } else { 'FAIL' }); Detail = $detail }
    if (-not $ok) { $script:failures++ }
    Write-Host ("{0} {1} - {2}" -f $(if ($ok) { 'PASS' } else { 'FAIL' }), $name, $detail)
}
function Status { (& $recovery --status --json | Out-String | ConvertFrom-Json) }
function WaitHidden { for ($i = 0; $i -lt 40; $i++) { if ((Status).CursorState -eq 'hidden') { return $true }; Start-Sleep -Milliseconds 250 }; $false }
function LogLines { if (Test-Path $log) { @(Get-Content $log) } else { @() } }
function StartWatch([string[]]$a) {
    $psi = [Diagnostics.ProcessStartInfo]::new($recovery)
    foreach ($x in $a) { $psi.ArgumentList.Add($x) }
    $psi.UseShellExecute = $false; $psi.CreateNoWindow = $true; $psi.RedirectStandardOutput = $true
    [Diagnostics.Process]::Start($psi)
}
function StartTicks($p) { $p.StartTime.ToUniversalTime().Ticks }

$lock = Join-Path $artifacts '.live-input.lock'
$deadline = (Get-Date).AddMinutes(10)
while ($true) {
    try { [IO.File]::Open($lock, 'CreateNew', 'Write').Dispose(); Set-Content $lock "RELEASE test-recovery-rust pid=$PID $(Get-Date -Format o)"; break }
    catch { if ((Get-Date) -gt $deadline) { throw "live-input lock busy: $(Get-Content $lock -ErrorAction SilentlyContinue)" }; Start-Sleep 2 }
}

$spawned = [Collections.Generic.List[Diagnostics.Process]]::new()
$decoyDir = Join-Path $env:TEMP 'keymate-recovery-decoy-rust'
try {
    $selfTest = & $recovery --self-test | Out-String
    Record 'SelfTest' ($LASTEXITCODE -eq 0 -and $selfTest -match 'PASS recovery self-test') $selfTest.Trim()

    $base = Status
    Record 'BaselineCursorNormal' ($base.CursorState -eq 'normal' -and -not $base.CursorMarker) "cursor=$($base.CursorState) marker=$($base.CursorMarker)"
    $otherKeyMate = @(Get-Process KeyMate, KeyMate.App -ErrorAction SilentlyContinue | Where-Object { $_.Path -ne $fixture }).Count -gt 0

    # A: crash with hidden cursor + held RShift + stray Hook32Host; watchdog must restore all three.
    New-Item -ItemType Directory -Force $decoyDir | Out-Null
    $decoyExe = Join-Path $decoyDir 'KeyMate.Hook32Host.exe'
    Copy-Item "$env:SystemRoot\System32\PING.EXE" $decoyExe -Force
    $decoy = Start-Process $decoyExe -ArgumentList '-n', '120', '127.0.0.1' -WindowStyle Hidden -PassThru; $spawned.Add($decoy)
    $fx = Start-Process $fixture -ArgumentList '--hide-cursor', '--hold-shift' -PassThru; $spawned.Add($fx)
    $hidden = WaitHidden
    Record 'A.FixtureHidCursor' ($hidden -and (Test-Path $marker)) "hidden=$hidden marker=$(Test-Path $marker)"
    $before = (LogLines).Count
    $w = StartWatch @('--watch', "$($fx.Id)"); $spawned.Add($w)
    Start-Sleep -Milliseconds 800
    $sw = [Diagnostics.Stopwatch]::StartNew()
    Stop-Process -Id $fx.Id -Force
    $exited = $w.WaitForExit(20000)
    $killToExit = $sw.Elapsed.TotalMilliseconds
    $s = Status
    Record 'A.WatchdogRestoredCursor' ($exited -and $s.CursorState -eq 'normal' -and -not $s.CursorMarker) "watchExited=$exited cursor=$($s.CursorState) marker=$($s.CursorMarker) killToWatchExitMs=$([math]::Round($killToExit))"
    $newLog = @(LogLines | Select-Object -Skip $before)
    $restoredMs = ($newLog | Select-String 'detect_to_restored_ms=([\d.]+)' | Select-Object -Last 1).Matches.Groups[1].Value
    $timings['WatchdogKillToExitMs'] = [math]::Round($killToExit, 1)
    $timings['WatchdogDetectToRestoredMs'] = [double]$restoredMs
    Record 'A.WatchdogReleasedShift' (($s.InputsDown -notcontains 'RShift') -and (($newLog -join "`n") -match 'RShift')) "inputsDown=[$($s.InputsDown -join ',')] logMentionsRShift=$(($newLog -join "`n") -match 'RShift')"
    $decoy.Refresh()
    if ($otherKeyMate) { Record 'A.WatchdogKilledHook32Host' $true 'SKIPPED: another KeyMate is running, so the watchdog correctly leaves Hook32Host alone' }
    else { Record 'A.WatchdogKilledHook32Host' $decoy.HasExited "decoyExited=$($decoy.HasExited)" }

    # B: heartbeat + start-ticks identity; crash leaves heartbeat → recovery and heartbeat removed.
    $fx = Start-Process $fixture -ArgumentList '--hide-cursor' -PassThru; $spawned.Add($fx)
    $null = WaitHidden
    $hb = Join-Path $dataRoot "heartbeat-$($fx.Id).txt"; Set-Content $hb 'hb'
    $w = StartWatch @('--watch', "$($fx.Id)", $hb, "$(StartTicks $fx)"); $spawned.Add($w)
    Start-Sleep -Milliseconds 800
    $early = $w.HasExited
    Stop-Process -Id $fx.Id -Force
    $exited = $w.WaitForExit(20000); $s = Status
    Record 'B.HeartbeatWatchRestored' (-not $early -and $exited -and $s.CursorState -eq 'normal' -and -not $s.CursorMarker -and -not (Test-Path $hb)) "earlyExit=$early exited=$exited cursor=$($s.CursorState) marker=$($s.CursorMarker) heartbeatLeft=$(Test-Path $hb)"

    # C: wrong start ticks → refuse, leave the process alone.
    $fx = Start-Process $fixture -PassThru; $spawned.Add($fx); Start-Sleep -Milliseconds 300
    $hb = Join-Path $dataRoot "heartbeat-$($fx.Id).txt"; Set-Content $hb 'hb'
    $w = StartWatch @('--watch', "$($fx.Id)", $hb, "$((StartTicks $fx) + 10000000)"); $spawned.Add($w)
    $exited = $w.WaitForExit(10000); $fx.Refresh()
    Record 'C.StartTimeMismatchRejected' ($exited -and $w.ExitCode -eq 1 -and -not $fx.HasExited) "exited=$exited code=$($w.ExitCode) fixtureAlive=$(-not $fx.HasExited)"

    # D: stale heartbeat → watchdog stops the hung app and recovers.
    (Get-Item $hb).LastWriteTime = (Get-Date).AddSeconds(-30)
    $w = StartWatch @('--watch', "$($fx.Id)", $hb, "$(StartTicks $fx)"); $spawned.Add($w)
    $exited = $w.WaitForExit(15000); $fxExited = $fx.WaitForExit(5000)
    Record 'D.StaleHeartbeatStopped' ($exited -and $w.ExitCode -eq 0 -and $fxExited -and -not (Test-Path $hb)) "exited=$exited code=$($w.ExitCode) fixtureExited=$fxExited heartbeatLeft=$(Test-Path $hb)"

    # E: clean exit → no recovery pass, nothing logged.
    $before = (LogLines).Count
    $fx = Start-Process $fixture -ArgumentList '--clean' -PassThru; $spawned.Add($fx)
    $w = StartWatch @('--watch', "$($fx.Id)"); $spawned.Add($w)
    $exited = $w.WaitForExit(15000); $s = Status; $after = (LogLines).Count
    Record 'E.CleanExitNoRecovery' ($exited -and $w.ExitCode -eq 0 -and $after -eq $before -and $s.CursorState -eq 'normal') "exited=$exited code=$($w.ExitCode) newLogLines=$($after - $before) cursor=$($s.CursorState)"

    # F: crash with no watchdog → manual --recover restores.
    $fx = Start-Process $fixture -ArgumentList '--hide-cursor' -PassThru; $spawned.Add($fx)
    $null = WaitHidden
    Stop-Process -Id $fx.Id -Force; Start-Sleep -Milliseconds 300
    $mid = Status
    $sw = [Diagnostics.Stopwatch]::StartNew()
    $r = & $recovery --recover --keep-app --json | Out-String | ConvertFrom-Json
    $code = $LASTEXITCODE
    $timings['ManualRecoverMs'] = [math]::Round($sw.Elapsed.TotalMilliseconds, 1)
    Record 'F.ManualRecoverAfterCrash' ($mid.CursorState -eq 'hidden' -and $r.CursorMarkerExisted -and $r.CursorStateAfter -eq 'normal' -and $code -eq 0 -and -not (Test-Path $marker)) "before=$($mid.CursorState) markerExisted=$($r.CursorMarkerExisted) after=$($r.CursorStateAfter) code=$code"

    $sw = [Diagnostics.Stopwatch]::StartNew(); $null = & $recovery --status --json; $timings['StatusMs'] = [math]::Round($sw.Elapsed.TotalMilliseconds, 1)
    $sw = [Diagnostics.Stopwatch]::StartNew(); $null = & $recovery --restore-input --json; $timings['RestoreInputMs'] = [math]::Round($sw.Elapsed.TotalMilliseconds, 1)
    $s = Status
    Record 'FinalStateNormal' ($s.CursorState -eq 'normal' -and -not $s.CursorMarker -and @($s.InputsDown).Count -eq 0) "cursor=$($s.CursorState) marker=$($s.CursorMarker) down=[$($s.InputsDown -join ',')]"
}
finally {
    foreach ($p in $spawned) { try { if (-not $p.HasExited) { $p.Kill() } } catch {} }
    & $recovery --restore-input | Out-Null
    Remove-Item -Recurse -Force $decoyDir -ErrorAction SilentlyContinue
    Get-ChildItem $dataRoot -Filter 'heartbeat-*.txt' -ErrorAction SilentlyContinue | ForEach-Object {
        $id = 0; if ([int]::TryParse(($_.BaseName -replace '^heartbeat-', ''), [ref]$id) -and -not (Get-Process -Id $id -ErrorAction SilentlyContinue)) { Remove-Item $_.FullName -Force }
    }
    Remove-Item $lock -Force -ErrorAction SilentlyContinue
}

$report = [ordered]@{ Tool = 'KeyMate.Recovery (Rust)'; Date = (Get-Date -Format o); Tests = $tests; Timings = $timings; Failures = $failures; Total = $tests.Count }
$report | ConvertTo-Json -Depth 5 | Set-Content (Join-Path $artifacts 'recovery-test-report-rust.json')
Write-Host "$($tests.Count - $failures)/$($tests.Count) recovery checks passed"
exit $failures
