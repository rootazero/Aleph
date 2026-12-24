$ErrorActionPreference='Stop'
try {
Add-Type -AssemblyName System.Windows.Forms
Add-Type -TypeDefinition @"
using System.Runtime.InteropServices;
public static class Display {
[DllImport("user32.dll")] public static extern System.IntPtr SetThreadDpiAwarenessContext(System.IntPtr c);
[DllImport("user32.dll")] public static extern uint GetDpiForSystem();
[DllImport("user32.dll")] public static extern System.IntPtr GetForegroundWindow();
}
"@
[void][Display]::SetThreadDpiAwarenessContext([IntPtr](-4))
$screen=[System.Windows.Forms.Screen]::AllScreens | ForEach-Object { @{primary=$_.Primary;bounds=$_.Bounds.ToString();work=$_.WorkingArea.ToString()} }
@{version=$PSVersionTable.PSVersion.ToString();os=[Environment]::OSVersion.Version.ToString();session=(Get-Process -Id $PID).SessionId;hasForeground=([Display]::GetForegroundWindow() -ne [IntPtr]::Zero);dpi=[Display]::GetDpiForSystem();displays=@($screen);oldLogs=(Test-Path 'D:/Workspace/Aleph/.superpowers/merge-p16/');raw=(Test-Path 'D:/Workspace/Aleph/.superpowers/merge-p16/raw/')} | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath "$PSScriptRoot/display.json"
} catch { $_.ToString() | Set-Content -LiteralPath "$PSScriptRoot/error.txt"; exit 1 }
