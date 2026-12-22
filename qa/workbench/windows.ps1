# Run only against the isolated Web/Remote fixture window at 100% scaling.
param([int]$FixturePid, [string]$Title, [int]$Drags, [string]$Shot)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing
Add-Type -AssemblyName System.Windows.Forms
Add-Type @'
using System;
using System.Drawing;
using System.Runtime.InteropServices;
public class WorkbenchProbe {
    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] public static extern bool ClientToScreen(IntPtr h, ref Point p);
    [DllImport("user32.dll")] public static extern bool SetCursorPos(int x,int y);
    [DllImport("user32.dll")] public static extern void mouse_event(int flags,int x,int y,int data,IntPtr extra);
    [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
}
'@ -ReferencedAssemblies System.Drawing
[void][WorkbenchProbe]::SetProcessDPIAware()
$app = Get-Process -Id $FixturePid
$handle = $app.MainWindowHandle
if ($Title -notmatch '^WB[0-9a-f]{10}$' -or $app.MainWindowTitle -ne $Title -or $handle -eq 0) { throw 'fixture identity mismatch' }
function Assert-Active {
    if ([WorkbenchProbe]::GetForegroundWindow() -ne $handle) { throw 'fixture lost focus' }
}
function Get-Stamp { [long]([Diagnostics.Stopwatch]::GetTimestamp() * 1e9 / [Diagnostics.Stopwatch]::Frequency) }
$point = [Drawing.Point]::new(0,0)
if (![WorkbenchProbe]::ClientToScreen($handle,[ref]$point)) { throw 'missing client' }
$bitmap = [Drawing.Bitmap]::new(640,320)
$graphics = [Drawing.Graphics]::FromImage($bitmap)
function Get-Marker {
    Assert-Active
    $graphics.CopyFromScreen($point,[Drawing.Point]::Empty,$bitmap.Size)
    $rows = foreach ($j in 0..319) {
        $pixel = $bitmap.GetPixel(320,$j)
        if ($pixel.R -gt 195 -and $pixel.G -lt 70 -and $pixel.B -gt 195) { $j }
    }
    if ($rows.Count -lt 4 -or $rows.Count -gt 8) { return -1 }
    return [math]::Floor(($rows[0]+$rows[-1]+1)/2)
}
function Move-FixturePointer($x,$y) {
    Assert-Active
    if (![WorkbenchProbe]::SetCursorPos($point.X+$x,$point.Y+$y)) { throw 'cursor unavailable' }
}
try {
    $source = Get-Marker
    if ($source -lt 60) { throw 'missing marker' }
    $top = $source - 60
    $bitmap.Save($Shot,[Drawing.Imaging.ImageFormat]::Png)
    foreach ($action in '{ESC}','{TAB}',' ') {
        Move-FixturePointer 65 ($top-20)
        [WorkbenchProbe]::mouse_event(6,0,0,0,0)
        foreach ($key in ('zhongguo'.ToCharArray() + @())) {
            Assert-Active
            [Windows.Forms.SendKeys]::SendWait([string]$key)
        }
        Assert-Active
        [Windows.Forms.SendKeys]::SendWait($action)
        @{ime=$action;ns=(Get-Stamp)} | ConvertTo-Json -Compress
    }
    Assert-Active
    & python "$PSScriptRoot/screen_probe.py" $handle.ToInt64() $point.X $point.Y $Drags $source
    if ($LASTEXITCODE -ne 0) { throw 'continuous screen probe failed' }
} finally { $graphics.Dispose(); $bitmap.Dispose() }
