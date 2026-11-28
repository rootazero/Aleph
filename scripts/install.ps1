# Aleph standalone server installer for Windows.
# Usage: irm https://github.com/rootazero/Aleph/releases/latest/download/install.ps1 | iex
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12

if (-not ('AlephInstallFile' -as [type])) {
    Add-Type -TypeDefinition @'
using System.Runtime.InteropServices;
public static class AlephInstallFile {
    private const int MoveFileReplaceExisting = 1;

    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern bool MoveFileEx(string source, string destination, int flags);

    public static int Rename(string source, string destination) {
        return MoveFileEx(source, destination, MoveFileReplaceExisting) ? 0 : Marshal.GetLastWin32Error();
    }
}
'@
}

function Assert-InstallEntry($Path, [bool]$Directory, [bool]$Ancestor = $false) {
    $item = Get-Item -LiteralPath $Path -Force
    if (($item.Attributes -band [IO.FileAttributes]::ReparsePoint) -or $item.PSIsContainer -ne $Directory) {
        throw "Unexpected installation entry: $Path"
    }
    $acl = Get-Acl -LiteralPath $Path
    $security = New-Object Security.AccessControl.RawSecurityDescriptor($acl.GetSecurityDescriptorBinaryForm(), 0)
    if ($null -eq $security.DiscretionaryAcl -or $security.Owner.Value -notin $trustedOwners) {
        throw "Untrusted owner or missing DACL: $Path"
    }
    $mutation = 0x500D0150 # Generic all/write, delete, set owner/DACL, delete child, write attributes/EA.
    if (-not $Ancestor) { $mutation = $mutation -bor 6 } # Write data and add children.
    foreach ($ace in $security.DiscretionaryAcl) {
        if ([int]$ace.AceFlags -band [int][Security.AccessControl.AceFlags]::InheritOnly) { continue }
        if ($ace.AceType -eq [Security.AccessControl.AceType]::AccessDenied) { continue }
        if ($ace.AceType -ne [Security.AccessControl.AceType]::AccessAllowed -or
            (($ace.AccessMask -band $mutation) -and $ace.SecurityIdentifier.Value -notin $trustedOwners)) {
            throw "Untrusted mutation rights or unsupported ACL entry: $Path"
        }
    }
}

function Assert-Digest($Path, $Digest) {
    if ((Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash -ine $Digest) { throw "SHA-256 mismatch: $Path" }
}

function Set-InstallFile($Stage, $Destination) {
    if (Test-Path -LiteralPath $Destination) { Assert-InstallEntry $Destination $false }
    # Same-volume rename keeps the destination intact if Windows denies the move.
    # Do not allow a cross-volume copy or delete the previous selector first.
    $code = [AlephInstallFile]::Rename($Stage, $Destination)
    if ($code -ne 0) { throw [ComponentModel.Win32Exception]::new($code) }
}

$repo = if ($env:ALEPH_REPO) { $env:ALEPH_REPO } else { 'rootazero/Aleph' }
$tag = if ($env:ALEPH_VERSION) { $env:ALEPH_VERSION } else { 'latest' }
if ($env:PROCESSOR_ARCHITECTURE -ne 'AMD64') {
    throw "Unsupported architecture: $env:PROCESSOR_ARCHITECTURE (the standalone release ships x86_64)"
}
$base = "https://github.com/$repo/releases"
if ($tag -eq 'latest') {
    $response = (Invoke-WebRequest -UseBasicParsing -Uri "$base/latest").BaseResponse
    $resolved = if ($response.ResponseUri) { $response.ResponseUri.AbsoluteUri } else { $response.RequestMessage.RequestUri.AbsoluteUri }
    if (-not $resolved.StartsWith("$base/tag/", [StringComparison]::Ordinal)) { throw 'Could not resolve the latest release tag' }
    $tag = $resolved.Substring("$base/tag/".Length)
}
if ($tag -cnotmatch '\Av[0-9]+\.[0-9]+\.[0-9]+\z' -or $tag.Length -gt 129) { throw "Invalid release tag: $tag" }
$revision = $tag.Substring(1)
$triple = 'x86_64-pc-windows-msvc'
$platform = 'windows-x86_64'
$base = "$base/download/$tag"
$serverAsset = "aleph-server-$triple.exe"
$providerAsset = "aleph-terminal-provider-$triple.exe"
$providerName = 'aleph-terminal-provider.exe'
$destDir = if ($env:ALEPH_INSTALL_DIR) { $env:ALEPH_INSTALL_DIR } else { Join-Path $env:LOCALAPPDATA 'Aleph' }
$destDir = [IO.Path]::GetFullPath($destDir)
$destExe = Join-Path $destDir 'aleph-server.exe'
$providers = Join-Path $destDir 'aleph-providers'
$terminal = Join-Path $providers 'terminal'
$selector = Join-Path $terminal 'default-revision'
$trustedOwners = @(
    [Security.Principal.WindowsIdentity]::GetCurrent().User.Value,
    'S-1-5-18', 'S-1-5-32-544', 'S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464'
)
$existingAncestor = $destDir
while (-not (Test-Path -LiteralPath $existingAncestor)) { $existingAncestor = Split-Path -Parent $existingAncestor }
for ($ancestor = $existingAncestor; $ancestor; $ancestor = Split-Path -Parent $ancestor) {
    Assert-InstallEntry $ancestor $true ($ancestor -ne $destDir)
}
New-Item -ItemType Directory -Force -Path $destDir | Out-Null
Assert-InstallEntry $destDir $true
$stage = New-Item -ItemType Directory -Path (Join-Path $destDir ('.aleph-install-' + [Guid]::NewGuid()))
$lock = $null
try {
    $stageServer = Join-Path $stage.FullName 'aleph-server.exe'
    $stageRevision = New-Item -ItemType Directory -Path (Join-Path $stage.FullName $revision)
    $stageProvider = Join-Path $stageRevision.FullName $providerName
    $stageManifest = Join-Path $stageRevision.FullName 'manifest.json'
    $stageSelector = Join-Path $stage.FullName 'default-revision'
    $checksums = Join-Path $stage.FullName 'checksums'
    Invoke-WebRequest -UseBasicParsing -Uri "$base/aleph-checksums-$triple.txt" -OutFile $checksums
    $entries = [IO.File]::ReadAllLines($checksums)
    if ($entries.Length -ne 3 -or $entries[0] -cnotmatch "\A$([regex]::Escape($revision)) ([1-9][0-9]{0,4})\z" -or
        [int]$Matches[1] -gt 65535) { throw "Invalid release metadata for $tag" }
    $protocol = [int]$Matches[1]
    if ($entries[1] -cnotmatch "\A([0-9a-f]{64}) $([regex]::Escape($serverAsset))\z") { throw 'Invalid server checksum entry' }
    $serverHash = $Matches[1]
    if ($entries[2] -cnotmatch "\A([0-9a-f]{64}) $([regex]::Escape($providerAsset))\z") { throw 'Invalid provider checksum entry' }
    $providerHash = $Matches[1]
    Invoke-WebRequest -UseBasicParsing -Uri "$base/$serverAsset" -OutFile $stageServer
    Invoke-WebRequest -UseBasicParsing -Uri "$base/$providerAsset" -OutFile $stageProvider
    Assert-Digest $stageServer $serverHash
    Assert-Digest $stageProvider $providerHash
    $manifest = [ordered]@{ revision = $revision; platform = $platform; protocol = $protocol; sha256 = $providerHash } | ConvertTo-Json -Compress
    $noBom = New-Object Text.UTF8Encoding($false)
    [IO.File]::WriteAllText($stageManifest, "$manifest`n", $noBom)
    [IO.File]::WriteAllText($stageSelector, "$revision`n", $noBom)

    $lockPath = Join-Path $destDir '.aleph-install-lock'
    if (Test-Path -LiteralPath $lockPath) { Assert-InstallEntry $lockPath $false }
    $lock = [IO.File]::Open($lockPath, 'OpenOrCreate', 'ReadWrite', 'None')
    foreach ($directory in @($providers, $terminal)) {
        if (-not (Test-Path -LiteralPath $directory)) { New-Item -ItemType Directory -Path $directory | Out-Null }
        Assert-InstallEntry $directory $true
    }
    if (Test-Path -LiteralPath $selector) {
        Assert-InstallEntry $selector $false
        $incumbent = [IO.File]::ReadAllText($selector).TrimEnd("`r", "`n")
        if ($incumbent -cnotmatch '\A[0-9]+\.[0-9]+\.[0-9]+\z' -or $incumbent.Length -gt 128) { throw 'Invalid incumbent revision' }
        $incumbentDir = Join-Path $terminal $incumbent
        Assert-InstallEntry $incumbentDir $true
        $incumbentManifest = Join-Path $incumbentDir 'manifest.json'
        $incumbentProvider = Join-Path $incumbentDir $providerName
        Assert-InstallEntry $incumbentManifest $false
        Assert-InstallEntry $incumbentProvider $false
        $expected = '{"revision":"' + $incumbent + '","platform":"' + $platform + '","protocol":' + $protocol + ',"sha256":"'
        if ([IO.File]::ReadAllText($incumbentManifest).TrimEnd("`r", "`n") -cnotmatch ('\A' + [regex]::Escape($expected) + '([0-9a-f]{64})"\}\z')) {
            throw 'Incumbent manifest or protocol is incompatible with this release'
        }
        Assert-Digest $incumbentProvider $Matches[1]
    }
    $installed = Join-Path $terminal $revision
    if (-not (Test-Path -LiteralPath $installed)) { [IO.Directory]::Move($stageRevision.FullName, $installed) }
    Assert-InstallEntry $installed $true
    $installedManifest = Join-Path $installed 'manifest.json'
    $installedProvider = Join-Path $installed $providerName
    Assert-InstallEntry $installedManifest $false
    Assert-InstallEntry $installedProvider $false
    if ([IO.File]::ReadAllText($installedManifest) -cne "$manifest`n") { throw "Revision $revision already has a different manifest" }
    Assert-Digest $installedProvider $providerHash

    # An isolated install never sends a stop RPC to a user's existing service.
    if (Test-Path -LiteralPath $destExe) {
        Assert-InstallEntry $destExe $false
        if (-not $env:ALEPH_INSTALL_DIR) { try { & $destExe stop 2>$null } catch {} }
    }
    Set-InstallFile $stageServer $destExe
    Assert-Digest $destExe $serverHash
    Set-InstallFile $stageSelector $selector
} finally {
    if ($null -ne $lock) { $lock.Dispose() }
    Remove-Item -LiteralPath $stage.FullName -Recurse -Force
}

if (-not $env:ALEPH_INSTALL_DIR) {
    $userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
    if (-not ($userPath -split ';' | Where-Object { $_ -eq $destDir })) {
        $newPath = if ([string]::IsNullOrEmpty($userPath)) { $destDir } else { "$userPath;$destDir" }
        [Environment]::SetEnvironmentVariable('Path', $newPath, 'User')
        $env:Path = "$env:Path;$destDir"
        Write-Host "Added $destDir to your user PATH (restart the terminal to pick it up everywhere)."
    }
}
Write-Host "Installed Aleph $revision in $destDir."
if (-not $env:ALEPH_INSTALL_DIR -and $env:ALEPH_AUTOSTART -ne '0') {
    Write-Host "Enabling start-on-boot (set ALEPH_AUTOSTART=0 to skip)…"
    & $destExe service install
    if ($LASTEXITCODE -ne 0) { Write-Warning "Could not enable autostart (exit $LASTEXITCODE). Run '$destExe service install' later." }
} else {
    Write-Host "Start it with: $destExe start"
}
Write-Host 'LAN access: set [gateway] host = "0.0.0.0" in ~/.aleph/config.toml (trusts your whole LAN).'
