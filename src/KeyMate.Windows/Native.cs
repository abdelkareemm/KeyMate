using System.Runtime.InteropServices;
using System.Text;

namespace KeyMate.Windows;

internal static class Native
{
    internal const int WM_INPUT=0xFF, WM_INPUT_DEVICE_CHANGE=0xFE, WM_HOTKEY=0x312;
    [StructLayout(LayoutKind.Sequential)] internal struct RawDevice { public ushort Page,Usage; public uint Flags; public nint Target; }
    [StructLayout(LayoutKind.Sequential)] internal struct DeviceList { public nint Handle; public uint Type; }
    [StructLayout(LayoutKind.Sequential)] internal struct Header { public uint Type,Size; public nint Device,WParam; }
    [StructLayout(LayoutKind.Explicit,Size=24)] internal struct Mouse {
        [FieldOffset(0)] public ushort Flags;
        [FieldOffset(4)] public uint Buttons;
        [FieldOffset(4)] public ushort ButtonFlags;
        [FieldOffset(6)] public short ButtonData;
        [FieldOffset(8)] public uint RawButtons;
        [FieldOffset(12)] public int X;
        [FieldOffset(16)] public int Y;
        [FieldOffset(20)] public uint Extra;
    }
    [StructLayout(LayoutKind.Sequential)] internal struct Keyboard { public ushort Scan,Flags,Reserved,Key; public uint Message,Extra; }
    [StructLayout(LayoutKind.Sequential)] internal struct DevInfoData { public uint Size; public Guid Class; public uint Instance; public nuint Reserved; }
    [StructLayout(LayoutKind.Sequential)] internal struct InterfaceData { public uint Size; public Guid Class; public uint Flags; public nuint Reserved; }
    [StructLayout(LayoutKind.Sequential)] internal struct Rect { public int Left,Top,Right,Bottom; }
    [StructLayout(LayoutKind.Sequential)] internal struct Point { public int X,Y; public Point(int x,int y) { X=x;Y=y; } }
    [DllImport("user32.dll",SetLastError=true)] [return:MarshalAs(UnmanagedType.Bool)] internal static extern bool RegisterRawInputDevices([In]RawDevice[] devices,uint count,uint size);
    [DllImport("user32.dll",SetLastError=true)] internal static extern uint GetRawInputDeviceList([Out]DeviceList[]? list,ref uint count,uint size);
    [DllImport("user32.dll",EntryPoint="GetRawInputDeviceInfoW",SetLastError=true)] internal static extern uint DeviceInfo(nint handle,uint command,nint data,ref uint size);
    [DllImport("user32.dll",SetLastError=true)] internal static extern uint GetRawInputBuffer(nint data,ref uint size,uint headerSize);
    [DllImport("user32.dll",SetLastError=true)] internal static extern uint GetRawInputData(nint input,uint command,nint data,ref uint size,uint headerSize);
    [DllImport("user32.dll",SetLastError=true)] [return:MarshalAs(UnmanagedType.Bool)] internal static extern bool RegisterHotKey(nint hwnd,int id,uint modifiers,uint key);
    [DllImport("user32.dll")] internal static extern bool UnregisterHotKey(nint hwnd,int id);
    [DllImport("setupapi.dll",CharSet=CharSet.Unicode,SetLastError=true)] internal static extern nint SetupDiCreateDeviceInfoList(nint classGuid,nint hwnd);
    [DllImport("setupapi.dll",CharSet=CharSet.Unicode,SetLastError=true)] internal static extern bool SetupDiOpenDeviceInterface(nint set,string path,uint flags,ref InterfaceData data);
    [DllImport("setupapi.dll",CharSet=CharSet.Unicode,SetLastError=true)] internal static extern bool SetupDiGetDeviceInterfaceDetail(nint set,ref InterfaceData inter,nint detail,uint size,out uint required,ref DevInfoData device);
    [DllImport("setupapi.dll",CharSet=CharSet.Unicode,SetLastError=true)] internal static extern bool SetupDiGetDeviceRegistryProperty(nint set,ref DevInfoData device,uint property,out uint type,byte[] buffer,uint size,out uint required);
    [DllImport("setupapi.dll")] internal static extern bool SetupDiDestroyDeviceInfoList(nint set);
    internal delegate bool EnumWindow(nint hwnd,nint parameter);
    [DllImport("user32.dll")] internal static extern bool EnumWindows(EnumWindow callback,nint parameter);
    [DllImport("user32.dll")] internal static extern bool IsWindowVisible(nint hwnd);
    [DllImport("user32.dll")] internal static extern bool IsWindow(nint hwnd);
    [DllImport("user32.dll",CharSet=CharSet.Unicode)] internal static extern int GetWindowText(nint hwnd,StringBuilder text,int length);
    [DllImport("user32.dll")] internal static extern uint GetWindowThreadProcessId(nint hwnd,out uint process);
    [DllImport("user32.dll")] internal static extern bool GetWindowRect(nint hwnd,out Rect rect);
    [DllImport("user32.dll")] internal static extern nint WindowFromPoint(Point point);
    [DllImport("user32.dll")] internal static extern nint GetAncestor(nint hwnd,uint flags);
    [DllImport("user32.dll",SetLastError=true)] internal static extern bool SetWindowPos(nint hwnd,nint after,int x,int y,int cx,int cy,uint flags);
    [DllImport("user32.dll",EntryPoint="GetWindowLongPtrW")] internal static extern nint GetWindowLongPtr(nint hwnd,int index);
    [DllImport("user32.dll",EntryPoint="SetWindowLongPtrW")] internal static extern nint SetWindowLongPtr(nint hwnd,int index,nint value);
    [DllImport("user32.dll")] internal static extern uint GetDpiForWindow(nint hwnd);
    [DllImport("user32.dll")] internal static extern int GetSystemMetrics(int index);
    [DllImport("user32.dll")] internal static extern nint GetForegroundWindow();
    [DllImport("user32.dll")] internal static extern nint GetKeyboardLayout(uint thread);
    [DllImport("user32.dll",CharSet=CharSet.Unicode)] internal static extern int ToUnicodeEx(uint key,uint scan,byte[] state,StringBuilder text,int count,uint flags,nint layout);
}
