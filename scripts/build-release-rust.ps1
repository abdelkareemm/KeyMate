#requires -Version 7
<#
.SYNOPSIS
  Builds the Rust KeyMate release: x64 workspace + i686 hook crates, dist/portable, per-user MSI, portable zip, SHA256SUMS.

.DESCRIPTION
  Output (default dist/):
    portable/                  KeyMate.exe, KeyMate.Recovery.exe, KeyMate.AutomationHost.exe, KeyMate.Remote.exe, KeyMate.Mcp.exe,
                               KeyMate.Hook64.dll, KeyMate.Hook32.dll, KeyMate.Hook32Host.exe, README.md, docs/*.md
    KeyMate-Setup-x64.msi      WiX 5, per-user, UpgradeCode DC7BF24D-... (upgrades the 0.2.0 C# package)
    KeyMate-Portable-x64.zip
    SHA256SUMS.txt
  Cargo names cannot contain '.', so binaries are renamed here to the shipped names (see docs/rust/MIGRATION-CONTRACT.md).

.PARAMETER AllowMissingApp
  Build and package whatever exists when keymate-app does not build yet (MSI then has no KeyMate.exe / app shortcut).
  CI never passes this.
#>
[CmdletBinding()]
param(
    [string]$Version,
    [string]$TargetDir = $(if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { 'target' }),
    [string]$OutDir = 'dist',
    [switch]$SkipBuild,
    [switch]$SkipMsi,
    [switch]$Locked,
    [switch]$AllowMissingApp,
    [switch]$NoHardening,
    [switch]$UiAccess,
    [string]$SigningCertificateThumbprint
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$root = Split-Path -Parent $PSScriptRoot
Push-Location $root
try {
    $previousUiAccess = $env:KEYMATE_UIACCESS
    if ($UiAccess) {
        if ($SkipBuild) { throw '-UiAccess requires a fresh build to embed the correct manifest.' }
        if (-not $SkipMsi) { throw '-UiAccess requires -SkipMsi: the per-user MSI is not a trusted installation path. Install the signed folder under Program Files.' }
        if (-not $SigningCertificateThumbprint) { throw '-UiAccess requires -SigningCertificateThumbprint.' }
        $signingCert = Get-Item -LiteralPath "Cert:\CurrentUser\My\$SigningCertificateThumbprint"
        if (-not $signingCert.HasPrivateKey) { throw 'The signing certificate has no private key.' }
        $env:KEYMATE_UIACCESS = '1'
    } else { $env:KEYMATE_UIACCESS = '0' }
    if (-not $Version) {
        $Version = (Select-String -Path Cargo.toml -Pattern '^\s*version\s*=\s*"([^"]+)"' | Select-Object -First 1).Matches[0].Groups[1].Value
    }
    if (-not [IO.Path]::IsPathRooted($TargetDir)) { $TargetDir = Join-Path $root $TargetDir }
    $env:CARGO_TARGET_DIR = $TargetDir
    $x64 = Join-Path $TargetDir 'release'
    $x86 = Join-Path $TargetDir 'i686-pc-windows-msvc/release'
    $lockArg = @(if ($Locked) { '--locked' })
    # Release hardening: Control Flow Guard checks in all KeyMate code (the hook DLLs load into other processes)
    # and CET shadow-stack compatibility. ASLR/high-entropy VA/NX are already MSVC linker defaults; i686 links
    # with /SAFESEH by default. scripts/check-pe-hardening.ps1 verifies the result.
    if (-not $NoHardening) {
        $env:RUSTFLAGS = (@($env:RUSTFLAGS, '-C control-flow-guard=checks', '-C link-arg=/CETCOMPAT') | Where-Object { $_ }) -join ' '
    }

    function Invoke-Cargo([string[]]$CargoArgs) {
        Write-Host "cargo $($CargoArgs -join ' ')" -ForegroundColor Cyan
        & cargo @CargoArgs
        return $LASTEXITCODE
    }

    $appBuilt = $true
    if (-not $SkipBuild) {
        # x64: whole workspace (the 32-bit host is built for i686 below; building it for x64 too is harmless).
        $code = Invoke-Cargo (@('build', '--release', '--workspace') + $lockArg)
        if ($code -ne 0) {
            if (-not $AllowMissingApp) { throw "cargo build --release --workspace failed ($code)" }
            Write-Warning 'Workspace build failed; building the shippable crates one by one (-AllowMissingApp).'
            foreach ($p in 'keymate-recovery', 'keymate-uia', 'keymate-hook') {
                if ((Invoke-Cargo (@('build', '--release', '-p', $p) + $lockArg)) -ne 0) { throw "cargo build -p $p failed" }
            }
            $appBuilt = (Invoke-Cargo (@('build', '--release', '-p', 'keymate-app') + $lockArg)) -eq 0
            if (-not $appBuilt) { Write-Warning 'keymate-app did not build; packaging without KeyMate.exe.' }
        }
        $code = Invoke-Cargo (@('build', '--release', '--target', 'i686-pc-windows-msvc', '-p', 'keymate-hook', '-p', 'keymate-hook32host') + $lockArg)
        if ($code -ne 0) { throw "i686 hook build failed ($code). Install the target: rustup target add i686-pc-windows-msvc" }
    }

    # cargo output -> shipped name
    $map = [ordered]@{
        'KeyMate.exe'                = Join-Path $x64 'KeyMate.exe'
        'KeyMate.Recovery.exe'       = Join-Path $x64 'keymate-recovery.exe'
        'KeyMate.AutomationHost.exe' = Join-Path $x64 'keymate-automation-host.exe'
        'KeyMate.Remote.exe'         = Join-Path $x64 'keymate-remote.exe'
        'KeyMate.Relay.exe'          = Join-Path $x64 'keymate-relay.exe'
        'KeyMate.Mcp.exe'            = Join-Path $x64 'keymate-mcp.exe'
        'KeyMate.Hook64.dll'         = Join-Path $x64 'keymate_hook.dll'
        'KeyMate.Hook32.dll'         = Join-Path $x86 'keymate_hook.dll'
        'KeyMate.Hook32Host.exe'     = Join-Path $x86 'keymate-hook32host.exe'
    }
    $portable = Join-Path $OutDir 'portable'
    if (Test-Path $portable) { Remove-Item $portable -Recurse -Force }
    New-Item -ItemType Directory -Force $portable, (Join-Path $portable 'docs') | Out-Null
    $hasApp = $true
    foreach ($name in $map.Keys) {
        $src = $map[$name]
        if (-not (Test-Path $src)) {
            if ($name -eq 'KeyMate.exe' -and $AllowMissingApp) { $hasApp = $false; Write-Warning "missing $src"; continue }
            throw "Build output missing: $src"
        }
        Copy-Item $src (Join-Path $portable $name) -Force   # explicit list: never ship stray build outputs
    }
    Get-ChildItem docs -File -Filter *.md | Copy-Item -Destination (Join-Path $portable 'docs') -Force
    Copy-Item README.md $portable -Force
    if ($UiAccess) {
        foreach ($pe in Get-ChildItem -LiteralPath $portable -File | Where-Object { $_.Extension -in '.exe', '.dll' }) {
            $signature = Set-AuthenticodeSignature -LiteralPath $pe.FullName -Certificate $signingCert -HashAlgorithm SHA256
            if ($signature.Status -ne 'Valid') { throw "Signature validation failed for $($pe.Name): $($signature.Status)" }
        }
        Set-Content -LiteralPath (Join-Path $portable 'UIACCESS-INSTALL.txt') -Value 'Signed UIAccess build. Install the entire folder under Program Files before launching. Do not use the per-user MSI. UIAccess does not grant access to the secure desktop.'
    }

    # Sanity: every shipped PE carries the release version (the installer test checks KeyMate.exe's).
    foreach ($exe in 'KeyMate.exe', 'KeyMate.Recovery.exe', 'KeyMate.AutomationHost.exe', 'KeyMate.Remote.exe', 'KeyMate.Mcp.exe') {
        $f = Join-Path $portable $exe
        if ((Test-Path $f) -and (Get-Item $f).VersionInfo.ProductVersion -ne $Version) {
            Write-Warning "$exe ProductVersion '$((Get-Item $f).VersionInfo.ProductVersion)' != $Version"
        }
    }

    $zip = Join-Path $OutDir 'KeyMate-Portable-x64.zip'
    if (Test-Path $zip) { Remove-Item $zip -Force }
    Compress-Archive -Path (Join-Path $portable '*') -DestinationPath $zip -CompressionLevel Optimal

    $msi = Join-Path $OutDir 'KeyMate-Setup-x64.msi'
    if (-not $SkipMsi) {
        $wix = Join-Path $root '.tools/wix.exe'
        if (-not (Test-Path $wix)) {
            & dotnet tool install wix --version 5.0.2 --tool-path (Join-Path $root '.tools') | Out-Host
            if ($LASTEXITCODE -ne 0) { throw 'Could not install the WiX 5 dotnet tool.' }
        }
        foreach ($ext in 'WixToolset.UI.wixext/5.0.2', 'WixToolset.Util.wixext/5.0.2') {
            & $wix extension add $ext | Out-Host
            if ($LASTEXITCODE -ne 0) { throw "wix extension add $ext failed" }
        }
        if (Test-Path $msi) { Remove-Item $msi -Force }
        # The ARP/shortcut icon must be a small .ico: an Icon sourced from KeyMate.exe would store the
        # whole executable a second time, uncompressed, in the MSI Icon table.
        $iconDir = Join-Path $OutDir 'obj'
        New-Item -ItemType Directory -Force $iconDir | Out-Null
        $icon = Join-Path $iconDir 'KeyMate.ico'
        $built = Get-ChildItem (Join-Path $TargetDir 'release/build') -Filter keymate.ico -Recurse -ErrorAction SilentlyContinue |
            Where-Object { $_.FullName -like '*keymate-app-*' } | Sort-Object LastWriteTime -Descending | Select-Object -First 1
        if ($built) { Copy-Item $built.FullName $icon -Force }
        else {
            $src = if ($hasApp) { Join-Path $portable 'KeyMate.exe' } else { Join-Path $portable 'KeyMate.Recovery.exe' }
            Add-Type -AssemblyName System.Drawing
            $ico = [System.Drawing.Icon]::ExtractAssociatedIcon((Resolve-Path $src).Path)
            $fs = [IO.File]::Create($icon); try { $ico.Save($fs) } finally { $fs.Dispose(); $ico.Dispose() }
        }
        $wixArgs = @('build', 'installer/KeyMate.wxs', '-arch', 'x64',
            '-d', "SourceDir=$((Resolve-Path $portable).Path)", '-d', "Version=$Version", '-d', "HasApp=$([int]$hasApp)", '-d', "IconFile=$icon",
            '-ext', 'WixToolset.UI.wixext', '-ext', 'WixToolset.Util.wixext', '-o', $msi, '-pdbtype', 'none')
        & $wix @wixArgs | Out-Host
        if ($LASTEXITCODE -ne 0) { throw "wix build failed ($LASTEXITCODE)" }
    }

    $sums = foreach ($f in @($msi, $zip) | Where-Object { Test-Path $_ }) {
        '{0}  {1}' -f (Get-FileHash $f -Algorithm SHA256).Hash.ToLowerInvariant(), (Split-Path $f -Leaf)
    }
    Set-Content (Join-Path $OutDir 'SHA256SUMS.txt') $sums -Encoding ascii

    $portableBytes = (Get-ChildItem $portable -Recurse -File | Measure-Object Length -Sum).Sum
    Write-Host ''
    Write-Host "KeyMate $Version release ($(if ($hasApp) { 'complete' } else { 'WITHOUT KeyMate.exe' }))" -ForegroundColor Green
    Get-ChildItem $portable -File | ForEach-Object { '  {0,-28} {1,12:N0} B' -f $_.Name, $_.Length } | Write-Host
    '  portable total                {0,12:N0} B' -f $portableBytes | Write-Host
    foreach ($f in @($msi, $zip) | Where-Object { Test-Path $_ }) { '  {0,-28} {1,12:N0} B' -f (Split-Path $f -Leaf), (Get-Item $f).Length | Write-Host }
    if (-not $hasApp) { exit 3 }
}
finally {
    $env:KEYMATE_UIACCESS = $previousUiAccess
    Pop-Location
}
