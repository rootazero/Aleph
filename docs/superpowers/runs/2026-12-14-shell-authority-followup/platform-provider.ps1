# Read-only Windows observation for hosts without a Python interpreter.
# 只读检查 Windows 平台加密提供程序，不打开任何密钥。
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class ShellPlatformObservation {
    [DllImport("ncrypt.dll", CharSet=CharSet.Unicode, ExactSpelling=true)]
    private static extern int NCryptOpenStorageProvider(out IntPtr provider, string name, uint flags);
    [DllImport("ncrypt.dll", CharSet=CharSet.Unicode, ExactSpelling=true)]
    private static extern int NCryptGetProperty(IntPtr handle, string property, out uint value, uint size, out uint read, uint flags);
    [DllImport("ncrypt.dll")]
    private static extern int NCryptFreeObject(IntPtr handle);
    public static string ReadHardwareFlag() {
        IntPtr provider;
        if (NCryptOpenStorageProvider(out provider, "Microsoft Platform Crypto Provider", 0) != 0 || provider == IntPtr.Zero)
            return "unavailable";
        try {
            uint flags, read;
            if (NCryptGetProperty(provider, "Impl Type", out flags, 4, out read, 0) != 0 || read != 4)
                return "unknown";
            return (flags & 1) == 0 ? "absent" : "present";
        } finally {
            if (NCryptFreeObject(provider) != 0) throw new InvalidOperationException("release failed");
        }
    }
}
'@
[pscustomobject]@{
    platform_crypto_provider_hardware = [ShellPlatformObservation]::ReadHardwareFlag()
    acceptance = 'unverifiable'
} | ConvertTo-Json -Compress
exit 2
