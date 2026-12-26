# Only the signing step receives the optional runner certificate material.
param([switch]$HostOnly)
$ErrorActionPreference = 'Stop'
$thumbprint = $env:ALEPH_WINDOWS_SIGNER_THUMBPRINT
if ($thumbprint -notmatch '^[0-9A-Fa-f]{40}$') { throw 'Missing Windows signing identity' }
$certificate = Get-Item "Cert:\CurrentUser\My\$thumbprint" -ErrorAction SilentlyContinue
if (-not $certificate) {
    $certificate = [System.Security.Cryptography.X509Certificates.X509Certificate2]::new(
        [Convert]::FromBase64String($env:ALEPH_WINDOWS_SIGNING_PFX),
        $env:ALEPH_WINDOWS_SIGNING_PASSWORD)
}
try {
    if ($certificate.Thumbprint -ne $thumbprint -or -not $certificate.HasPrivateKey) {
        throw 'Invalid Windows signing identity'
    }
    $paths = if ($HostOnly) {
        'target/nsh-out/Aleph/Aleph.exe'
    } else {
        Copy-Item -LiteralPath 'target/release/aleph-install-helper.exe' -Destination 'target/guided-signed/'
        'target/guided-signed/aleph-install-helper.exe', 'target/release/aleph-server.exe', 'target/release/aleph-computer-use-provider.exe'
    }
    foreach ($name in $paths) {
        $member = Get-Item -LiteralPath $name
        $signed = Set-AuthenticodeSignature -LiteralPath $member.FullName -Certificate $certificate -HashAlgorithm SHA256
        $verified = Get-AuthenticodeSignature -LiteralPath $member.FullName
        if ($signed.Status -ne 'Valid' -or $verified.Status -ne 'Valid' -or $verified.SignerCertificate.Thumbprint -ne $thumbprint) {
            throw "Authenticode validation failed for $name"
        }
    }
} finally {
    $certificate.Dispose()
}
