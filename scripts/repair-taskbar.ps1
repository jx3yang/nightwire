$ErrorActionPreference='Stop'
# Keep the existing targets, arguments, icons and pin order.
$client = (Resolve-Path "$PSScriptRoot\..\native\target\release\nightwire-client.exe").Path
$id = 'Nightwire.Desktop.Client'
if (-not ('NightwireShortcut' -as [type])) {
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class NightwireShortcut {
    [StructLayout(LayoutKind.Sequential)]
    struct Key { public Guid guid; public uint pid; }
    [StructLayout(LayoutKind.Explicit, Size=24)]
    struct Value {
        [FieldOffset(0)] public ushort vt;
        [FieldOffset(8)] public IntPtr text;
    }
    [ComImport, Guid("886D8EEB-8CF2-4446-8D02-CDBA1DBDCF99"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
    interface IPropertyStore {
        void GetCount(out uint n);
        void GetAt(uint i, out Key k);
        void GetValue(ref Key k, out Value v);
        void SetValue(ref Key k, ref Value v);
        void Commit();
    }
    [DllImport("shell32.dll", CharSet=CharSet.Unicode, ExactSpelling=true, PreserveSig=false)]
    static extern void SHGetPropertyStoreFromParsingName(string path, IntPtr context, uint flags,
        ref Guid iid, out IPropertyStore store);
    [DllImport("shell32.dll", CharSet=CharSet.Unicode, ExactSpelling=true)]
    static extern void SHChangeNotify(int change, uint flags, string path, IntPtr unused);
    [DllImport("shell32.dll", CharSet=CharSet.Unicode, ExactSpelling=true)]
    static extern void SHChangeNotify(int change, uint flags, string from, string to);
    public static void FinishRename(string temporary, string path) {
        // SHCNE_RENAMEITEM, SHCNF_PATHW | SHCNF_FLUSH
        SHChangeNotify(1, 0x1005, temporary, path);
    }
    public static void SetId(string path, string id) {
        Guid iid = typeof(IPropertyStore).GUID;
        IPropertyStore store;
        SHGetPropertyStoreFromParsingName(path, IntPtr.Zero, 2, ref iid, out store);
        var key = new Key { guid = new Guid("9F4C2855-9F79-4B39-A8D0-E1D42DE1D5F3"), pid = 5 };
        var value = new Value { vt = 31, text = Marshal.StringToCoTaskMemUni(id) };
        try {
            store.SetValue(ref key, ref value);
            store.Commit();
        } finally {
            Marshal.FreeCoTaskMem(value.text);
            Marshal.ReleaseComObject(store);
        }
        SHChangeNotify(0x2000, 0x1005, path, IntPtr.Zero);
    }
}
'@
}
function Get-NightwireStalePin([string]$Shortcut) {
    # A property store commit can replace the link via a temporary rename.
    # Inspect Explorer's saved target read-only. Never rewrite its pin list.
    $key = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Explorer\Taskband'
    $bytes = Get-ItemPropertyValue -LiteralPath $key -Name FavoritesResolve -ErrorAction SilentlyContinue
    if (!$bytes) { return }
    $pattern = [regex]::Escape($Shortcut) + '~RF[0-9a-fA-F]+\.TMP(?=\x00)'
    foreach ($encoding in @([Text.Encoding]::ASCII, [Text.Encoding]::Unicode)) {
        $match = [regex]::Match($encoding.GetString($bytes), $pattern, 'IgnoreCase')
        if ($match.Success -and !(Test-Path -LiteralPath $match.Value)) { return $match.Value }
    }
}
$w = New-Object -ComObject WScript.Shell
$s = New-Object -ComObject Shell.Application
foreach ($dir in @([Environment]::GetFolderPath('Programs'), [Environment]::GetFolderPath('DesktopDirectory'),
        "$env:APPDATA\Microsoft\Internet Explorer\Quick Launch\User Pinned\TaskBar")) {
    $path = Join-Path $dir 'Nightwire.lnk'
    if (!(Test-Path -LiteralPath $path) -or $w.CreateShortcut($path).TargetPath -ne $client) { continue }
    $prop = 'System.AppUserModel.ID'
    if ($s.Namespace($dir).ParseName('Nightwire.lnk').ExtendedProperty($prop) -ne $id) {
        [NightwireShortcut]::SetId($path, $id)
    }
    if ($s.Namespace($dir).ParseName('Nightwire.lnk').ExtendedProperty($prop) -ne $id) { throw "Could not verify $path" }
    if ((Split-Path $dir -Leaf) -eq 'TaskBar') {
        $stale = Get-NightwireStalePin $path
        if ($stale) {
            [NightwireShortcut]::FinishRename($stale, $path)
            Start-Sleep -Seconds 2
            if (Get-NightwireStalePin $path) { throw 'Explorer still points to a temporary Nightwire shortcut.' }
        }
    }
    Write-Output "Verified $path"
}
