#requires -Version 7
<# Development only. Run elevated with -TrustLocalMachine to trust the exported public certificate.
   No policy is weakened. Remove the certificate from Root/TrustedPublisher after testing. #>
[CmdletBinding()]
param([string]$OutFile = 'artifacts/KeyMate-UIAccess-Dev.cer', [switch]$TrustLocalMachine)
$ErrorActionPreference = 'Stop'
$cert = New-SelfSignedCertificate -Type CodeSigningCert -Subject 'CN=KeyMate UIAccess Development' `
    -CertStoreLocation 'Cert:\CurrentUser\My' -KeyAlgorithm RSA -KeyLength 3072 `
    -HashAlgorithm SHA256 -NotAfter (Get-Date).AddMonths(6)
$full = [IO.Path]::GetFullPath($OutFile)
New-Item -ItemType Directory -Force ([IO.Path]::GetDirectoryName($full)) | Out-Null
Export-Certificate -Cert $cert -FilePath $full | Out-Null
if ($TrustLocalMachine) {
    Import-Certificate -FilePath $full -CertStoreLocation 'Cert:\LocalMachine\Root' | Out-Null
    Import-Certificate -FilePath $full -CertStoreLocation 'Cert:\LocalMachine\TrustedPublisher' | Out-Null
}
Write-Output "Certificate thumbprint: $($cert.Thumbprint)"
Write-Output "Public certificate: $full"
Write-Output 'Build: ./scripts/build-release-rust.ps1 -UiAccess -SkipMsi -SigningCertificateThumbprint <thumbprint>'
