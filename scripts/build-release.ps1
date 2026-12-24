param([switch]$SkipPublish, [switch]$SkipNative, [string]$Version = '0.2.0')
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Set-Location -LiteralPath $root
function Run([string]$exe, [string[]]$arguments) {
    & $exe @arguments
    if ($LASTEXITCODE -ne 0) { throw "$exe failed with exit code $LASTEXITCODE" }
}
$nativeFiles = 'KeyMate.Hook64.dll','KeyMate.Hook32.dll','KeyMate.Hook32Host.exe'
if (-not $SkipNative) {
    # Native keyboard hook (x64 DLL, x86 DLL + x86 host) must be built before publishing: KeyMate.Windows copies native/bin.
    & cmd.exe /c (Join-Path $root 'native\build-native.cmd')
    if ($LASTEXITCODE -ne 0) { throw "Native hook build failed (exit $LASTEXITCODE). Install MSVC Build Tools 2022 or pass -SkipNative with prebuilt native/bin." }
}
foreach ($n in $nativeFiles) { if (-not (Test-Path "native/bin/$n")) { throw "native/bin/$n is missing." } }
if (-not $SkipPublish -and (Test-Path dist)) { Remove-Item -Recurse -Force dist }   # no stale payload from older builds
New-Item -ItemType Directory -Force dist,dist/portable,artifacts | Out-Null
if (-not $SkipPublish) {
    $common = @('-c','Release','-r','win-x64','--self-contained','true','-o','dist/portable','-p:PublishSingleFile=false',"-p:Version=$Version")
    Run dotnet (@('publish','src/KeyMate.App') + $common)
    Run dotnet (@('publish','src/KeyMate.Recovery') + $common)
    Run dotnet (@('publish','src/KeyMate.AutomationHost') + $common)
}
foreach ($n in $nativeFiles) { Copy-Item "native/bin/$n" dist/portable -Force }   # explicit: never rely on transitive copy
foreach ($n in @('KeyMate.App.exe','KeyMate.Recovery.exe','KeyMate.AutomationHost.exe') + $nativeFiles) {
    if (-not (Test-Path "dist/portable/$n")) { throw "dist/portable/$n is missing." }
}
$appVersion = (Get-Item dist/portable/KeyMate.App.exe).VersionInfo.ProductVersion
if (-not $appVersion.StartsWith($Version)) { throw "KeyMate.App.exe version $appVersion does not match $Version." }
New-Item -ItemType Directory -Force dist/portable/docs | Out-Null
Get-ChildItem docs -File | Copy-Item -Destination dist/portable/docs -Force
Copy-Item README.md dist/portable -Force
$portable = (Resolve-Path dist/portable).Path
$ns = 'http://wixtoolset.org/schemas/v4/wxs'
$ui = 'http://wixtoolset.org/schemas/v4/wxs/ui'
[xml]$wix = @"
<Wix xmlns="$ns" xmlns:ui="$ui" xmlns:util="http://wixtoolset.org/schemas/v4/wxs/util">
<Package Name="KeyMate" Manufacturer="KeyMate" Version="$Version" UpgradeCode="DC7BF24D-F3EE-42EF-B529-750B9C985B5B" Scope="perUser" InstallerVersion="500" Compressed="yes">
<MajorUpgrade DowngradeErrorMessage="A newer version of KeyMate is already installed." />
<MediaTemplate EmbedCab="yes" />
<Property Id="DESKTOPSHORTCUT" Value="0" Secure="yes" />
<Property Id="STARTUP" Value="0" Secure="yes" />
<!-- Close a running KeyMate before files are replaced/removed (WM_CLOSE, then terminate after 5 s). Its watchdog restores input. -->
<util:CloseApplication Id="CloseKeyMate" Target="KeyMate.App.exe" CloseMessage="yes" TerminateProcess="1" Timeout="5" RebootPrompt="no" />
<!-- Uninstall: stop KeyMate + Hook32Host + watchdogs, restore system cursors, release stuck keys (best effort, never fails the uninstall). -->
<CustomAction Id="RestoreInputOnUninstall" FileRef="RecoveryExe" ExeCommand="--recover" Execute="deferred" Impersonate="yes" Return="ignore" />
<!-- Upgrade: after new files are in place, restore cursors/stuck keys in case the old version was terminated mid-routing. -->
<CustomAction Id="RestoreInputAfterUpgrade" FileRef="RecoveryExe" ExeCommand="--restore-input" Execute="deferred" Impersonate="yes" Return="ignore" />
<InstallExecuteSequence>
<Custom Action="RestoreInputOnUninstall" Before="RemoveFiles" Condition="REMOVE~=&quot;ALL&quot;" />
<Custom Action="RestoreInputAfterUpgrade" After="InstallFiles" Condition="WIX_UPGRADE_DETECTED AND NOT (REMOVE~=&quot;ALL&quot;)" />
</InstallExecuteSequence>
<StandardDirectory Id="LocalAppDataFolder"><Directory Id="KeyMateRoot" Name="KeyMate"><Directory Id="INSTALLFOLDER" Name="Application" /></Directory></StandardDirectory>
<StandardDirectory Id="ProgramMenuFolder"><Directory Id="KeyMateMenu" Name="KeyMate" /></StandardDirectory>
<StandardDirectory Id="DesktopFolder" />
<DirectoryRef Id="KeyMateMenu"><Component Id="Menu" Guid="*">
<Shortcut Id="Launch" Name="KeyMate" Target="[INSTALLFOLDER]KeyMate.App.exe" WorkingDirectory="INSTALLFOLDER" />
<Shortcut Id="Recover" Name="Restore normal input" Target="[INSTALLFOLDER]KeyMate.Recovery.exe" Arguments="--recover" WorkingDirectory="INSTALLFOLDER" />
<RemoveFolder Id="RemoveMenu" On="uninstall" />
<RegistryValue Root="HKCU" Key="Software\KeyMate\Installer" Name="Menu" Type="integer" Value="1" KeyPath="yes" />
</Component></DirectoryRef>
<DirectoryRef Id="DesktopFolder"><Component Id="DesktopLink" Guid="*" Condition="DESKTOPSHORTCUT = 1">
<Shortcut Id="DesktopLaunch" Name="KeyMate" Target="[INSTALLFOLDER]KeyMate.App.exe" WorkingDirectory="INSTALLFOLDER" />
<RegistryValue Root="HKCU" Key="Software\KeyMate\Installer" Name="Desktop" Type="integer" Value="1" KeyPath="yes" />
</Component></DirectoryRef>
<DirectoryRef Id="INSTALLFOLDER"><Component Id="StartupRegistration" Guid="*" Condition="STARTUP = 1">
<RegistryValue Root="HKCU" Key="Software\Microsoft\Windows\CurrentVersion\Run" Name="KeyMate" Type="string" Value="&quot;[INSTALLFOLDER]KeyMate.App.exe&quot; --safe" KeyPath="yes" />
</Component></DirectoryRef>
<Feature Id="Main" Title="KeyMate" Level="1"><ComponentRef Id="Menu" /><ComponentRef Id="DesktopLink" /><ComponentRef Id="StartupRegistration" /></Feature>
<ui:WixUI Id="WixUI_Minimal" />
<WixVariable Id="WixUILicenseRtf" Value="installer\license.rtf" />
</Package></Wix>
"@
$manager = New-Object Xml.XmlNamespaceManager($wix.NameTable)
$manager.AddNamespace('w', $ns)
$package=$wix.SelectSingleNode('//w:Package',$manager)
$install=$wix.SelectSingleNode('//w:Directory[@Id="INSTALLFOLDER"]',$manager)
$feature=$wix.SelectSingleNode('//w:Feature',$manager)
$directories=@{''=$install}
$files=Get-ChildItem -LiteralPath $portable -Recurse -File | Sort-Object FullName
$i=0
foreach($file in $files) {
    $relative=[IO.Path]::GetRelativePath($portable,$file.FullName)
    $directory=[IO.Path]::GetDirectoryName($relative)
    $parent=$install
    $acc=''
    if($directory) { foreach($part in $directory.Split([IO.Path]::DirectorySeparatorChar)) {
        $acc=if($acc){Join-Path $acc $part}else{$part}
        if(-not $directories.ContainsKey($acc)) {
            $node=$wix.CreateElement('Directory',$ns); $node.SetAttribute('Id',"Dir$($directories.Count)"); $node.SetAttribute('Name',$part); [void]$parent.AppendChild($node); $directories[$acc]=$node
        }
        $parent=$directories[$acc]
    }}
    $component=$wix.CreateElement('Component',$ns); $component.SetAttribute('Id',"FileComponent$i"); $component.SetAttribute('Guid','*')
    $node=$wix.CreateElement('File',$ns); $node.SetAttribute('Id',$(if($relative -eq 'KeyMate.Recovery.exe'){'RecoveryExe'}else{"File$i"})); $node.SetAttribute('Source',$file.FullName); $node.SetAttribute('KeyPath','yes')
    [void]$component.AppendChild($node); [void]$parent.AppendChild($component)
    $reference=$wix.CreateElement('ComponentRef',$ns); $reference.SetAttribute('Id',"FileComponent$i"); [void]$feature.AppendChild($reference)
    $i++
}
$wix.Save((Join-Path $root 'installer/KeyMate.generated.wxs'))
if(-not (Test-Path .tools/wix.exe)) { Run dotnet @('tool','install','wix','--tool-path','.tools','--version','5.0.2') }
Run .tools/wix.exe @('extension','add','WixToolset.UI.wixext/5.0.2')
Run .tools/wix.exe @('extension','add','WixToolset.Util.wixext/5.0.2')
Run .tools/wix.exe @('build','installer/KeyMate.generated.wxs','-arch','x64','-ext','WixToolset.UI.wixext','-ext','WixToolset.Util.wixext','-o','dist/KeyMate-Setup-x64.msi','-pdbtype','none')
Compress-Archive -Path dist/portable/* -DestinationPath dist/KeyMate-Portable-x64.zip -Force
Get-ChildItem dist -File | Where-Object Extension -in '.msi','.zip' | Get-FileHash -Algorithm SHA256 | ForEach-Object { "$($_.Hash.ToLowerInvariant())  $([IO.Path]::GetFileName($_.Path))" } | Set-Content dist/SHA256SUMS.txt
Write-Output "Built KeyMate $Version MSI containing $i payload files (native hooks included); portable zip and SHA256SUMS.txt in dist/. Binaries are unsigned."


