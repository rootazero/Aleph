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
$explicitTag = $tag -ne 'latest'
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
$destDir = if ($env:ALEPH_INSTALL_DIR) { $env:ALEPH_INSTALL_DIR } else { Join-Path $env:LOCALAPPDATA 'Aleph' }
$destDir = [IO.Path]::GetFullPath($destDir)
$destExe = Join-Path $destDir 'aleph-server.exe'
$providers = Join-Path $destDir 'aleph-providers'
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
    $checksums = Join-Path $stage.FullName 'checksums'
    Invoke-WebRequest -UseBasicParsing -Uri "$base/aleph-checksums-$triple.txt" -OutFile $checksums
    $entries = [IO.File]::ReadAllLines($checksums)
    if ($entries.Length -lt 4 -or $entries.Length -gt 14 -or
        $entries[0] -cnotmatch "\A$([regex]::Escape($revision))(?: [1-9][0-9]{0,4}){2,12}\z") {
        throw "Invalid release metadata for $tag"
    }
    $fields = $entries[0] -split ' '
    if ($entries.Length -ne ($fields.Length + 1)) { throw "Invalid release metadata for $tag" }
    if ($entries[1] -cnotmatch "\A([0-9a-f]{64}) $([regex]::Escape($serverAsset))\z") { throw 'Invalid server checksum entry' }
    $serverHash = $Matches[1]
    $orderedKinds = @('terminal', 'computer-use', 'webhook', 'graph', 'a2a', 'feishu', 'browser', 'skills', 'subagents', 'sandbox', 'voice', 'mcp')
    $companions = @()
    $lastKind = -1
    for ($i = 1; $i -lt $fields.Length; $i++) {
        $protocol = [int]$fields[$i]
        $entry = $entries[$i + 1]
        if ($protocol -gt 65535 -or $entry -cnotmatch "\A[0-9a-f]{64} aleph-(terminal|computer-use|webhook|graph|a2a|feishu|browser|skills|subagents|sandbox|voice|mcp)-provider-$([regex]::Escape($triple))\.exe\z") {
            throw "Invalid provider checksum entry for $tag"
        }
        $kind = $Matches[1]
        $position = [array]::IndexOf($orderedKinds, $kind)
        if ($position -le $lastKind) { throw "Unexpected provider asset order for $tag" }
        $lastKind = $position
        $companions += @{ Kind = $kind; Protocol = $protocol; Entry = $entry }
    }
    if ($companions[0].Kind -cne 'terminal' -or 'webhook' -cnotin $companions.Kind) {
        throw "Missing terminal or webhook checksum entry for $tag"
    }
    if ($companions[-1].Kind -cne 'mcp') {
        if (-not $explicitTag) { throw 'Latest release metadata is missing the MCP checksum entry' }
        $tagRefUri = "https://api.github.com/repos/$repo/git/ref/tags/$tag"
        try {
            $tagRef = Invoke-RestMethod -Uri $tagRefUri -Headers @{ Accept = 'application/vnd.github+json' } -ErrorAction Stop
        } catch {
            throw "Could not verify exact GitHub tag ${tag}: $($_.Exception.Message)"
        }
        if ($tagRef.ref -cne "refs/tags/$tag") { throw "GitHub did not confirm exact tag refs/tags/$tag" }
        $sourceUri = "https://raw.githubusercontent.com/$repo/refs/tags/$tag/crates/aleph-mcp-provider-ipc/src/lib.rs"
        try {
            $sourceText = (Invoke-WebRequest -UseBasicParsing -Uri $sourceUri).Content
        } catch {
            $statusCode = if ($_.Exception.Response) { [int]$_.Exception.Response.StatusCode } else { 0 }
            if ($statusCode -eq 404) {
                $sourceText = $null
            } else {
                throw "Could not inspect MCP IPC source at pinned release $tag (HTTP $statusCode): $($_.Exception.Message)"
            }
        }
        if ($null -ne $sourceText) {
            if ($sourceText -notmatch '(?m)^pub const PROTOCOL_VERSION: u16 = [1-9][0-9]*;$' -or
                $sourceText -notmatch 'pub const PROVIDER_ID: &str = "aleph-mcp-provider";') {
                throw "Unrecognized MCP IPC source at pinned release $tag"
            }
            throw "Pinned release $tag has MCP source but omits its checksum entry"
        }
    }
    Invoke-WebRequest -UseBasicParsing -Uri "$base/$serverAsset" -OutFile $stageServer
    Assert-Digest $stageServer $serverHash
    $noBom = New-Object Text.UTF8Encoding($false)
    foreach ($companion in $companions) {
        $kind = $companion.Kind
        $providerAsset = "aleph-$kind-provider-$triple.exe"
        $providerName = "aleph-$kind-provider.exe"
        if ($companion.Entry -cnotmatch "\A([0-9a-f]{64}) $([regex]::Escape($providerAsset))\z") { throw "Invalid $kind checksum entry" }
        $companion.Hash = $Matches[1]
        $companion.Directory = Join-Path $providers $kind
        $companion.Selector = Join-Path $companion.Directory 'default-revision'
        $companion.StageRevision = (New-Item -ItemType Directory -Path (Join-Path $stage.FullName "$kind-$revision")).FullName
        $companion.StageSelector = Join-Path $stage.FullName "default-revision-$kind"
        $stageProvider = Join-Path $companion.StageRevision $providerName
        Invoke-WebRequest -UseBasicParsing -Uri "$base/$providerAsset" -OutFile $stageProvider
        Assert-Digest $stageProvider $companion.Hash
        $companion.Manifest = [ordered]@{ revision = $revision; platform = $platform; protocol = $companion.Protocol; sha256 = $companion.Hash } | ConvertTo-Json -Compress
        [IO.File]::WriteAllText((Join-Path $companion.StageRevision 'manifest.json'), "$($companion.Manifest)`n", $noBom)
        [IO.File]::WriteAllText($companion.StageSelector, "$revision`n", $noBom)
    }

    $lockPath = Join-Path $destDir '.aleph-install-lock'
    if (Test-Path -LiteralPath $lockPath) { Assert-InstallEntry $lockPath $false }
    $lock = [IO.File]::Open($lockPath, 'OpenOrCreate', 'ReadWrite', 'None')
    foreach ($companion in $companions) {
        $providerName = "aleph-$($companion.Kind)-provider.exe"
        foreach ($directory in @($providers, $companion.Directory)) {
            if (-not (Test-Path -LiteralPath $directory)) { New-Item -ItemType Directory -Path $directory | Out-Null }
            Assert-InstallEntry $directory $true
        }
        if ($companion.Kind -ne 'a2a' -and (Test-Path -LiteralPath $companion.Selector)) {
            Assert-InstallEntry $companion.Selector $false
            $incumbent = [IO.File]::ReadAllText($companion.Selector).TrimEnd("`r", "`n")
            if ($incumbent -cnotmatch '\A[0-9]+\.[0-9]+\.[0-9]+\z' -or $incumbent.Length -gt 128) { throw 'Invalid incumbent revision' }
            $incumbentDir = Join-Path $companion.Directory $incumbent
            Assert-InstallEntry $incumbentDir $true
            $incumbentManifest = Join-Path $incumbentDir 'manifest.json'
            $incumbentProvider = Join-Path $incumbentDir $providerName
            Assert-InstallEntry $incumbentManifest $false
            Assert-InstallEntry $incumbentProvider $false
            $expected = '{"revision":"' + $incumbent + '","platform":"' + $platform + '","protocol":' + $companion.Protocol + ',"sha256":"'
            if ([IO.File]::ReadAllText($incumbentManifest).TrimEnd("`r", "`n") -cnotmatch ('\A' + [regex]::Escape($expected) + '([0-9a-f]{64})"\}\z')) {
                throw 'Incumbent manifest or protocol is incompatible with this release'
            }
            Assert-Digest $incumbentProvider $Matches[1]
        }
        $installed = Join-Path $companion.Directory $revision
        if (-not (Test-Path -LiteralPath $installed)) { [IO.Directory]::Move($companion.StageRevision, $installed) }
        Assert-InstallEntry $installed $true
        $installedManifest = Join-Path $installed 'manifest.json'
        $installedProvider = Join-Path $installed $providerName
        Assert-InstallEntry $installedManifest $false
        Assert-InstallEntry $installedProvider $false
        if ([IO.File]::ReadAllText($installedManifest) -cne "$($companion.Manifest)`n") { throw "Revision $revision already has a different manifest" }
        Assert-Digest $installedProvider $companion.Hash
    }

    # An isolated install never sends a stop RPC to a user's existing service.
    if (Test-Path -LiteralPath $destExe) {
        Assert-InstallEntry $destExe $false
        if (-not $env:ALEPH_INSTALL_DIR) { try { & $destExe stop 2>$null } catch {} }
    }
    Set-InstallFile $stageServer $destExe
    Assert-Digest $destExe $serverHash
    foreach ($companion in $companions) {
        # A2A resolves the release revision from the server build.
        if ($companion.Kind -ne 'a2a') { Set-InstallFile $companion.StageSelector $companion.Selector }
    }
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
    Write-Host "Enabling start-on-boot (set ALEPH_AUTOSTART=0 to skip)..."
    & $destExe service install
    if ($LASTEXITCODE -ne 0) { Write-Warning "Could not enable autostart (exit $LASTEXITCODE). Run '$destExe service install' later." }
} else {
    Write-Host "Start it with: $destExe start"
}
Write-Host 'LAN access: set [gateway] host = "0.0.0.0" in ~/.aleph/config.toml (trusts your whole LAN).'
