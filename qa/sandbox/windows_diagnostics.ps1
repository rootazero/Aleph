#Requires -Version 7.0
[CmdletBinding()]
param(
    [Parameter(Mandatory)][ValidateSet('Prepare','Native','Policy','Community','Compare','Verify','Cleanup')][string]$Phase,
    [Parameter(Mandatory)][string]$Root,
    [string]$BinaryDir,
    [string]$WorkRoot,
    [string]$OriginalPeer
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$repo = [IO.Path]::GetFullPath("$PSScriptRoot\..\..")
$qa = Join-Path $repo 'target\qa'
$owner = [Security.Principal.WindowsIdentity]::GetCurrent().User
$utf8 = [Text.UTF8Encoding]::new($false)

function Assert-PlainPath([string]$Path) {
    while ($Path) {
        if ([IO.File]::GetAttributes($Path) -band [IO.FileAttributes]::ReparsePoint) { throw 'link' }
        $Path = [IO.Path]::GetDirectoryName($Path)
    }
}

function Assert-PrivateEntry([IO.FileSystemInfo]$Entry) {
    Assert-PlainPath $Entry.FullName
    $acl = [IO.FileSystemAclExtensions]::GetAccessControl($Entry)
    if ($acl.GetOwner([Security.Principal.SecurityIdentifier]) -ne $owner) { throw 'owner' }
    if ($Entry.FullName -eq $Root -and !$acl.AreAccessRulesProtected) { throw 'inheritance' }
    $rules = $acl.GetAccessRules($true, $true, [Security.Principal.SecurityIdentifier])
    if (!$rules.Count) { throw 'empty acl' }
    foreach ($rule in $rules) {
        if ($rule.AccessControlType -eq 'Allow' -and $rule.IdentityReference -ne $owner) { throw 'acl' }
    }
}

function Write-NewFile([string]$Path, [byte[]]$Bytes) {
    Assert-PrivateEntry ([IO.Directory]::GetParent($Path))
    $stream = [IO.File]::Open($Path, 'CreateNew', 'Write', 'None')
    try { $stream.Write($Bytes, 0, $Bytes.Length) } finally { $stream.Dispose() }
}

# Pin each ancestor before inspecting its child. Deny rename while allowing child creation.
function Protect-Directory([IO.DirectoryInfo]$Directory) {
    # LIST_DIRECTORY | READ_ATTRIBUTES, share read/write, OPEN_EXISTING,
    # BACKUP_SEMANTICS | OPEN_REPARSE_POINT. Attribute access alone does not block renames.
    $handle = [QaDirectory]::CreateFileW($Directory.FullName, 0x81, 3, [IntPtr]::Zero, 3, 0x02200000, [IntPtr]::Zero)
    if ($handle.IsInvalid) { throw 'directory lock' }
    $locks.Add($handle)
    if ($Directory.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw 'link' }
}

function Protect-Ancestors([IO.DirectoryInfo]$Directory) {
    if (!$Directory.Parent) { return }
    Protect-Ancestors $Directory.Parent
    Protect-Directory $Directory
    if ($Directory.FullName.StartsWith("$qa\", [StringComparison]::OrdinalIgnoreCase) -and
        $Directory.GetFileSystemInfos('.qa-owner').Length) { throw 'nested' }
}

function New-PrivateRoot {
    $parent = [IO.Directory]::GetParent($Root)
    Assert-PlainPath $parent.FullName
    $security = [Security.AccessControl.DirectorySecurity]::new()
    $security.SetOwner($owner)
    $security.SetAccessRuleProtection($true, $false)
    $security.AddAccessRule([Security.AccessControl.FileSystemAccessRule]::new(
        $owner, 'FullControl', 'ContainerInherit,ObjectInherit', 'None', 'Allow'))
    # Publish a protected directory atomically. Move fails if another run claimed the name.
    $stage = [IO.DirectoryInfo]::new((Join-Path $parent.FullName ([guid]::NewGuid().ToString('N'))))
    [IO.FileSystemAclExtensions]::Create($stage, $security)
    try {
        Assert-PrivateEntry $stage
        [IO.Directory]::Move($stage.FullName, $Root)
    } catch {
        [IO.Directory]::Delete($stage.FullName, $false)
        throw
    }
    Protect-Directory ([IO.DirectoryInfo]::new($Root))
    Assert-PrivateEntry ([IO.DirectoryInfo]::new($Root))
    Write-NewFile $marker ($utf8.GetBytes((Get-OwnerMarker)))
}

function Get-Hash([byte[]]$Bytes) {
    [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($Bytes)).ToLowerInvariant()
}

function Get-OwnerMarker {
    $created = [IO.Directory]::GetCreationTimeUtc($Root).Ticks
    Get-Hash ($utf8.GetBytes("$owner|$created|$($Root.ToUpperInvariant())"))
}

function Assert-PrivateRoot {
    Assert-PrivateEntry ([IO.DirectoryInfo]::new($Root))
    Assert-PrivateEntry ([IO.FileInfo]::new($marker))
    if ([IO.File]::ReadAllText($marker) -cne (Get-OwnerMarker)) { throw 'marker' }
}

function Get-PrivateEntries([IO.DirectoryInfo]$Directory) {
    Assert-PrivateEntry $Directory
    foreach ($entry in $Directory.EnumerateFileSystemInfos()) {
        if ($entry.Name -eq '.qa-owner' -and $entry.FullName -ne $marker) { throw 'nested' }
        if ($entry -is [IO.DirectoryInfo]) { Get-PrivateEntries $entry }
        else { Assert-PrivateEntry $entry }
        $entry
    }
}

function Install-Binaries {
    if (!$BinaryDir) {
        $triple = 'x86_64-pc-windows-msvc'
        $target = Join-Path $repo 'target'
        $oldTemp, $oldTmp = $env:TEMP, $env:TMP
        $buildTemp = [IO.Directory]::CreateDirectory((Join-Path $Root 'tmp'))
        Assert-PrivateEntry $buildTemp
        Push-Location $repo
        try {
            $env:TEMP = $env:TMP = $buildTemp.FullName
            cargo build --locked --offline --target-dir $target --target $triple -p alephcore --bin aleph-server *> (Join-Path $Root 'server.log')
            [IO.File]::WriteAllText((Join-Path $Root 'server.exit'), "$LASTEXITCODE")
            if ($LASTEXITCODE) { throw 'server' }
            cargo build --locked --offline --target-dir $target --target $triple -p aleph-cli -p aleph-sandbox-provider *> (Join-Path $Root 'companions.log')
            [IO.File]::WriteAllText((Join-Path $Root 'companions.exit'), "$LASTEXITCODE")
            if ($LASTEXITCODE) { throw 'companions' }
        } finally {
            $env:TEMP, $env:TMP = $oldTemp, $oldTmp
            Pop-Location
        }
        $BinaryDir = Join-Path $target $triple 'debug'
    }
    $files = [ordered]@{server='aleph-server.exe'; cli='aleph.exe'; provider='aleph-sandbox-provider.exe'}
    $hashes = [ordered]@{}
    foreach ($key in $files.Keys) {
        $path = [IO.Path]::GetFullPath((Join-Path $BinaryDir $files[$key]))
        Assert-PlainPath $path
        $hashes[$key] = (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash.ToLowerInvariant()
    }
    $revision = "dev-$($hashes.provider)"
    $bin = Join-Path $Root 'bin'
    $sandbox = Join-Path $bin 'aleph-providers\sandbox'
    $folder = Join-Path $sandbox $revision
    Assert-PrivateRoot
    foreach ($path in $bin, (Join-Path $bin 'aleph-providers'), $sandbox, $folder) {
        $directory = [IO.Directory]::CreateDirectory($path)
        Protect-Directory $directory
        Assert-PrivateEntry $directory
    }
    $manifest = [ordered]@{revision=$revision; platform='windows-x86_64'; protocol=5; sha256=$hashes.provider} | ConvertTo-Json -Compress
    $bytes = $utf8.GetBytes("$manifest`n")
    $hashes.manifest = Get-Hash $bytes
    $files.manifest = 'manifest.json'
    foreach ($key in $files.Keys) {
        $dest = if ($key -in 'provider','manifest') { $folder } else { $bin }
        Assert-PrivateEntry ([IO.DirectoryInfo]::new($dest))
        $path = Join-Path $dest $files[$key]
        if ($key -eq 'manifest') { Write-NewFile $path $bytes }
        else { [IO.File]::Copy((Join-Path $BinaryDir $files[$key]), $path) }
        if ((Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash -ne $hashes[$key]) { throw 'digest' }
    }
    Write-NewFile (Join-Path $sandbox 'default-revision') ($utf8.GetBytes("$revision`n"))
    $hashes
}

function Invoke-Community {
    $base = $Root
    if ($WorkRoot) {
        $base = [IO.Path]::TrimEndingDirectorySeparator([IO.Path]::GetFullPath($WorkRoot))
        if ($base -notmatch '^[A-Za-z]:\\' -or $base.Substring(3) -match '[:]|[. ](\\|$)') { throw 'work path' }
        Protect-Ancestors ([IO.Directory]::GetParent($base))
        Protect-Directory ([IO.DirectoryInfo]::new($base))
        Assert-PrivateEntry ([IO.DirectoryInfo]::new($base))
    }
    $bin = Join-Path $base 'bin'
    $sandbox = Join-Path $bin 'aleph-providers\sandbox'
    foreach ($path in $bin, (Join-Path $bin 'aleph-providers'), $sandbox) {
        Protect-Directory ([IO.DirectoryInfo]::new($path))
        Assert-PrivateEntry ([IO.DirectoryInfo]::new($path))
    }
    $revisionPath = Join-Path $sandbox 'default-revision'
    Assert-PrivateEntry ([IO.FileInfo]::new($revisionPath))
    $revision = [IO.File]::ReadAllText($revisionPath).Trim()
    if ($revision -cnotmatch '^dev-[0-9a-f]{64}$') { throw 'revision' }
    $folder = Join-Path $sandbox $revision
    Protect-Directory ([IO.DirectoryInfo]::new($folder))
    Assert-PrivateEntry ([IO.DirectoryInfo]::new($folder))
    $server = Join-Path $bin 'aleph-server.exe'
    $cli = Join-Path $bin 'aleph.exe'
    $provider = Join-Path $folder 'aleph-sandbox-provider.exe'
    foreach ($path in $server, $cli, $provider, (Join-Path $folder 'manifest.json')) {
        Assert-PrivateEntry ([IO.FileInfo]::new($path))
    }
    $receipt.run = "community-$([guid]::NewGuid().ToString('N'))"
    $receipt.peers = @()
    $run = Join-Path $Root $receipt.run
    $work = Join-Path $base $receipt.run
    foreach ($path in @($run, $work) | Select-Object -Unique) {
        $dir = New-Item -ItemType Directory -Path $path
        Protect-Directory $dir
        Assert-PrivateEntry $dir
    }
    $oldTemp, $oldTmp = $env:TEMP, $env:TMP
    Push-Location $repo
    try {
        $env:TEMP = $env:TMP = $run
        $PSNativeCommandUseErrorActionPreference = $false
        foreach ($kind in 'original', 'compliant') {
            $prefix = Join-Path $run $kind
            $peer = "$prefix.exe"
            $result = [ordered]@{peer=$kind; ok=$false}
            $receipt.peers += $result
            if ($kind -eq 'original' -and $OriginalPeer) {
                $peer = [IO.Path]::GetFullPath($OriginalPeer)
                Assert-PlainPath $peer
            } else {
                if ($kind -eq 'original') {
                    rustc -C target-feature=+crt-static "$PSScriptRoot/community_process.rs" -o $peer *> "$prefix.build.log"
                } else {
                    cl.exe /nologo /W4 /WX /O2 "/Fo$prefix.obj" "/Fe$peer" "$PSScriptRoot/community_process_windows.c" `
                        /link /nodefaultlib /entry:mainCRTStartup /subsystem:console kernel32.lib libcmt.lib *> "$prefix.build.log"
                }
                $result.build = $LASTEXITCODE
                Write-NewFile "$prefix.build.exit" ($utf8.GetBytes("$LASTEXITCODE"))
                if ($result.build) { $receipt.ok = $false; continue }
            }
            $result.owner = ([IO.FileSystemAclExtensions]::GetAccessControl([IO.FileInfo]::new($peer)).GetOwner(
                [Security.Principal.SecurityIdentifier]) -eq $owner)
            $result.sha256 = (Get-FileHash -LiteralPath $peer -Algorithm SHA256).Hash.ToLowerInvariant()
            dumpbin.exe /dependents $peer *> "$prefix.imports.log"
            $result.dumpbin = $LASTEXITCODE
            Write-NewFile "$prefix.imports.exit" ($utf8.GetBytes("$LASTEXITCODE"))
            $result.imports = @(foreach ($line in [IO.File]::ReadLines("$prefix.imports.log")) {
                if ($line -match '^\s*([a-z0-9_.-]+\.dll)\s*$') { $Matches[1] }
            })
            $result.admission = 'preflight_failed'
            $expectRefusal = $kind -eq 'original' -and $result.imports -contains 'api-ms-win-core-synch-l1-2-0.dll'
            if ($expectRefusal) { $result.negative_import_ok = $false }
            # Keep the original compatibility measurement even when imports differ.
            if (!$result.owner -or $result.dumpbin -or !$result.imports.Count -or
                ($kind -eq 'compliant' -and ($result.imports -join ',') -ine 'kernel32.dll')) {
                $receipt.ok = $false
                continue
            }
            $result.admission = 'no_receipt'
            $peerWork = Join-Path $work $kind
            $summary = Join-Path $peerWork 'receipt.json'
            python -B -X utf8 "$PSScriptRoot/community_live.py" --server $server --cli $cli --provider $provider `
                --peer $peer --receipt $summary --work-root $peerWork *> "$prefix.live.log"
            $result.live = $LASTEXITCODE
            Write-NewFile "$prefix.live.exit" ($utf8.GetBytes("$LASTEXITCODE"))
            if ([IO.File]::Exists($summary)) {
                Assert-PrivateEntry ([IO.FileInfo]::new($summary))
                [IO.File]::Copy($summary, "$prefix.receipt.json")
                $data = [IO.File]::ReadAllText($summary) | ConvertFrom-Json
                $valid = $data.peer -ceq $result.sha256 -and $data.runs.Count -eq 4
                $result.admission = if (!$valid) { 'invalid_receipt' }
                    elseif ($result.live -eq 1 -and $data.core_import_refused) { 'core_unverified_pe_import' }
                    elseif ($result.live) { 'other_failure' }
                    else { 'accepted' }
                $result.ok = $result.admission -eq 'accepted'
                if ($expectRefusal) {
                    $result.negative_import_ok = $result.admission -eq 'core_unverified_pe_import'
                    if (!$result.negative_import_ok) { $receipt.ok = $false }
                }
            }
            if (!$result.ok) { $receipt.ok = $false }
        }
    } finally {
        $env:TEMP, $env:TMP = $oldTemp, $oldTmp
        Pop-Location
    }
}

function Invoke-Native {
    $run = [IO.Directory]::CreateDirectory((Join-Path $Root "native-$([guid]::NewGuid().ToString('N'))"))
    Protect-Directory $run
    Assert-PrivateEntry $run
    $tmp = $run.CreateSubdirectory('tmp')
    Protect-Directory $tmp
    Assert-PrivateEntry $tmp
    $oldTemp, $oldTmp, $oldTarget = $env:TEMP, $env:TMP, $env:CARGO_TARGET_DIR
    $receipt.run = $run.Name
    $receipt.suites = @()
    $receipt.probes = @()
    Push-Location $repo
    try {
        $env:TEMP = $env:TMP = $tmp.FullName
        if (!$oldTarget) { $env:CARGO_TARGET_DIR = Join-Path $run.FullName 'target' }
        # Preserve independent logs and exit codes even when an earlier suite fails.
        $PSNativeCommandUseErrorActionPreference = $false
        foreach ($suite in 'windows_diagnostics', 'windows_input', 'process') {
            $log = Join-Path $run.FullName "$suite.log"
            $before = @(Get-PrivateEntries $tmp).Count
            $timer = [Diagnostics.Stopwatch]::StartNew()
            cargo test --locked --offline -p aleph-sandbox-provider --test $suite -- --nocapture *> $log
            $code = $LASTEXITCODE
            $timer.Stop()
            Write-NewFile (Join-Path $run.FullName "$suite.exit") ($utf8.GetBytes("$code"))
            $delta = @(Get-PrivateEntries $tmp).Count - $before
            $receipt.suites += [ordered]@{suite=$suite; code=$code; elapsed_ms=$timer.ElapsedMilliseconds; temp_entries_delta=$delta}
            if ($code -ne 0 -or $delta -ne 0) { $receipt.ok = $false }
            if ($suite -eq 'windows_diagnostics') {
                foreach ($line in [IO.File]::ReadLines($log)) {
                    # Single-threaded libtest can print the test name without a newline.
                    if ($line -cmatch '^(?:test [a-zA-Z0-9_:]+ \.\.\. )?native (\{.*)$') {
                        $receipt.probes += ($Matches[1] | ConvertFrom-Json)
                    }
                }
                foreach ($probe in 'empty', 'host', 'isolated', 'denied', 'abrupt') {
                    $records = @($receipt.probes | Where-Object { $_.phase -ceq $probe })
                    if (@($records | Where-Object stage -CEQ 'exit').Count -ne 1) { $receipt.ok = $false }
                    if ($probe -in 'host', 'isolated' -and @($records | Where-Object stage -CEQ 'cleanup').Count -ne 1) {
                        $receipt.ok = $false
                    }
                }
            }
        }
    } finally {
        $env:TEMP, $env:TMP, $env:CARGO_TARGET_DIR = $oldTemp, $oldTmp, $oldTarget
        Pop-Location
    }
}

$locks = [Collections.Generic.List[IDisposable]]::new()
try {
    $Root = [IO.Path]::TrimEndingDirectorySeparator([IO.Path]::GetFullPath($Root))
    if (!$Root.StartsWith("$qa\", [StringComparison]::OrdinalIgnoreCase) -or $Root.Substring(3) -match '[:]|[. ](\\|$)') { throw 'scope' }
    Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
using Microsoft.Win32.SafeHandles;
public static class QaDirectory {
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, ExactSpelling = true)]
    public static extern SafeFileHandle CreateFileW(string path, uint access, uint share,
        IntPtr security, uint disposition, uint flags, IntPtr template);
}
'@
    Protect-Ancestors ([IO.Directory]::GetParent($Root))
    $marker = Join-Path $Root '.qa-owner'
    $receipt = [ordered]@{phase=$Phase; ok=$true}
    if ($Phase -eq 'Prepare') {
        New-PrivateRoot
        $receipt.before = 0
        $receipt.sha256 = Install-Binaries
        $receipt.after = @(Get-PrivateEntries ([IO.DirectoryInfo]::new($Root))).Count
    } else {
        Protect-Directory ([IO.DirectoryInfo]::new($Root))
        Assert-PrivateRoot
        $entries = @(Get-PrivateEntries ([IO.DirectoryInfo]::new($Root)))
        if ($Phase -in 'Native', 'Community') {
            if ($Phase -eq 'Community') { Invoke-Community } else { Invoke-Native }
            $receipt | ConvertTo-Json -Depth 5 -Compress
            if (!$receipt.ok) { exit 1 }
            return
        }
        if ($Phase -ne 'Cleanup') { throw 'unsupported' }
        $receipt.before = $entries.Count
        foreach ($entry in $entries) {
            if ($entry.FullName -eq $marker) { continue }
            Assert-PrivateEntry $entry
            $entry.Delete()
        }
        Assert-PrivateRoot
        [IO.File]::Delete($marker)
        $locks[-1].Dispose()
        [IO.Directory]::Delete($Root, $false)
        $receipt.after = 0
    }
    $receipt | ConvertTo-Json -Compress
} catch {
    [ordered]@{phase=$Phase; ok=$false} | ConvertTo-Json -Compress
    exit 1
} finally {
    foreach ($handle in $locks) { $handle.Dispose() }
}
