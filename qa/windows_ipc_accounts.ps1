# Run from an elevated Windows PowerShell session on the isolated QA machine.
param([Parameter(Mandatory)][string]$Server,[Parameter(Mandatory)][string]$HostExe,
      [Parameter(Mandatory)][string]$ServerHash,[Parameter(Mandatory)][string]$HostHash)
$ErrorActionPreference='Stop'
$owner=[Security.Principal.WindowsIdentity]::GetCurrent()
$sessions=@(Get-Process explorer -IncludeUserName | Where-Object UserName -eq $owner.Name | Select-Object -ExpandProperty SessionId -Unique)
if ($sessions.Count -ne 1) { throw 'One interactive owner session required' }
$id='aleph'+[guid]::NewGuid().ToString('N').Substring(0,14)
$root=Join-Path $PSScriptRoot $id
New-Item -ItemType Directory $root | Out-Null
$common={
    $ErrorActionPreference='Stop'
    $me=[Security.Principal.WindowsIdentity]::GetCurrent()
    if ([Security.Principal.WindowsPrincipal]::new($me).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) { throw 'Elevated test process' }
    function New-ControlPipe($name,$sid) {
        $acl=[IO.Pipes.PipeSecurity]::new()
        $acl.AddAccessRule([IO.Pipes.PipeAccessRule]::new($me.User,'FullControl','Allow'))
        $acl.AddAccessRule([IO.Pipes.PipeAccessRule]::new([Security.Principal.SecurityIdentifier]::new($sid),'ReadWrite','Allow'))
        [IO.Pipes.NamedPipeServerStream]::new($name,'InOut',1,'Byte','Asynchronous',4096,4096,$acl)
    }
    function Connect-Probe($name) {
        $pipe=[IO.Pipes.NamedPipeClientStream]::new('.',$name,'InOut','None','Identification')
        $pipe.Connect(90000)
        $pipe
    }
    function Wait-Probe($pipe) {
        if (!$pipe.WaitForConnectionAsync().Wait(240000)) { throw 'Connect timeout' }
    }
}
$guest={
    if ($me.User.Value -ne $guestSid) { throw 'Unexpected guest' }
    $control=Connect-Probe "$id-control"
    $reverse=New-ControlPipe "$id-reverse" $ownerSid
    foreach ($suffix in 'one','two','three') {
        try { $unexpected=Connect-Probe "$id-core"; $unexpected.Dispose(); throw 'Cross-account connection succeeded' }
        catch {
            $reason=$_.Exception.GetBaseException()
            if ($reason -isnot [UnauthorizedAccessException] -or ($reason.HResult -band 65535) -ne 5) { throw }
            $control.WriteByte(5)
        }
    }
    Wait-Probe $reverse
    if ($reverse.ReadByte() -ne 42) { throw 'Reverse control failed' }
    $reverse.WriteByte(43)
    $reverse.WaitForPipeDrain()
    $reverse.Disconnect()
    $control.WriteByte(42)
    Wait-Probe $reverse
    if ($reverse.ReadByte() -ne -1) { throw 'NSH sent application data' }
    $control.WriteByte(0)
    $control.WaitForPipeDrain()
    $reverse.Dispose(); $control.Dispose()
}
$interactive={
    if ($me.User.Value -ne $ownerSid -or (Get-Process -Id $PID).SessionId -ne $session) { throw 'Unexpected owner' }
    Set-Location $root
    foreach ($entry in @(@($server,$serverHash),@($hostExe,$hostHash))) {
        if ((Get-FileHash $entry[0]).Hash -ne $entry[1]) { throw 'Image mismatch' }
    }
    $env:ALEPH_HOME=Join-Path $root 'profile'
    $start=[Diagnostics.ProcessStartInfo]::new($server,"--bundled-content-only --desktop-ipc \\.\pipe\$id-core --desktop-ipc-only --desktop-shutdown-stdin start")
    $start.WorkingDirectory=$root; $start.UseShellExecute=$false; $start.RedirectStandardInput=$true; $start.CreateNoWindow=$true
    # .NET Framework initializes redirected stdin with the console encoding preamble.
    [Console]::InputEncoding=[Text.UTF8Encoding]::new($false)
    $child=[Diagnostics.Process]::Start($start)
    try {
        function Invoke-Status($name) {
            $query=[Diagnostics.ProcessStartInfo]::new($hostExe,"--desktop-ipc-status \\.\pipe\$name")
            $query.UseShellExecute=$false; $query.CreateNoWindow=$true
            $query.RedirectStandardError=$true; $query.RedirectStandardOutput=$true
            $proc=[Diagnostics.Process]::Start($query)
            $stdout=$proc.StandardOutput.ReadToEndAsync(); $stderr=$proc.StandardError.ReadToEndAsync()
            if (!$proc.WaitForExit(90000)) { $proc.Kill(); throw 'Status timeout' }
            Set-Content "$root\$name.err" $stderr.Result
            if ($proc.ExitCode -eq 0) {
                $health=$stdout.Result | ConvertFrom-Json
                if ($health.status -ne 'healthy' -or !$health.timestamp) { throw 'Invalid health' }
            }
            $proc.ExitCode
        }
        $deadline=[DateTime]::UtcNow.AddSeconds(150)
        while ((Invoke-Status "$id-core") -ne 0) {
            if ($child.HasExited -or [DateTime]::UtcNow -ge $deadline) { throw 'Owner health unavailable' }
            Start-Sleep -Milliseconds 500
        }
        $control=New-ControlPipe "$id-control" $guestSid
        $info=[Diagnostics.ProcessStartInfo]::new("$PSHOME\powershell.exe",('-NoProfile -NonInteractive -File "'+$fixture+'\probe.ps1"'))
        $info.UserName=$id; $info.Domain=$env:COMPUTERNAME
        $private=Connect-Probe "$id-private"
        $private.WriteByte(42)
        $password=[Security.SecureString]::new()
        try {
            while (($value=$private.ReadByte()) -ne -1) { $password.AppendChar([char]$value) }
        } finally { $private.Dispose() }
        $info.Password=$password
        $info.UseShellExecute=$false; $info.CreateNoWindow=$true; $info.WorkingDirectory=$fixture
        $probe=[Diagnostics.Process]::Start($info)
        $info.Password.Dispose()
        $connected=$control.WaitForConnectionAsync()
        while (!$connected.Wait(2000)) { if ($probe.HasExited) { throw "Probe exit $($probe.ExitCode)" } }
        $denials=@(1..3 | ForEach-Object { $control.ReadByte() })
        if (($denials -join ',') -ne '5,5,5') { throw 'Expected three access denials' }
        $reverse=Connect-Probe "$id-reverse"
        $reverse.WriteByte(42)
        if ($reverse.ReadByte() -ne 43) { throw "Reverse acknowledgment missing, guest exit $($probe.ExitCode)" }
        $reverse.Dispose()
        if ($control.ReadByte() -ne 42) { throw "No positive control, guest exit $($probe.ExitCode)" }
        $status=Invoke-Status "$id-reverse"
        if ($status -eq 0 -or (Get-Content "$root\$id-reverse.err" -Raw) -notmatch 'unable to complete the local system.hello' -or $control.ReadByte() -ne 0) { throw 'NSH refusal unverified' }
        $control.Dispose()
        if (!$probe.WaitForExit(15000) -or $probe.ExitCode -ne 0) { throw 'Probe failed' }
        if ((Invoke-Status "$id-core") -ne 0) { throw 'Owner health failed after probes' }
        $child.StandardInput.BaseStream.WriteByte(10); $child.StandardInput.BaseStream.Flush()
        if (!$child.WaitForExit(90000)) { throw 'Shutdown timeout' }
        if ($child.ExitCode -ne 0) { throw "Server exit $($child.ExitCode)" }
        [ordered]@{ownerSession=$session;distinctSids=($guestSid -ne $ownerSid);ownerHealth=2;controlDirections=2;win32=$denials;reverseBytes=0;statusExit=$status;serverExit=$child.ExitCode;serverHash=$serverHash;hostHash=$hostHash} | ConvertTo-Json | Set-Content "$root\result.json"
    } finally { if (!$child.HasExited) { $child.Kill() } }
}
$names=@()
$account=$null
try {
    $secret=ConvertTo-SecureString (([guid]::NewGuid().ToString('N'))+'aA1!') -AsPlainText -Force
    $account=New-LocalUser -Name $id -Password $secret -AccountExpires (Get-Date).AddHours(1)
    Add-LocalGroupMember -SID 'S-1-5-32-545' -Member $account
    $details=@{id=$id;ownerSid=$owner.User.Value;guestSid=$account.SID.Value;session=$sessions[0];root=$root;server=$Server;hostExe=$HostExe;serverHash=$ServerHash;hostHash=$HostHash}
    $fixture=Join-Path $env:ProgramData $id
    $acl=[Security.AccessControl.DirectorySecurity]::new()
    $acl.SetAccessRuleProtection($true,$false)
    $acl.AddAccessRule([Security.AccessControl.FileSystemAccessRule]::new($owner.User,'FullControl','ContainerInherit,ObjectInherit','None','Allow'))
    $acl.AddAccessRule([Security.AccessControl.FileSystemAccessRule]::new($account.SID,'ReadAndExecute','ContainerInherit,ObjectInherit','None','Allow'))
    if (Test-Path $fixture) { throw 'Unexpected existing probe directory' }
    $dir=[IO.Directory]::CreateDirectory($fixture,$acl)
    $details.fixture=$fixture
    $init=($details.GetEnumerator() | ForEach-Object { '$'+$_.Key+"='"+$_.Value.ToString().Replace("'","''")+"'" }) -join [Environment]::NewLine
    $code=$init+[Environment]::NewLine+'try {'+$common.ToString()+[Environment]::NewLine
    Set-Content "$fixture\probe.ps1" ($code+$guest.ToString()+'} catch { exit $_.InvocationInfo.ScriptLineNumber }') -Encoding UTF8
    $privateAcl=[IO.Pipes.PipeSecurity]::new()
    $privateAcl.AddAccessRule([IO.Pipes.PipeAccessRule]::new($owner.User,'FullControl','Allow'))
    $private=[IO.Pipes.NamedPipeServerStream]::new("$id-private",'InOut',1,'Byte','Asynchronous',4096,4096,$privateAcl)
    $task="$id-owner"
    $principal=New-ScheduledTaskPrincipal -UserId $owner.Name -LogonType Interactive -RunLevel Limited
    $code+=$interactive.ToString()+'} catch { $_ | Out-String | Set-Content "$root\error.log"; exit 1 }'
    $encoded=[Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($code))
    $action=New-ScheduledTaskAction -Execute "$PSHOME\powershell.exe" -Argument "-NoProfile -NonInteractive -WindowStyle Hidden -EncodedCommand $encoded"
    $settings=New-ScheduledTaskSettingsSet -Priority 4 -ExecutionTimeLimit (New-TimeSpan -Minutes 7)
    Register-ScheduledTask -TaskName $task -Principal $principal -Action $action -Settings $settings | Out-Null
    $names+=$task
    Start-ScheduledTask -TaskName $task
    Write-Output "Started $task"
    if (!$private.WaitForConnectionAsync().Wait(300000)) { throw 'Owner launch timeout' }
    if ($private.ReadByte() -ne 42) { throw 'Invalid request' }
    Add-Type -Namespace ShellQA -Name Kernel -MemberDefinition '[System.Runtime.InteropServices.DllImport("kernel32.dll")] public static extern bool GetNamedPipeClientProcessId(Microsoft.Win32.SafeHandles.SafePipeHandle pipe, out uint id);'
    [uint32]$clientId=0
    if (![ShellQA.Kernel]::GetNamedPipeClientProcessId($private.SafePipeHandle,[ref]$clientId)) { throw 'Client unavailable' }
    $client=Get-CimInstance Win32_Process -Filter "ProcessId=$clientId"
    if ($client.SessionId -ne $sessions[0] -or (Invoke-CimMethod -InputObject $client -MethodName GetOwnerSid).Sid -ne $owner.User.Value -or !$client.CommandLine.Contains($encoded)) { throw 'Unexpected owner process' }
    $address=[Runtime.InteropServices.Marshal]::SecureStringToBSTR($secret)
    try {
        for ($i=0; $i -lt $secret.Length; $i++) { $private.WriteByte([Runtime.InteropServices.Marshal]::ReadByte($address,2*$i)) }
        $private.WaitForPipeDrain()
    } finally {
        [Runtime.InteropServices.Marshal]::ZeroFreeBSTR($address)
        $private.Dispose()
    }
    $limit=[DateTime]::UtcNow.AddSeconds(390)
    do {
        Start-Sleep -Seconds 4
        if (Test-Path "$root\error.log") { throw (Get-Content "$root\error.log" -Raw) }
        $exit=(Get-ScheduledTaskInfo -TaskName $task).LastTaskResult
        if ($exit -notin 0,267009,267011 -or [DateTime]::UtcNow -ge $limit) { throw "Owner unavailable $exit" }
    } until ($exit -eq 0)
    Get-Content "$root\result.json" -Raw
} finally {
    if ($private) { $private.Dispose() }
    if ($dir) { [IO.File]::Delete("$fixture\probe.ps1"); $dir.Delete() }
    if ($secret) { $secret.Dispose() }
    foreach ($name in $names) {
        Stop-ScheduledTask -TaskName $name -ErrorAction Continue
        Unregister-ScheduledTask -TaskName $name -Confirm:$false -ErrorAction Continue
    }
    if ($account) { Remove-LocalUser -SID $account.SID }
    Get-CimInstance Win32_Process -Filter "Name='aleph-server.exe'" | Where-Object {
        $_.CommandLine -like "*\pipe\$id-core *" -and $_.ExecutablePath -eq [IO.Path]::GetFullPath($server)
    } | ForEach-Object {
        $p=Get-Process -Id $_.ProcessId -ErrorAction SilentlyContinue
        if ($p) {
            $handle=$p.Handle
            $live=Get-CimInstance Win32_Process -Filter "ProcessId=$($p.Id)"
            if (!$p.HasExited -and $live.CommandLine -eq $_.CommandLine) { $p.Kill(); $p.WaitForExit(10000) | Out-Null }
        }
    }
    if ((Get-LocalUser -Name $id -ErrorAction SilentlyContinue) -or (Get-ScheduledTask -TaskName "$id-*" -ErrorAction SilentlyContinue)) { throw 'Incomplete cleanup' }
    Write-Output "Cleaned $id"
}
