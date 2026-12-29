#requires -Version 7
<#
.SYNOPSIS
  Compares the legacy C# 0.2.0 release (artifacts/baseline-csharp-release.json) with the Rust release in dist/.
  Writes artifacts/rust-release-compare.json and prints a table.
#>
[CmdletBinding()]
param(
    [string]$Baseline = 'artifacts/baseline-csharp-release.json',
    [string]$Dist = 'dist',
    [string]$RecoveryReport = 'artifacts/recovery-test-report-rust.json',
    [string]$Out = 'artifacts/rust-release-compare.json'
)
$ErrorActionPreference = 'Stop'
Set-Location -LiteralPath (Split-Path -Parent $PSScriptRoot)
$b = Get-Content $Baseline -Raw | ConvertFrom-Json
$portable = Join-Path $Dist 'portable'
$files = Get-ChildItem $portable -Recurse -File
$msi = Get-Item (Join-Path $Dist 'KeyMate-Setup-x64.msi')
$zip = Get-Item (Join-Path $Dist 'KeyMate-Portable-x64.zip')
$portableBytes = ($files | Measure-Object Length -Sum).Sum

# Legacy managed builds ship an apphost .exe plus the IL .dll for each program; compare their sum.
# The Rust KeyMate.exe also contains what were separate Recovery and AutomationHost programs.
$pairs = [ordered]@{
    'KeyMate.exe'                = @('KeyMate.App.exe', 'KeyMate.App.dll', 'KeyMate.Windows.dll', 'KeyMate.Core.dll', 'KeyMate.Recovery.exe', 'KeyMate.Recovery.dll', 'KeyMate.AutomationHost.exe', 'KeyMate.AutomationHost.dll')
    'KeyMate.Hook64.dll'         = @('KeyMate.Hook64.dll')
    'KeyMate.Hook32.dll'         = @('KeyMate.Hook32.dll')
    'KeyMate.Hook32Host.exe'     = @('KeyMate.Hook32Host.exe')
}
$perExe = [ordered]@{}
foreach ($k in $pairs.Keys) {
    $rust = Get-Item (Join-Path $portable $k) -ErrorAction SilentlyContinue
    $legacy = ($pairs[$k] | ForEach-Object { $b.PerFileBytes.$_ } | Measure-Object -Sum).Sum
    $perExe[$k] = [ordered]@{
        LegacyFiles = $pairs[$k]; LegacyBytes = $legacy
        RustBytes = $(if ($rust) { $rust.Length } else { $null })
        Ratio = $(if ($rust -and $legacy) { [math]::Round($rust.Length / $legacy, 3) } else { $null })
    }
}
function Cmp($legacy, $rust) { [ordered]@{ Legacy = $legacy; Rust = $rust; Ratio = [math]::Round($rust / $legacy, 4); Reduction = '{0:P1}' -f (1 - $rust / $legacy) } }
$report = [ordered]@{
    TimestampUtc     = [DateTime]::UtcNow.ToString('o')
    LegacyVersion    = $b.Version
    RustVersion      = (Get-Item (Join-Path $portable 'KeyMate.exe')).VersionInfo.ProductVersion
    Note             = 'Legacy = .NET 8 self-contained (runtime included). Rust = static CRT, LTO thin, stripped; per-exe legacy figure is apphost + managed assemblies of that program (runtime excluded).'
    MsiBytes         = Cmp $b.MsiBytes $msi.Length
    PortableZipBytes = Cmp $b.PortableZipBytes $zip.Length
    PortableDirBytes = Cmp $b.PortableDirBytes $portableBytes
    PortableFiles    = [ordered]@{ Legacy = $b.PortableFileCount; Rust = $files.Count }
    PerExecutable    = $perExe
}
if (Test-Path $RecoveryReport) {
    $t = (Get-Content $RecoveryReport -Raw | ConvertFrom-Json).Timings
    $report.RecoveryTimingMs = [ordered]@{
        Status       = [ordered]@{ Legacy = $b.RecoveryTiming.StatusMs.Average; Rust = $t.StatusMs }
        RestoreInput = [ordered]@{ Legacy = $b.RecoveryTiming.RestoreInputMs.Average; Rust = $t.RestoreInputMs }
        WatchdogKillToRestored = [ordered]@{ Legacy = $b.RecoveryTiming.WatchdogKillToRestoredMs.Average; Rust = $t.WatchdogKillToExitMs }
    }
}
$report | ConvertTo-Json -Depth 6 | Set-Content $Out
'{0,-28} {1,14} {2,14} {3,8}' -f 'Item', 'Legacy', 'Rust', 'Ratio'
foreach ($n in 'MsiBytes', 'PortableZipBytes', 'PortableDirBytes') { '{0,-28} {1,14:N0} {2,14:N0} {3,8}' -f $n, $report[$n].Legacy, $report[$n].Rust, $report[$n].Ratio }
foreach ($k in $perExe.Keys) { '{0,-28} {1,14:N0} {2,14:N0} {3,8}' -f $k, $perExe[$k].LegacyBytes, $perExe[$k].RustBytes, $perExe[$k].Ratio }
"report: $Out"
