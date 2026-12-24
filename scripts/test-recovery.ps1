# Real recovery/watchdog test. Hides the real system cursors with KeyMate's SystemCursors.Hide() inside a
# stand-in KeyMate.App process, kills it, and verifies KeyMate.Recovery restores the session.
# Leaves the machine in a normal state in every path (finally block restores cursors and releases Shift).
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Set-Location -LiteralPath $root
$fixture = Join-Path $root 'artifacts/recovery-fixture'
if (Test-Path $fixture) { Remove-Item -Recurse -Force $fixture }
New-Item -ItemType Directory -Force $fixture | Out-Null
dotnet build tests/KeyMate.RecoveryFixture -c Release -o $fixture | Out-Null
if ($LASTEXITCODE -ne 0) { throw 'Fixture build failed' }
dotnet build src/KeyMate.Recovery -c Release -o $fixture | Out-Null
if ($LASTEXITCODE -ne 0) { throw 'Recovery build failed' }
$recovery = Join-Path $fixture 'KeyMate.Recovery.exe'
$app = Join-Path $fixture 'KeyMate.App.exe'
$dataRoot = Join-Path ([Environment]::GetFolderPath('LocalApplicationData')) 'KeyMate'
$marker = Join-Path $dataRoot 'cursor-hidden.marker'
$log = Join-Path $dataRoot 'recovery.log'
New-Item -ItemType Directory -Force $dataRoot | Out-Null
$results = [ordered]@{ TimestampUtc = [DateTime]::UtcNow.ToString('o'); Machine = 'developer workstation (live session)'; Tests = [ordered]@{} }
$failures = 0
function Status { (& $recovery --status --json | Out-String | ConvertFrom-Json) }
function Record([string]$name, [bool]$ok, $detail) {
    $script:results.Tests[$name] = [ordered]@{ Result = $(if ($ok) { 'PASS' } else { 'FAIL' }); Detail = $detail }
    if (-not $ok) { $script:failures++ }
    Write-Output ("{0} {1}" -f $(if ($ok) { 'PASS' } else { 'FAIL' }), $name)
}
function WaitHidden { for ($i = 0; $i -lt 40; $i++) { if ((Status).CursorState -eq 'hidden') { return $true }; Start-Sleep -Milliseconds 250 }; return $false }
function LogLines { if (Test-Path $log) { @(Get-Content $log) } else { @() } }
function StartWatch([string[]]$watchArgs) { Start-Process -FilePath $recovery -ArgumentList $watchArgs -WindowStyle Hidden -PassThru }
$decoyDir = Join-Path $env:TEMP 'keymate-recovery-decoy'
$spawned = @()
try {
    & $recovery --self-test
    Record 'SelfTest' ($LASTEXITCODE -eq 0) 'heartbeat confinement, sandbox defaults, cursor probe, INPUT layout'
    $baseline = Status
    Record 'BaselineCursorNormal' ($baseline.CursorState -eq 'normal') $baseline
    $otherKeyMate = [int]$baseline.KeyMateAppProcesses -gt 0

    # --- A. crash with hidden cursors + stuck Shift + stray Hook32Host, simple watch form -----------------
    New-Item -ItemType Directory -Force $decoyDir | Out-Null
    Copy-Item "$env:WINDIR\System32\PING.EXE" (Join-Path $decoyDir 'KeyMate.Hook32Host.exe') -Force
    $decoy = Start-Process -FilePath (Join-Path $decoyDir 'KeyMate.Hook32Host.exe') -ArgumentList '-n','120','127.0.0.1' -WindowStyle Hidden -PassThru
    $spawned += $decoy
    $p = Start-Process -FilePath $app -ArgumentList '--hide-cursor','--hold-shift' -PassThru; $spawned += $p
    $hidden = WaitHidden
    $mid = Status
    Record 'A.FixtureHidCursor' ($hidden -and (Test-Path $marker)) @{ CursorState = $mid.CursorState; Marker = (Test-Path $marker); InputsDown = $mid.InputsDown }
    $w = StartWatch @('--watch', "$($p.Id)"); $spawned += $w
    Start-Sleep -Milliseconds 800
    $before = (LogLines).Count
    Stop-Process -Id $p.Id -Force   # simulated crash: TerminateProcess, no cleanup code runs
    $wOk = $w.WaitForExit(20000)
    $after = Status
    $decoy.Refresh()
    $newLog = (LogLines) | Select-Object -Skip $before
    $detail = [ordered]@{ WatchdogExited = $wOk; WatchdogExitCode = $(if ($wOk) { $w.ExitCode }); CursorAfter = $after.CursorState; MarkerAfter = (Test-Path $marker); InputsDownAfter = $after.InputsDown; DecoyHook32HostExited = $decoy.HasExited; OtherKeyMateRunning = $otherKeyMate; RecoveryLog = $newLog }
    Record 'A.WatchdogRestoredCursor' ($wOk -and $after.CursorState -eq 'normal' -and -not (Test-Path $marker)) $detail
    Record 'A.WatchdogReleasedShift' (-not ($after.InputsDown -contains 'RShift') -and (($newLog -join ' ') -match 'RShift')) $detail
    if ($otherKeyMate) { Record 'A.WatchdogKilledHook32Host' $true 'SKIPPED by design: another KeyMate.App is running in this session, so Hook32Host processes are left alone' }
    else { Record 'A.WatchdogKilledHook32Host' $decoy.HasExited $detail }

    # --- B. crash with heartbeat form (the contract KeyMate.App uses) -----------------------------------
    $p = Start-Process -FilePath $app -ArgumentList '--hide-cursor' -PassThru; $spawned += $p
    $hb = Join-Path $dataRoot "heartbeat-$($p.Id).txt"
    Set-Content -LiteralPath $hb -Value ([DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds())
    $hidden = WaitHidden
    $w = StartWatch @('--watch', "$($p.Id)", "`"$hb`"", "$($p.StartTime.ToUniversalTime().Ticks)"); $spawned += $w
    Start-Sleep -Milliseconds 800
    $earlyExit = $w.HasExited
    Stop-Process -Id $p.Id -Force
    $wOk = $w.WaitForExit(20000)
    $after = Status
    Record 'B.HeartbeatWatchRestored' ($hidden -and -not $earlyExit -and $wOk -and $after.CursorState -eq 'normal' -and -not (Test-Path $marker) -and -not (Test-Path $hb)) @{ HiddenBeforeKill = $hidden; WatchdogRejectedEarly = $earlyExit; CursorAfter = $after.CursorState; HeartbeatRemoved = -not (Test-Path $hb) }

    # --- C. identity mismatch is rejected without touching the process ---------------------------------
    $p = Start-Process -FilePath $app -PassThru; $spawned += $p
    $hb = Join-Path $dataRoot "heartbeat-$($p.Id).txt"; Set-Content -LiteralPath $hb -Value 'x'
    & $recovery --watch $p.Id $hb ($p.StartTime.ToUniversalTime().Ticks + 1) 2>$null
    $code = $LASTEXITCODE
    Record 'C.StartTimeMismatchRejected' ($code -eq 1 -and -not $p.HasExited) @{ ExitCode = $code; FixtureStillRunning = -not $p.HasExited }
    # --- D. stale heartbeat (hung app) is stopped and recovered ----------------------------------------
    (Get-Item -LiteralPath $hb).LastWriteTimeUtc = [DateTime]::UtcNow.AddSeconds(-30)
    & $recovery --watch $p.Id $hb ($p.StartTime.ToUniversalTime().Ticks)
    $code = $LASTEXITCODE
    Record 'D.StaleHeartbeatStopped' ($code -eq 0 -and $p.WaitForExit(5000) -and -not (Test-Path $hb)) @{ ExitCode = $code; HeartbeatRemoved = -not (Test-Path $hb) }

    # --- E. clean exit: watchdog performs no recovery -------------------------------------------------
    $p = Start-Process -FilePath $app -ArgumentList '--clean' -PassThru; $spawned += $p
    $hidden = WaitHidden
    $before = (LogLines).Count
    $w = StartWatch @('--watch', "$($p.Id)"); $spawned += $w
    $wOk = $w.WaitForExit(20000)
    $after = Status
    $newLog = @((LogLines) | Select-Object -Skip $before)
    Record 'E.CleanExitNoRecovery' ($wOk -and $w.ExitCode -eq 0 -and $newLog.Count -eq 0 -and $after.CursorState -eq 'normal') @{ HiddenDuringRun = $hidden; RecoveryEntries = $newLog.Count; CursorAfter = $after.CursorState }

    # --- F. crash with no watchdog, then manual "Restore normal input" (--recover --keep-app) ----------
    $p = Start-Process -FilePath $app -ArgumentList '--hide-cursor' -PassThru; $spawned += $p
    $hidden = WaitHidden
    Stop-Process -Id $p.Id -Force; $p.WaitForExit(5000) | Out-Null
    $stuck = Status
    $json = & $recovery --recover --keep-app --json | Out-String | ConvertFrom-Json
    $code = $LASTEXITCODE
    Record 'F.ManualRecoverAfterCrash' ($hidden -and $stuck.CursorState -eq 'hidden' -and $json.CursorMarkerExisted -and $json.CursorStateAfter -eq 'normal' -and $code -eq 0 -and -not (Test-Path $marker)) @{ CursorAfterCrash = $stuck.CursorState; Report = $json }
}
finally {
    foreach ($s in $spawned) { try { if (-not $s.HasExited) { Stop-Process -Id $s.Id -Force } } catch {} }
    & $recovery --restore-input | Out-Null   # never leave cursors hidden or Shift held
    if (Test-Path $decoyDir) { Remove-Item -Recurse -Force $decoyDir -ErrorAction SilentlyContinue }
    Get-ChildItem $dataRoot -Filter 'heartbeat-*.txt' -ErrorAction SilentlyContinue | Where-Object { -not (Get-Process -Id ($_.BaseName -replace 'heartbeat-','') -ErrorAction SilentlyContinue) } | Remove-Item -ErrorAction SilentlyContinue
}
$final = Status
Record 'FinalStateNormal' ($final.CursorState -eq 'normal' -and -not $final.CursorMarker -and -not ($final.InputsDown -contains 'RShift')) $final
$results.Failures = $failures
$results | ConvertTo-Json -Depth 6 | Set-Content artifacts/recovery-test-report.json
Write-Output "Failures: $failures (report: artifacts/recovery-test-report.json)"
if ($failures -gt 0) { exit 1 }
