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
        SHChangeNotify(0x2000, 5, path, IntPtr.Zero);
    }
}
'@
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
    Write-Output "Verified $path"
}
