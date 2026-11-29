# Embeds a multi-resolution .ico into a Windows .exe PE resource table (RT_ICON + RT_GROUP_ICON)
# using native Win32 BeginUpdateResourceW / UpdateResourceW / EndUpdateResourceW (no windres/rc.exe needed).
param(
    [Parameter(Mandatory = $true)]
    [string]$ExePath,
    [Parameter(Mandatory = $true)]
    [string]$IcoPath
)

$ErrorActionPreference = "Stop"

$code = @"
using System;
using System.IO;
using System.Runtime.InteropServices;

public static class PeIconEmbedder {
    [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
    private static extern IntPtr BeginUpdateResourceW(string pFileName, bool bDeleteExistingResources);

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern bool UpdateResourceW(IntPtr hUpdate, IntPtr lpType, IntPtr lpName, ushort wLanguage, byte[] lpData, uint cbData);

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern bool EndUpdateResourceW(IntPtr hUpdate, bool fDiscard);

    public static void Embed(string exePath, string icoPath) {
        byte[] ico = File.ReadAllBytes(icoPath);
        ushort reserved = BitConverter.ToUInt16(ico, 0);
        ushort type = BitConverter.ToUInt16(ico, 2);
        ushort count = BitConverter.ToUInt16(ico, 4);
        if (reserved != 0 || type != 1 || count == 0) {
            throw new InvalidDataException("Invalid ICO file header.");
        }

        IntPtr hUpdate = BeginUpdateResourceW(exePath, false);
        if (hUpdate == IntPtr.Zero) {
            throw new InvalidOperationException("BeginUpdateResourceW failed: " + Marshal.GetLastWin32Error());
        }

        bool ok = false;
        try {
            using (var grpMs = new MemoryStream())
            using (var bw = new BinaryWriter(grpMs)) {
                bw.Write((ushort)0);
                bw.Write((ushort)1);
                bw.Write(count);

                for (int i = 0; i < count; i++) {
                    int entryOff = 6 + i * 16;
                    uint bytesInRes = BitConverter.ToUInt32(ico, entryOff + 8);
                    uint imgOffset = BitConverter.ToUInt32(ico, entryOff + 12);
                    ushort iconId = (ushort)(i + 1);

                    byte[] imgBytes = new byte[bytesInRes];
                    Buffer.BlockCopy(ico, (int)imgOffset, imgBytes, 0, (int)bytesInRes);

                    // RT_ICON = 3
                    if (!UpdateResourceW(hUpdate, (IntPtr)3, (IntPtr)iconId, 1033, imgBytes, bytesInRes)) {
                        throw new InvalidOperationException("UpdateResourceW(RT_ICON) failed: " + Marshal.GetLastWin32Error());
                    }

                    // GRPICONDIRENTRY = first 12 bytes of ICONDIRENTRY + 2-byte resource ID
                    bw.Write(ico, entryOff, 12);
                    bw.Write(iconId);
                }

                byte[] grpBytes = grpMs.ToArray();
                // RT_GROUP_ICON = 14, ID = 1
                if (!UpdateResourceW(hUpdate, (IntPtr)14, (IntPtr)1, 1033, grpBytes, (uint)grpBytes.Length)) {
                    throw new InvalidOperationException("UpdateResourceW(RT_GROUP_ICON) failed: " + Marshal.GetLastWin32Error());
                }
            }
            ok = true;
        } finally {
            if (!EndUpdateResourceW(hUpdate, !ok)) {
                throw new InvalidOperationException("EndUpdateResourceW failed: " + Marshal.GetLastWin32Error());
            }
        }
    }
}
"@

Add-Type -TypeDefinition $code
[PeIconEmbedder]::Embed($ExePath, $IcoPath)
Write-Host "[PenBridge] Embedded icon $IcoPath into $ExePath" -ForegroundColor Green
