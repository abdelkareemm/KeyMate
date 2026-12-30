<#
.SYNOPSIS
  Live test of the portable self-update on Windows (docs/UPDATES.md): two real KeyMate builds, a local signed manifest,
  and the real updater and helper code. Nothing leaves this PC and no real KeyMate data is touched (LOCALAPPDATA points
  at a temp folder; the build uses the test-only `update-test` feature that lets KEYMATE_UPDATE_SOURCE replace GitHub).
.DESCRIPTION
  Scenarios: 1 good update (files swapped, user file kept, new build relaunched, .old kept for rollback);
  2 tampered download refused; 3 manifest signed by another key refused; 4 new build that cannot start is rolled back.
  Needs openssl (Git for Windows ships it) and tar.exe. Writes artifacts/update-live-test.json.
#>
[CmdletBinding()]
param([switch]$SkipBuild)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Set-Location -LiteralPath $root
$openssl = (Get-Command openssl -ErrorAction SilentlyContinue).Source
if (-not $openssl) { $openssl = 'C:\Program Files\Git\usr\bin\openssl.exe' }
if (-not (Test-Path $openssl)) { throw 'openssl not found' }
$work = Join-Path ([IO.Path]::GetTempPath()) "km-update-live-$PID"
if (Test-Path $work) { Remove-Item $work -Recurse -Force }
New-Item -ItemType Directory -Force $work | Out-Null
$report = [ordered]@{ Checks = [ordered]@{} }
$fail = 0
function Check([string]$name, [bool]$ok, $detail = '') {
    $script:report.Checks[$name] = [ordered]@{ Result = $(if ($ok) { 'PASS' } else { 'FAIL' }); Detail = "$detail" }
    if (-not $ok) { $script:fail++ }
    Write-Host ("{0,-6} {1} {2}" -f $(if ($ok) { 'PASS' } else { 'FAIL' }), $name, $detail)
}
function NewKey([string]$name) {
    $pem = Join-Path $work "$name.pem"
    & $openssl genpkey -algorithm ed25519 -out $pem 2>$null
    $der = Join-Path $work "$name.pub.der"
    & $openssl pkey -in $pem -pubout -outform DER -out $der 2>$null
    $bytes = [IO.File]::ReadAllBytes($der)
    [pscustomobject]@{ Pem = $pem; Pub = [Convert]::ToBase64String($bytes[($bytes.Length - 32)..($bytes.Length - 1)]) }
}
function Sha256([string]$p) { (Get-FileHash -LiteralPath $p -Algorithm SHA256).Hash.ToLower() }

$goodKey = NewKey 'good'; $badKey = NewKey 'bad'

# ---- two builds -------------------------------------------------------------------------------------------------
$exeOld = Join-Path $work 'KeyMate-old.exe'; $exeNew = Join-Path $work 'KeyMate-new.exe'
if (-not $SkipBuild) {
    foreach ($b in @(@(1, $exeOld), @(2, $exeNew))) {
        $env:KEYMATE_BUILD = "$($b[0])"
        & cargo build -p keymate-app --features update-test 2>&1 | Select-Object -Last 2 | Write-Host
        if ($LASTEXITCODE -ne 0) { throw 'build failed' }
        Copy-Item (Join-Path $root 'target/debug/KeyMate.exe') $b[1] -Force
    }
    Remove-Item Env:KEYMATE_BUILD
}
Check 'Build.TwoDistinctBinaries' ((Test-Path $exeOld) -and (Test-Path $exeNew) -and ((Sha256 $exeOld) -ne (Sha256 $exeNew)))

function NewInstall([string]$name) {
    $dir = Join-Path $work $name
    New-Item -ItemType Directory -Force $dir | Out-Null
    Copy-Item $exeOld (Join-Path $dir 'KeyMate.exe')
    Set-Content (Join-Path $dir 'KeyMate.Hook64.dll') 'old hook'
    Set-Content (Join-Path $dir 'my-notes.txt') 'user file'
    $dir
}
function NewPackage([string]$name, [bool]$broken) {
    $pk = Join-Path $work "pkg-$name"
    New-Item -ItemType Directory -Force (Join-Path $pk 'docs') | Out-Null
    if ($broken) { Set-Content (Join-Path $pk 'KeyMate.exe') 'this is not an executable' } else { Copy-Item $exeNew (Join-Path $pk 'KeyMate.exe') }
    Set-Content (Join-Path $pk 'KeyMate.Hook64.dll') 'new hook'
    Set-Content (Join-Path $pk 'docs/NEW.md') 'new doc'
    $zip = Join-Path $work "src-$name/KeyMate-Portable-x64.zip"
    New-Item -ItemType Directory -Force (Split-Path $zip) | Out-Null
    Compress-Archive -Path (Join-Path $pk '*') -DestinationPath $zip -CompressionLevel Optimal
    $zip
}
function WriteManifest([string]$srcDir, [string]$zip, $key, [string]$sha = '') {
    $f = Get-Item $zip
    if (-not $sha) { $sha = Sha256 $zip }
    $m = [ordered]@{ schema = 1; build = 2; version = '0.4.0'; tag = 'build-2'; published = '2026-01-01T00:00:00Z'; notes = 'live test'
        assets = @([ordered]@{ name = 'KeyMate-Portable-x64.zip'; size = $f.Length; sha256 = $sha; os = 'windows'; arch = 'x64'; kind = 'portable' }) }
    $json = Join-Path $srcDir 'latest.json'
    [IO.File]::WriteAllText($json, ($m | ConvertTo-Json -Depth 5 -Compress), (New-Object Text.UTF8Encoding $false))
    $sigBin = Join-Path $work 'sig.bin'
    & $openssl pkeyutl -sign -rawin -inkey $key.Pem -in $json -out $sigBin 2>$null
    [IO.File]::WriteAllText((Join-Path $srcDir 'latest.json.sig'), [Convert]::ToBase64String([IO.File]::ReadAllBytes($sigBin)), (New-Object Text.UTF8Encoding $false))
}
function RunUpdate([string]$install, [string]$srcDir, [string]$pub, [string]$marker) {
    $env:LOCALAPPDATA = Join-Path $work 'localappdata'
    $env:KEYMATE_UPDATE_SOURCE = $srcDir
    $env:KEYMATE_UPDATE_PUBKEY = $pub
    $env:KEYMATE_UPDATE_RELAUNCH_ARGS = "--update-selftest-after|$marker"
    $p = Start-Process -FilePath (Join-Path $install 'KeyMate.exe') -ArgumentList '--update-selftest' -Wait -PassThru -WindowStyle Hidden
    $p.ExitCode
}
function WaitMarker([string]$marker) {
    $end = [DateTime]::UtcNow.AddSeconds(90)
    while ([DateTime]::UtcNow -lt $end) { if (Test-Path $marker) { Start-Sleep -Milliseconds 300; return (Get-Content $marker -Raw).Trim() }; Start-Sleep -Milliseconds 300 }
    $null
}
$realLocal = $env:LOCALAPPDATA
try {
    # 1. good update
    $inst = NewInstall 'app1'; $zip = NewPackage 'good' $false; $src = Split-Path $zip
    WriteManifest $src $zip $goodKey
    $marker = Join-Path $work 'marker1.txt'
    $code = RunUpdate $inst $src $goodKey.Pub $marker
    Check 'Good.SelftestHandedOver' ($code -eq 0) "exit $code"
    $m = WaitMarker $marker
    Check 'Good.NewBuildRelaunched' ($m -eq 'build=2') "marker: $m"
    Check 'Good.ExeSwapped' ((Sha256 (Join-Path $inst 'KeyMate.exe')) -eq (Sha256 $exeNew))
    Check 'Good.DllSwapped' ((Get-Content (Join-Path $inst 'KeyMate.Hook64.dll') -Raw).Trim() -eq 'new hook')
    Check 'Good.NewFileAdded' (Test-Path (Join-Path $inst 'docs/NEW.md'))
    Check 'Good.UserFileKept' ((Get-Content (Join-Path $inst 'my-notes.txt') -Raw).Trim() -eq 'user file')
    Check 'Good.OldCopyKeptForRollback' ((Sha256 (Join-Path $inst 'KeyMate.exe.old')) -eq (Sha256 $exeOld))
    $res = Get-Content (Join-Path $env:LOCALAPPDATA 'KeyMate/update-result.json') -Raw | ConvertFrom-Json
    Check 'Good.ResultRecorded' ($res.ok -eq $true -and $res.build -eq 2)

    # 2. tampered download (the zip changes after the manifest was signed)
    $inst = NewInstall 'app2'; $zip = NewPackage 'tamper' $false; $src = Split-Path $zip
    WriteManifest $src $zip $goodKey
    Add-Content $zip 'tamper'
    $before = Sha256 (Join-Path $inst 'KeyMate.exe')
    $code = RunUpdate $inst $src $goodKey.Pub (Join-Path $work 'marker2.txt')
    Check 'Tamper.Refused' ($code -ne 0) "exit $code"
    Check 'Tamper.NothingChanged' ((Sha256 (Join-Path $inst 'KeyMate.exe')) -eq $before -and -not (Test-Path (Join-Path $work 'marker2.txt')))

    # 3. manifest signed with another key
    $inst = NewInstall 'app3'; $zip = NewPackage 'badsig' $false; $src = Split-Path $zip
    WriteManifest $src $zip $badKey
    $code = RunUpdate $inst $src $goodKey.Pub (Join-Path $work 'marker3.txt')
    Check 'BadSignature.Refused' ($code -ne 0) "exit $code"
    Check 'BadSignature.NothingChanged' ((Sha256 (Join-Path $inst 'KeyMate.exe')) -eq (Sha256 $exeOld))

    # 4. a new build that cannot start is rolled back
    $inst = NewInstall 'app4'; $zip = NewPackage 'broken' $true; $src = Split-Path $zip
    WriteManifest $src $zip $goodKey
    $marker = Join-Path $work 'marker4.txt'
    $code = RunUpdate $inst $src $goodKey.Pub $marker
    $m = WaitMarker $marker
    Check 'Rollback.OldBuildRelaunched' ($m -eq 'build=1') "marker: $m"
    Check 'Rollback.OldFilesRestored' ((Sha256 (Join-Path $inst 'KeyMate.exe')) -eq (Sha256 $exeOld) -and (Get-Content (Join-Path $inst 'KeyMate.Hook64.dll') -Raw).Trim() -eq 'old hook' -and -not (Test-Path (Join-Path $inst 'docs/NEW.md')))
    $res = Get-Content (Join-Path $env:LOCALAPPDATA 'KeyMate/update-result.json') -Raw | ConvertFrom-Json
    Check 'Rollback.ResultRecorded' ($res.ok -eq $false)
} finally {
    $env:LOCALAPPDATA = $realLocal
    foreach ($v in 'KEYMATE_UPDATE_SOURCE', 'KEYMATE_UPDATE_PUBKEY', 'KEYMATE_UPDATE_RELAUNCH_ARGS') { Remove-Item "Env:$v" -ErrorAction SilentlyContinue }
}
New-Item -ItemType Directory -Force artifacts | Out-Null
$report | ConvertTo-Json -Depth 5 | Set-Content artifacts/update-live-test.json
Start-Sleep -Seconds 1
Remove-Item $work -Recurse -Force -ErrorAction SilentlyContinue
if ($fail -gt 0) { Write-Host "$fail check(s) FAILED"; exit 1 }
Write-Host 'All update live checks passed.'
