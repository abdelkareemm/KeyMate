#requires -Version 7
<#
.SYNOPSIS
  Static + LIVE test of the Rust per-user MSI (port of the 23 checks in test-installer.ps1, plus Rust-specific ones).

.DESCRIPTION
  Static: MSI tables (metadata, opt-in defaults, payload, shortcuts, uninstall action, CloseApplication).
  Live:   optional install of the legacy 0.2.0 MSI -> major upgrade to this MSI, payload/shortcut checks,
          KeyMate.exe --safe launch + watchdog, uninstall while KeyMate runs, leftovers + user-data preservation,
          start-with-Windows entry removed on uninstall.
  Per-user scope: no elevation; touches only %LOCALAPPDATA%\KeyMate\Application, the Start menu and HKCU.
  Refuses to run over a real KeyMate installation. Holds artifacts/.live-input.lock while live.
  If the MSI was built without KeyMate.exe (build-release-rust.ps1 -AllowMissingApp), app-dependent checks are SKIP.
#>
[CmdletBinding()]
param(
    [string]$Msi = 'dist/KeyMate-Setup-x64.msi',
    [string]$OldMsi = 'artifacts/legacy/KeyMate-Setup-x64-0.2.0.msi',
    [string]$ExpectedVersion = '',
    [string]$ExpectedMsiVersion = '',
    [string]$RecoveryExe = '',
    [switch]$NoUpgrade,
    [switch]$StaticOnly
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Set-Location -LiteralPath $root
if (-not $ExpectedVersion) {
    $versionMatch = Select-String -LiteralPath (Join-Path $root 'Cargo.toml') -Pattern '^version\s*=\s*"([^"]+)"' | Select-Object -First 1
    if (-not $versionMatch) { throw 'Workspace version is missing from Cargo.toml.' }
    $ExpectedVersion = $versionMatch.Matches[0].Groups[1].Value
}
if (-not $ExpectedMsiVersion) { $ExpectedMsiVersion = $ExpectedVersion }
New-Item -ItemType Directory -Force artifacts | Out-Null
$path = (Resolve-Path -LiteralPath $Msi).Path
if ($NoUpgrade -or -not $OldMsi -or -not (Test-Path $OldMsi)) { $OldMsi = '' }
$reportPath = 'artifacts/installer-test-report-rust.json'
$report = [ordered]@{ TimestampUtc = [DateTime]::UtcNow.ToString('o'); Package = $path; OldPackage = $OldMsi; Checks = [ordered]@{} }
$script:failures = 0; $script:passes = 0; $script:skips = 0
function Check([string]$name, [bool]$ok, $detail = $null) {
    $script:report.Checks[$name] = [ordered]@{ Result = $(if ($ok) { 'PASS' } else { 'FAIL' }); Detail = $detail }
    if ($ok) { $script:passes++ } else { $script:failures++ }
    Write-Output ('{0} {1}' -f $(if ($ok) { 'PASS' } else { 'FAIL' }), $name)
}
function Skip([string]$name, [string]$why) {
    $script:report.Checks[$name] = [ordered]@{ Result = 'SKIP'; Detail = $why }
    $script:skips++
    Write-Output "SKIP $name ($why)"
}

# ---------------- static MSI table checks ----------------
$installer = New-Object -ComObject WindowsInstaller.Installer
function Open-Db([string]$p) { [__ComObject].InvokeMember('OpenDatabase', 'InvokeMethod', $null, $installer, @($p, 0)) }
function Query($db, [string]$sql) {
    $T = [__ComObject]
    $view = $T.InvokeMember('OpenView', 'InvokeMethod', $null, $db, @($sql))
    [void]$T.InvokeMember('Execute', 'InvokeMethod', $null, $view, $null); $rows = [System.Collections.Generic.List[object]]::new()
    while ($null -ne ($record = $T.InvokeMember('Fetch', 'InvokeMethod', $null, $view, $null))) {
        $count = $T.InvokeMember('FieldCount', 'GetProperty', $null, $record, $null)
        $rows.Add(@(for ($i = 1; $i -le $count; $i++) { [string]$T.InvokeMember('StringData', 'GetProperty', $null, $record, @($i)) }))
    }
    [void]$T.InvokeMember('Close', 'InvokeMethod', $null, $view, $null); return , $rows.ToArray()
}
$database = Open-Db $path
$map = @{}; foreach ($row in (Query $database 'SELECT `Property`, `Value` FROM `Property`')) { $map[$row[0]] = $row[1] }
$files = Query $database 'SELECT `FileName`, `FileSize` FROM `File`'
$names = $files | ForEach-Object { ($_[0] -split '\|')[-1] }
$shortcuts = Query $database 'SELECT `Name`, `Target`, `Arguments` FROM `Shortcut`'
$actions = Query $database 'SELECT `Action`, `Condition` FROM `InstallExecuteSequence`'
$caRows = Query $database 'SELECT `Action`, `Target` FROM `CustomAction`'
$close = try { Query $database 'SELECT `Target` FROM `Wix4CloseApplication`' } catch { @() }
[void][Runtime.InteropServices.Marshal]::ReleaseComObject($database); $database = $null
$hasApp = $names -contains 'KeyMate.exe'
$report.ProductVersion = $map.ProductVersion
$report.PayloadFileCount = $files.Count
$report.HasApp = $hasApp

Check 'Static.ProductMetadata' ($map.ProductName -eq 'KeyMate' -and $map.ProductVersion -eq $ExpectedMsiVersion -and $map.ALLUSERS -ne '1' -and $map.UpgradeCode -eq '{DC7BF24D-F3EE-42EF-B529-750B9C985B5B}') @{ Version = $map.ProductVersion; ALLUSERS = $map.ALLUSERS; UpgradeCode = $map.UpgradeCode }
Check 'Static.OptInDefaults' ($map.STARTUP -eq '0' -and $map.DESKTOPSHORTCUT -eq '0')
# One program (KeyMate.exe) plus the hook support files Windows loads into other programs.
$required = 'KeyMate.exe', 'KeyMate.Hook64.dll', 'KeyMate.Hook32.dll', 'KeyMate.Hook32Host.exe'
$retired = 'KeyMate.Remote.exe', 'KeyMate.Relay.exe', 'KeyMate.Mcp.exe', 'KeyMate.Recovery.exe', 'KeyMate.AutomationHost.exe'
$missing = @($required | Where-Object { $names -notcontains $_ -and ($hasApp -or $_ -ne 'KeyMate.exe') })
Check 'Static.PayloadIncludesNativeHooks' ($missing.Count -eq 0) @{ Missing = $missing; AppIncluded = $hasApp }
$extraExes = @($names | Where-Object { $_ -like '*.exe' -and $_ -notin 'KeyMate.exe', 'KeyMate.Hook32Host.exe' })
Check 'Static.SingleProgram' ($extraExes.Count -eq 0 -and -not ($names | Where-Object { $_ -in $retired })) @{ OtherExecutables = $extraExes }
Check 'Static.ShortcutsStartKeyMateExe' (-not ($shortcuts | Where-Object { $_[1] -notmatch 'KeyMate\.exe' })) ($shortcuts | ForEach-Object { $_ -join ' ; ' })
Check 'Static.RestoreShortcut' ([bool]($shortcuts | Where-Object { ($_[0] -split '\|')[-1] -eq 'Restore normal input' -and $_[2] -eq '--recover' })) ($shortcuts | ForEach-Object { $_ -join ' ; ' })
$uninstallCa = $caRows | Where-Object { $_[0] -eq 'RestoreInputOnUninstall' }
Check 'Static.UninstallRecoveryAction' ([bool]($actions | Where-Object { $_[0] -eq 'RestoreInputOnUninstall' -and $_[1] -match 'REMOVE' }) -and $uninstallCa -and $uninstallCa[1] -eq '--uninstall') @{ Target = $(if ($uninstallCa) { $uninstallCa[1] }) }
Check 'Static.CloseApplication' ([bool]($close | Where-Object { $_[0] -eq 'KeyMate.exe' }) -and [bool]($close | Where-Object { $_[0] -eq 'KeyMate.App.exe' })) ($close | ForEach-Object { $_[0] })
if ($StaticOnly) {
    $report.Failures = $failures; $report.Passed = $passes; $report.Skipped = $skips
    $report | ConvertTo-Json -Depth 6 | Set-Content $reportPath
    exit $failures
}

# ---------------- live install / upgrade / uninstall ----------------
$dataRoot = Join-Path $env:LOCALAPPDATA 'KeyMate'
$appDir = Join-Path $dataRoot 'Application'
$appExe = Join-Path $appDir 'KeyMate.exe'
$menu = Join-Path ([Environment]::GetFolderPath('Programs')) 'KeyMate'
$runKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
$upgradeCode = $map.UpgradeCode
function Arp {
    $T = [__ComObject]
    $codes = $T.InvokeMember('RelatedProducts', 'GetProperty', $null, $installer, @($upgradeCode))
    @(foreach ($c in $codes) { [pscustomobject]@{ ProductCode = $c; DisplayVersion = $T.InvokeMember('ProductInfo', 'GetProperty', $null, $installer, @($c, 'VersionString')) } })
}
function Msiexec([string[]]$a) { (Start-Process msiexec.exe -ArgumentList $a -Wait -PassThru).ExitCode }
function FromAppDir([string[]]$procNames) { @(Get-Process $procNames -ErrorAction SilentlyContinue | Where-Object { try { $_.Path -like "$appDir*" } catch { $false } }) }
# Cursor state comes from a recovery build outside the install dir (the installed one is removed by uninstall).
if (-not $RecoveryExe) {
    foreach ($c in 'dist/portable/KeyMate.exe', 'artifacts/recovery-fixture-rust/KeyMate.Recovery.exe') { if (Test-Path $c) { $RecoveryExe = (Resolve-Path $c).Path; break } }
}
$probeDir = Join-Path $env:TEMP "keymate-installer-test-$PID"
New-Item -ItemType Directory -Force $probeDir | Out-Null
$probe = Join-Path $probeDir (Split-Path $RecoveryExe -Leaf)
Copy-Item $RecoveryExe $probe -Force
function Cursor { (& $probe --status --json | Out-String | ConvertFrom-Json).CursorState }

if ((Arp).Count -gt 0) { throw 'KeyMate is already installed for this user; refusing to run the live test over a real installation.' }
$lock = Join-Path $root 'artifacts/.live-input.lock'
try { [IO.File]::Open($lock, 'CreateNew', 'Write').Dispose() } catch { throw "Live-input lock held by another agent ($lock); retry later." }
Set-Content $lock "RELEASE test-installer-rust.ps1 pid=$PID $([DateTime]::UtcNow.ToString('o'))"

$configPath = Join-Path $dataRoot 'config.json'
$sentinel = Join-Path $dataRoot 'installer-test-user-data.txt'
New-Item -ItemType Directory -Force $dataRoot | Out-Null
Set-Content $sentinel "user data written before install $([DateTime]::UtcNow.ToString('o'))"
$configHashBefore = if (Test-Path $configPath) { (Get-FileHash $configPath).Hash } else { $null }
$runBefore = (Get-ItemProperty $runKey -Name KeyMate -ErrorAction SilentlyContinue).KeyMate
if ($runBefore) { throw "HKCU Run already has a KeyMate entry ($runBefore); refusing to touch it." }
$timings = [ordered]@{}
try {
    if ($OldMsi) {
        $code = Msiexec @('/i', "`"$((Resolve-Path $OldMsi).Path)`"", '/qn', '/l*v', "`"$root\artifacts\install-old-rust.log`"")
        $arp = Arp
        Check 'Live.InstallOldVersion' ($code -eq 0 -and $arp.Count -eq 1) @{ ExitCode = $code; Version = $arp.DisplayVersion }
        $report.OldVersion = $arp.DisplayVersion
    }
    $sw = [Diagnostics.Stopwatch]::StartNew()
    $code = Msiexec @('/i', "`"$path`"", '/qn', '/l*v', "`"$root\artifacts\install-rust.log`"")
    $timings.InstallMs = $sw.ElapsedMilliseconds
    $arp = Arp
    Check 'Live.Install' ($code -eq 0) @{ ExitCode = $code }
    Check $(if ($OldMsi) { 'Live.MajorUpgradeSingleEntry' } else { 'Live.SingleArpEntry' }) ($arp.Count -eq 1 -and $arp[0].DisplayVersion -eq $ExpectedMsiVersion) @{ Entries = $arp.Count; Version = ($arp | ForEach-Object DisplayVersion) }
    if ($OldMsi) {
        $legacyLeft = @(Get-ChildItem $appDir -File -ErrorAction SilentlyContinue | Where-Object { $_.Name -like 'KeyMate.App*' -or $_.Extension -eq '.dll' -and $_.Name -notlike 'KeyMate.Hook*' } | ForEach-Object Name)
        Check 'Live.UpgradeRemovedLegacyPayload' ($legacyLeft.Count -eq 0) @{ Leftovers = $legacyLeft | Select-Object -First 10 }
    }
    $expectFiles = @($required | Where-Object { $hasApp -or $_ -ne 'KeyMate.exe' })
    $present = $expectFiles | ForEach-Object { [ordered]@{ File = $_; Present = (Test-Path (Join-Path $appDir $_)) } }
    Check 'Live.FilesInstalled' (-not ($present | Where-Object { -not $_.Present })) $present
    $report.InstalledBytes = (Get-ChildItem $appDir -Recurse -File | Measure-Object Length -Sum).Sum
    $wsh = New-Object -ComObject WScript.Shell
    $lnk = @{}
    foreach ($n in 'KeyMate', 'Restore normal input') { $f = Join-Path $menu "$n.lnk"; if (Test-Path $f) { $s = $wsh.CreateShortcut($f); $lnk[$n] = "$($s.TargetPath) $($s.Arguments)".Trim() } }
    Check 'Live.StartMenuShortcuts' ((-not $hasApp -or $lnk['KeyMate'] -like '*\KeyMate.exe') -and $lnk['Restore normal input'] -like '*\KeyMate.exe --recover' -and -not (Test-Path (Join-Path $menu 'KeyMate Remote.lnk'))) $lnk
    Check 'Live.NoDesktopShortcutOrStartupByDefault' (-not (Test-Path (Join-Path ([Environment]::GetFolderPath('Desktop')) 'KeyMate.lnk')) -and -not (Get-ItemProperty $runKey -Name KeyMate -ErrorAction SilentlyContinue))
    $verExe = if ($hasApp) { $appExe } else { Join-Path $appDir 'KeyMate.Hook32Host.exe' }
    $ver = (Get-Item $verExe).VersionInfo.ProductVersion
    Check 'Live.BinaryVersion' ($ver -like "$ExpectedVersion*") @{ File = (Split-Path $verExe -Leaf); ProductVersion = $ver }

    if ($hasApp) {
        # launch --safe, verify window + watchdog, close
        $sw.Restart()
        $p = Start-Process $appExe -ArgumentList '--safe' -PassThru
        $window = $false; for ($i = 0; $i -lt 40 -and -not $window; $i++) { Start-Sleep -Milliseconds 250; $p.Refresh(); $window = $p.MainWindowHandle -ne 0 -or $p.HasExited }
        $timings.LaunchToWindowMs = $sw.ElapsedMilliseconds
        $alive = -not $p.HasExited
        $watch = @(); for ($i = 0; $i -lt 20 -and $watch.Count -eq 0; $i++) { $watch = @(FromAppDir 'KeyMate' | Where-Object { $_.CommandLine -match '--watch' }); if ($watch.Count -eq 0) { Start-Sleep -Milliseconds 250 } }
        Check 'Live.LaunchSafeMode' ($alive -and $p.MainWindowHandle -ne 0) @{ Alive = $alive; MainWindow = ($p.MainWindowHandle -ne 0); WatchdogProcesses = $watch.Count }
        Check 'Live.WatchdogSpawned' ($watch.Count -ge 1) @{ WatchdogProcesses = $watch.Count; CommandLine = @($watch | ForEach-Object { $_.CommandLine }) }
        [void]$p.CloseMainWindow()
        $closed = $p.WaitForExit(8000)
        if (-not $closed) { Stop-Process -Id $p.Id -Force; $p.WaitForExit(5000) | Out-Null }
        Start-Sleep -Seconds 1
        Check 'Live.AppClosed' ((Cursor) -eq 'normal') @{ ClosedByWindowClose = $closed; ExitCode = $p.ExitCode; CursorAfter = (Cursor) }

        # Simulate the app's own "Start with Windows" toggle so uninstall has to clean it up.
        Set-ItemProperty $runKey -Name KeyMate -Value "`"$appExe`" --safe"
        $p = Start-Process $appExe -ArgumentList '--safe' -PassThru
        Start-Sleep -Seconds 3
        $runningBefore = -not $p.HasExited
    }
    else {
        foreach ($n in 'Live.LaunchSafeMode', 'Live.WatchdogSpawned', 'Live.AppClosed') { Skip $n 'MSI built without KeyMate.exe' }
        Set-ItemProperty $runKey -Name KeyMate -Value "`"$appExe`" --safe"
        $p = $null; $runningBefore = $false
    }

    # uninstall while KeyMate is running: installer must stop it and restore input
    $sw.Restart()
    $code = Msiexec @('/x', "`"$path`"", '/qn', '/l*v', "`"$root\artifacts\uninstall-rust.log`"")
    $timings.UninstallMs = $sw.ElapsedMilliseconds
    Start-Sleep -Seconds 1
    $ulog = Get-Content "$root\artifacts\uninstall-rust.log" -Raw -Encoding Unicode -ErrorAction SilentlyContinue
    Check 'Live.Uninstall' ($code -eq 0 -and (Arp).Count -eq 0) @{ ExitCode = $code; RebootRequired = ($code -eq 3010) }
    if ($hasApp) {
        Check 'Live.UninstallStoppedRunningApp' ($runningBefore -and $p.HasExited -and (FromAppDir 'KeyMate').Count -eq 0) @{ RunningBeforeUninstall = $runningBefore; StoppedAfter = $p.HasExited }
    }
    else { Skip 'Live.UninstallStoppedRunningApp' 'MSI built without KeyMate.exe' }
    $cursorAfter = Cursor
    Check 'Live.UninstallRanRecovery' ($ulog -match 'Doing action: RestoreInputOnUninstall' -and $cursorAfter -eq 'normal') @{ CursorAfter = $cursorAfter }
    $leftovers = @(if (Test-Path $appDir) { Get-ChildItem $appDir -Recurse -Force | ForEach-Object FullName })
    Check 'Live.PayloadRemoved' (-not (Test-Path $appDir)) @{ Leftovers = $leftovers | Select-Object -First 10 }
    Check 'Live.ShortcutsRemoved' (-not (Test-Path $menu))
    Check 'Live.InstallerRegistryRemoved' (-not (Test-Path HKCU:\Software\KeyMate\Installer))
    $runAfter = (Get-ItemProperty $runKey -Name KeyMate -ErrorAction SilentlyContinue).KeyMate
    Check 'Live.UninstallRemovedStartupEntry' (-not $runAfter) @{ RunValueAfter = $runAfter }
    $markers = @(Get-ChildItem $dataRoot -File -ErrorAction SilentlyContinue | Where-Object { $_.Name -eq 'cursor-hidden.marker' -or $_.Name -like 'heartbeat-*.txt' } | ForEach-Object Name)
    $configHashAfter = if (Test-Path $configPath) { (Get-FileHash $configPath).Hash } else { $null }
    Check 'Live.UserDataPreserved' ((Test-Path $sentinel) -and ($null -eq $configHashBefore -or (Test-Path $configPath)) -and $markers.Count -eq 0) @{ SentinelPreserved = (Test-Path $sentinel); ConfigExistedBefore = [bool]$configHashBefore; ConfigPresentAfter = (Test-Path $configPath); ConfigUnchangedByUninstall = ($configHashBefore -eq $configHashAfter -or -not $configHashBefore); MarkersLeft = $markers }
}
finally {
    FromAppDir 'KeyMate', 'KeyMate.App', 'KeyMate.Hook32Host' | Stop-Process -Force -ErrorAction SilentlyContinue
    foreach ($leftover in (Arp)) { Msiexec @('/x', $leftover.ProductCode, '/qn') | Out-Null }
    $run = (Get-ItemProperty $runKey -Name KeyMate -ErrorAction SilentlyContinue).KeyMate
    if ($run -and $run -like "*$appDir*") { Remove-ItemProperty $runKey -Name KeyMate -ErrorAction SilentlyContinue }
    if (Test-Path $sentinel) { Remove-Item $sentinel }
    if (Test-Path $probe) { & $probe --restore-input | Out-Null }
    Remove-Item $probeDir -Recurse -Force -ErrorAction SilentlyContinue
    Remove-Item $lock -Force -ErrorAction SilentlyContinue
}
$report.Timings = $timings
$report.Failures = $failures; $report.Passed = $passes; $report.Skipped = $skips
$report | ConvertTo-Json -Depth 6 | Set-Content $reportPath
Write-Output "Passed: $passes  Failed: $failures  Skipped: $skips  (report: $reportPath)"
if ($failures -gt 0) { exit 1 }
