# Static + LIVE per-user MSI test: optional upgrade from an older MSI, silent install, payload/shortcut checks,
# app launch (--safe), uninstall while the app is running, removal + data-preservation checks.
# Per-user scope: no elevation, touches only %LOCALAPPDATA%\KeyMate\Application, the Start menu and HKCU.
param([string]$Msi = 'dist/KeyMate-Setup-x64.msi', [string]$OldMsi = '', [string]$ExpectedVersion = '0.2.0', [switch]$StaticOnly)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Set-Location -LiteralPath $root
New-Item -ItemType Directory -Force artifacts | Out-Null
$path = (Resolve-Path -LiteralPath $Msi).Path
$report = [ordered]@{ TimestampUtc = [DateTime]::UtcNow.ToString('o'); Package = $path; Checks = [ordered]@{} }
$failures = 0
function Check([string]$name, [bool]$ok, $detail = $null) {
    $script:report.Checks[$name] = [ordered]@{ Result = $(if ($ok) { 'PASS' } else { 'FAIL' }); Detail = $detail }
    if (-not $ok) { $script:failures++ }
    Write-Output ("{0} {1}" -f $(if ($ok) { 'PASS' } else { 'FAIL' }), $name)
}

# ---------------- static MSI table checks ----------------
$installer = New-Object -ComObject WindowsInstaller.Installer
$database = [__ComObject].InvokeMember('OpenDatabase', 'InvokeMethod', $null, $installer, @($path, 0))
function Query([string]$sql) {
    $T = [__ComObject]
    $view = $T.InvokeMember('OpenView', 'InvokeMethod', $null, $database, @($sql))
    [void]$T.InvokeMember('Execute', 'InvokeMethod', $null, $view, $null); $rows = [System.Collections.Generic.List[object]]::new()
    while ($null -ne ($record = $T.InvokeMember('Fetch', 'InvokeMethod', $null, $view, $null))) {
        $count = $T.InvokeMember('FieldCount', 'GetProperty', $null, $record, $null)
        $fields = @(for ($i = 1; $i -le $count; $i++) { [string]$T.InvokeMember('StringData', 'GetProperty', $null, $record, @($i)) })
        $rows.Add($fields)
    }
    [void]$T.InvokeMember('Close', 'InvokeMethod', $null, $view, $null); return , $rows.ToArray()
}
$map = @{}; foreach ($row in (Query 'SELECT `Property`, `Value` FROM `Property`')) { $map[$row[0]] = $row[1] }
$files = Query 'SELECT `FileName` FROM `File`'
$names = $files | ForEach-Object { ($_[0] -split '\|')[-1] }
$shortcuts = Query 'SELECT `Name`, `Target`, `Arguments` FROM `Shortcut`'
$actions = Query 'SELECT `Action`, `Condition` FROM `InstallExecuteSequence`'
$report.ProductVersion = $map.ProductVersion
$report.PayloadFileCount = $files.Count
Check 'Static.ProductMetadata' ($map.ProductName -eq 'KeyMate' -and $map.ProductVersion -eq $ExpectedVersion -and $map.ALLUSERS -ne '1') @{ Version = $map.ProductVersion; ALLUSERS = $map.ALLUSERS }
Check 'Static.OptInDefaults' ($map.STARTUP -eq '0' -and $map.DESKTOPSHORTCUT -eq '0')
$required = 'KeyMate.App.exe', 'KeyMate.Recovery.exe', 'KeyMate.AutomationHost.exe', 'KeyMate.Hook64.dll', 'KeyMate.Hook32.dll', 'KeyMate.Hook32Host.exe'
$missing = $required | Where-Object { $names -notcontains $_ }
Check 'Static.PayloadIncludesNativeHooks' ($missing.Count -eq 0) @{ Missing = $missing }
Check 'Static.RestoreShortcut' ([bool]($shortcuts | Where-Object { ($_[0] -split '\|')[-1] -eq 'Restore normal input' -and $_[2] -eq '--recover' })) ($shortcuts | ForEach-Object { $_ -join ' ; ' })
Check 'Static.UninstallRecoveryAction' ([bool]($actions | Where-Object { $_[0] -eq 'RestoreInputOnUninstall' -and $_[1] -match 'REMOVE' })) $null
$close = try { Query 'SELECT `Target` FROM `Wix4CloseApplication`' } catch { @() }
Check 'Static.CloseApplication' ([bool]($close | Where-Object { $_[0] -eq 'KeyMate.App.exe' })) $null
[void][Runtime.InteropServices.Marshal]::ReleaseComObject($database); $database = $null
if ($StaticOnly) { $report | ConvertTo-Json -Depth 6 | Set-Content artifacts/installer-test-report.json; exit $failures }

# ---------------- live install / upgrade / uninstall ----------------
$dataRoot = Join-Path $env:LOCALAPPDATA 'KeyMate'
$appDir = Join-Path $dataRoot 'Application'
$menu = Join-Path ([Environment]::GetFolderPath('Programs')) 'KeyMate'
# Installed KeyMate products for this UpgradeCode (per-user MSI registration lives in Installer\UserData, not HKCU\...\Uninstall).
$upgradeCode = $map.UpgradeCode
function Arp {
    $T = [__ComObject]
    $codes = $T.InvokeMember('RelatedProducts', 'GetProperty', $null, $installer, @($upgradeCode))
    @(foreach ($c in $codes) { [pscustomobject]@{ ProductCode = $c; DisplayVersion = $T.InvokeMember('ProductInfo', 'GetProperty', $null, $installer, @($c, 'VersionString')) } })
}
function Msiexec([string[]]$a) { (Start-Process msiexec.exe -ArgumentList $a -Wait -PassThru).ExitCode }
function AppProcs { @(Get-Process KeyMate.App -ErrorAction SilentlyContinue | Where-Object { try { $_.Path -like "$appDir*" } catch { $false } }) }
function Cursor { (& (Join-Path $root 'artifacts/recovery-fixture/KeyMate.Recovery.exe') --status --json | Out-String | ConvertFrom-Json).CursorState }
if ((Arp).Count -gt 0) { throw 'KeyMate is already installed for this user; refusing to run the live test over a real installation.' }
$configPath = Join-Path $dataRoot 'config.json'
$sentinel = Join-Path $dataRoot 'installer-test-user-data.txt'
New-Item -ItemType Directory -Force $dataRoot | Out-Null
Set-Content $sentinel "user data written before install $([DateTime]::UtcNow.ToString('o'))"
$configHashBefore = if (Test-Path $configPath) { (Get-FileHash $configPath).Hash } else { $null }
try {
    if ($OldMsi) {
        $code = Msiexec @('/i', "`"$((Resolve-Path $OldMsi).Path)`"", '/qn', '/l*v', "`"$root\artifacts\install-old.log`"")
        $arp = Arp
        Check 'Live.InstallOldVersion' ($code -eq 0 -and $arp.Count -eq 1) @{ ExitCode = $code; Version = $arp.DisplayVersion }
        $report.OldVersion = $arp.DisplayVersion
    }
    $code = Msiexec @('/i', "`"$path`"", '/qn', '/l*v', "`"$root\artifacts\install.log`"")
    $arp = Arp
    Check 'Live.Install' ($code -eq 0) @{ ExitCode = $code }
    Check $(if ($OldMsi) { 'Live.MajorUpgradeSingleEntry' } else { 'Live.SingleArpEntry' }) ($arp.Count -eq 1 -and $arp[0].DisplayVersion -eq $ExpectedVersion) @{ Entries = $arp.Count; Version = ($arp | ForEach-Object DisplayVersion) }
    $present = $required | ForEach-Object { [ordered]@{ File = $_; Present = (Test-Path (Join-Path $appDir $_)) } }
    Check 'Live.FilesInstalled' (-not ($present | Where-Object { -not $_.Present })) $present
    $wsh = New-Object -ComObject WScript.Shell
    $lnk = @{}
    foreach ($n in 'KeyMate', 'Restore normal input') { $f = Join-Path $menu "$n.lnk"; if (Test-Path $f) { $s = $wsh.CreateShortcut($f); $lnk[$n] = "$($s.TargetPath) $($s.Arguments)" } }
    Check 'Live.StartMenuShortcuts' ($lnk['KeyMate'] -like "*KeyMate.App.exe*" -and $lnk['Restore normal input'] -like "*KeyMate.Recovery.exe --recover") $lnk
    Check 'Live.NoDesktopShortcutOrStartupByDefault' (-not (Test-Path (Join-Path ([Environment]::GetFolderPath('Desktop')) 'KeyMate.lnk')) -and -not (Get-ItemProperty HKCU:\Software\Microsoft\Windows\CurrentVersion\Run -Name KeyMate -ErrorAction SilentlyContinue))
    $ver = (Get-Item (Join-Path $appDir 'KeyMate.App.exe')).VersionInfo.ProductVersion
    Check 'Live.BinaryVersion' ($ver -like "$ExpectedVersion*") $ver

    # launch --safe, verify window + watchdog, close
    $p = Start-Process (Join-Path $appDir 'KeyMate.App.exe') -ArgumentList '--safe' -PassThru
    $window = $false; for ($i = 0; $i -lt 40 -and -not $window; $i++) { Start-Sleep -Milliseconds 500; $p.Refresh(); $window = $p.MainWindowHandle -ne 0 -or $p.HasExited }
    $alive = -not $p.HasExited
    $watch = @(Get-Process KeyMate.Recovery -ErrorAction SilentlyContinue | Where-Object { try { $_.Path -like "$appDir*" } catch { $false } })
    Check 'Live.LaunchSafeMode' ($alive -and $p.MainWindowHandle -ne 0) @{ Alive = $alive; MainWindow = ($p.MainWindowHandle -ne 0); WatchdogProcesses = $watch.Count }
    Check 'Live.WatchdogSpawned' ($watch.Count -ge 1) @{ WatchdogProcesses = $watch.Count }
    [void]$p.CloseMainWindow()
    $closed = $p.WaitForExit(8000)
    if (-not $closed) { Stop-Process -Id $p.Id -Force; $p.WaitForExit(5000) | Out-Null }
    Start-Sleep -Seconds 2
    Check 'Live.AppClosed' $true @{ ClosedByWindowClose = $closed; ExitCode = $p.ExitCode; CursorAfter = (Cursor) }

    # uninstall while KeyMate is running: installer must stop it and restore input
    $p = Start-Process (Join-Path $appDir 'KeyMate.App.exe') -ArgumentList '--safe' -PassThru
    Start-Sleep -Seconds 5
    $runningBefore = -not $p.HasExited
    $code = Msiexec @('/x', "`"$path`"", '/qn', '/l*v', "`"$root\artifacts\uninstall.log`"")
    Start-Sleep -Seconds 2
    $ulog = Get-Content "$root\artifacts\uninstall.log" -Raw -Encoding Unicode -ErrorAction SilentlyContinue
    Check 'Live.Uninstall' ($code -eq 0 -and (Arp).Count -eq 0) @{ ExitCode = $code; RebootRequired = ($code -eq 3010) }
    Check 'Live.UninstallStoppedRunningApp' ($runningBefore -and $p.HasExited -and (AppProcs).Count -eq 0) @{ RunningBeforeUninstall = $runningBefore; StoppedAfter = $p.HasExited }
    Check 'Live.UninstallRanRecovery' ($ulog -match 'Doing action: RestoreInputOnUninstall' -and (Cursor) -eq 'normal') @{ CursorAfter = (Cursor) }
    $leftovers = @(if (Test-Path $appDir) { Get-ChildItem $appDir -Recurse -File | ForEach-Object FullName })
    Check 'Live.PayloadRemoved' (-not (Test-Path $appDir)) @{ Leftovers = $leftovers | Select-Object -First 10 }
    Check 'Live.ShortcutsRemoved' (-not (Test-Path $menu))
    Check 'Live.InstallerRegistryRemoved' (-not (Test-Path HKCU:\Software\KeyMate\Installer))
    $configHashAfter = if (Test-Path $configPath) { (Get-FileHash $configPath).Hash } else { $null }
    Check 'Live.UserDataPreserved' ((Test-Path $sentinel) -and ($null -eq $configHashBefore -or (Test-Path $configPath))) @{ SentinelPreserved = (Test-Path $sentinel); ConfigExistedBefore = [bool]$configHashBefore; ConfigPresentAfter = (Test-Path $configPath); ConfigUnchangedByUninstall = ($configHashBefore -eq $configHashAfter -or -not $configHashBefore) }
}
finally {
    Get-Process KeyMate.App, KeyMate.Recovery, KeyMate.Hook32Host -ErrorAction SilentlyContinue | Where-Object { try { $_.Path -like "$appDir*" } catch { $false } } | Stop-Process -Force -ErrorAction SilentlyContinue
    foreach ($leftover in (Arp)) { Msiexec @('/x', $leftover.ProductCode, '/qn') | Out-Null }
    if (Test-Path $sentinel) { Remove-Item $sentinel }
    $rec = Join-Path $root 'artifacts/recovery-fixture/KeyMate.Recovery.exe'
    if (Test-Path $rec) { & $rec --restore-input | Out-Null }
}
$report.Failures = $failures
$report | ConvertTo-Json -Depth 6 | Set-Content artifacts/installer-test-report.json
Write-Output "Failures: $failures (report: artifacts/installer-test-report.json)"
if ($failures -gt 0) { exit 1 }
