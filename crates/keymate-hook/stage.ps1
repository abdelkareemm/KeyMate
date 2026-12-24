# Builds the keyboard hook binaries and copies them, under their shipped names, next to the main executables.
#   KeyMate.Hook64.dll      (x86_64 keymate-hook cdylib)
#   KeyMate.Hook32.dll      (i686 keymate-hook cdylib)
#   KeyMate.Hook32Host.exe  (i686 keymate-hook32host)
# Usage: pwsh crates/keymate-hook/stage.ps1 [-Profile release|debug] [-TargetDir target] [-Dest <dir>]
param(
    [string]$Profile = "release",
    [string]$TargetDir = $(if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { "target" }),
    [string]$Dest = ""
)
# Native-command stderr (cargo progress) must not be fatal under Windows PowerShell 5; exit codes are checked explicitly.
$ErrorActionPreference = "Continue"
$root = Resolve-Path (Join-Path $PSScriptRoot "..\..")
Push-Location $root
try {
    $env:CARGO_TARGET_DIR = $TargetDir
    $flag = if ($Profile -eq "release") { "--release" } else { "--message-format=human" }  # a harmless no-op flag keeps the call shape identical
    & cargo build -p keymate-hook $flag
    if ($LASTEXITCODE) { throw "x64 hook build failed" }
    & cargo build -p keymate-hook -p keymate-hook32host $flag --target i686-pc-windows-msvc
    if ($LASTEXITCODE) { throw "x86 hook build failed" }
    $sub = if ($Profile -eq "release") { "release" } else { "debug" }
    if (-not $Dest) { $Dest = Join-Path $TargetDir $sub }
    New-Item -ItemType Directory -Force $Dest | Out-Null
    Copy-Item (Join-Path $TargetDir "$sub\keymate_hook.dll") (Join-Path $Dest "KeyMate.Hook64.dll") -Force
    Copy-Item (Join-Path $TargetDir "i686-pc-windows-msvc\$sub\keymate_hook.dll") (Join-Path $Dest "KeyMate.Hook32.dll") -Force
    Copy-Item (Join-Path $TargetDir "i686-pc-windows-msvc\$sub\keymate-hook32host.exe") (Join-Path $Dest "KeyMate.Hook32Host.exe") -Force
    Write-Host "staged hook binaries in $Dest"
}
finally { Pop-Location }
