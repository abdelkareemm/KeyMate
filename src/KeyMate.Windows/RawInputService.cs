using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Security.Cryptography;
using System.Text;
using System.Windows.Interop;

namespace KeyMate.Windows;

public enum RawInputKind { Mouse, Keyboard, Hid }
public sealed record InputDevice(string Id,string Name,string Kind,string Connection,string Manufacturer,string HardwareId,string DevicePath,bool Connected,DateTimeOffset? LastActivity,string Capabilities);
public readonly record struct RawInputPacket(string DeviceId,long Sequence,long Timestamp,RawInputKind Kind,int DeltaX=0,int DeltaY=0,bool Absolute=false,bool VirtualDesktop=false,ushort ButtonFlags=0,short WheelDelta=0,ushort VirtualKey=0,ushort ScanCode=0,ushort KeyFlags=0,bool Attributable=true,uint Extra=0);

/// <summary>Nonexclusive source attribution; never treats raw registration as global suppression.</summary>
public sealed class RawInputService : IDisposable
{
    private MessageWindow? source;
    private readonly Dictionary<nint,string> handles=new();
    private readonly Dictionary<string,InputDevice> devices=new(StringComparer.Ordinal);
    private readonly Dictionary<string,DateTimeOffset> activity=new(StringComparer.Ordinal);
    private nint buffer;
    private uint capacity;
    private long sequence;
    private bool localSuppression;
    private bool disposed;
    private const int StopHotkey=0x4B4D;
    public event Action<RawInputPacket>? Input;
    public event Action? DevicesChanged;
    public event Action? EmergencyStop;
    public event Action<string>? Status;
    public IReadOnlyList<InputDevice> Devices => devices.Values.Select(d=>activity.TryGetValue(d.Id,out var time)?d with {LastActivity=time}:d).OrderByDescending(d=>d.Connected).ThenBy(d=>d.Name).ToArray();
    public bool EmergencyShortcutRegistered { get; private set; }
    public bool IsRunning=>source is not null;
    public long PacketCount=>sequence;
    public long MalformedPacketCount { get; private set; }

    /// <summary>Message-only window that receives Raw Input; valid after Start.</summary>
    public nint Handle=>source?.Handle??0;
    /// <summary>Adds a message hook on the Raw Input window (runs on the owning thread).</summary>
    public void AddHook(HwndSourceHook hook){if(source is null)throw new InvalidOperationException("Start first.");source.AddHook(hook);}
    public void Start()
    {
        ObjectDisposedException.ThrowIf(disposed,this);
        if(source is not null)return;
        source=new MessageWindow();
        source.AddHook(Hook);
        try {
            Register(false);
            EmergencyShortcutRegistered=Native.RegisterHotKey(source.Handle,StopHotkey,0x4000|2|1,0x7A); // no repeat Ctrl+Alt+F11
            RefreshDevices();
            Status?.Invoke(EmergencyShortcutRegistered?"Raw Input listening; native Windows input remains available.":"Raw Input listening. Ctrl+Alt+F11 is unavailable; use tray Emergency restore.");
        } catch { Stop();throw; }
    }
    private void Register(bool noLegacy)
    {
        if(source is null)return;
        uint flags=0x100|0x2000u|(noLegacy?0x30u:0u); // INPUTSINK + DEVNOTIFY. NOLEGACY applies to this process only.
        var registration=new[]{new Native.RawDevice{Page=1,Usage=2,Flags=flags,Target=source.Handle},new Native.RawDevice{Page=1,Usage=6,Flags=flags,Target=source.Handle}};
        if(!Native.RegisterRawInputDevices(registration,(uint)registration.Length,(uint)Marshal.SizeOf<Native.RawDevice>()))throw new System.ComponentModel.Win32Exception(Marshal.GetLastWin32Error(),"Raw Input registration failed.");
        localSuppression=noLegacy;
    }
    /// <summary>Use only while a KeyMate-aware surface is foreground. Does not suppress input to other applications.</summary>
    public void SetLocalLegacySuppression(bool enabled)
    {
        if(source is null||localSuppression==enabled)return;
        if(enabled) {
            Native.GetWindowThreadProcessId(Native.GetForegroundWindow(),out uint pid);
            if(pid!=Environment.ProcessId)throw new InvalidOperationException("Local legacy suppression requires a KeyMate foreground window.");
        }
        Register(enabled);
    }
    /// <summary>Stable id of the pseudo-device for pointer input that arrives with no Raw Input device handle.</summary>
    public const string UnattributedPointerId="BUILTIN-HANDLELESS-POINTER";
    public void RefreshDevices()
    {
        if(disposed)return;
        uint count=0;
        if(Native.GetRawInputDeviceList(null,ref count,(uint)Marshal.SizeOf<Native.DeviceList>())==uint.MaxValue)return;
        if(count>4096){Status?.Invoke("Device enumeration exceeded safe device count.");return;}
        var list=new Native.DeviceList[count];
        uint result=Native.GetRawInputDeviceList(list,ref count,(uint)Marshal.SizeOf<Native.DeviceList>());
        if(result==uint.MaxValue)return;
        handles.Clear();
        foreach(var id in devices.Keys.ToArray())if(id!=UnattributedPointerId)devices[id]=devices[id] with {Connected=false};
        foreach(var item in list.Take((int)result)){
            string path=ReadPath(item.Handle);
            if(string.IsNullOrEmpty(path))continue;
            string id=Convert.ToHexString(SHA256.HashData(Encoding.UTF8.GetBytes(path.ToUpperInvariant())));
            handles[item.Handle]=id;
            var meta=ReadMetadata(path);
            string kind=item.Type switch {0=>"Mouse",1=>"Keyboard",_=>HidKind(item.Handle)};
            string connection=meta.Enumerator.Contains("BTH",StringComparison.OrdinalIgnoreCase)||path.Contains("BTH",StringComparison.OrdinalIgnoreCase)?"Bluetooth":meta.Enumerator.Equals("USB",StringComparison.OrdinalIgnoreCase)||path.Contains("VID_",StringComparison.OrdinalIgnoreCase)?"USB / HID (transport unverified)":meta.Enumerator.Length>0?meta.Enumerator:"Unknown";
            DateTimeOffset? last=devices.TryGetValue(id,out var old)?old.LastActivity:null;
            devices[id]=new InputDevice(id,meta.Name.Length>0?meta.Name:$"{kind} · {id[..8]}",kind,connection,meta.Manufacturer,meta.Hardware,path,true,last,item.Type is 0 or 1?"Attributable Raw Input; nonexclusive; identity scoped to Windows device path":"HID discovery only; report parser required");
        }
        DevicesChanged?.Invoke();
    }
    private nint Hook(nint hwnd,int message,nint wParam,nint lParam,ref bool handled)
    {
        if(message==Native.WM_INPUT){long t0=Stopwatch.GetTimestamp();long c0=Prof.Cyc();ReadPacket(lParam);DrainBuffer();Prof.HookCyc+=Prof.Cyc()-c0;Prof.HookTicks+=Stopwatch.GetTimestamp()-t0;Prof.HookCount++;}
        else if(message==Native.WM_INPUT_DEVICE_CHANGE)RefreshDevices();
        else if(message==Native.WM_HOTKEY&&wParam==StopHotkey){EmergencyStop?.Invoke();handled=true;}
        return 0; // HwndSource default processing releases raw input resources.
    }
    private void ReadPacket(nint packetHandle)
    {
        uint size=0,header=(uint)Marshal.SizeOf<Native.Header>();
        if(Native.GetRawInputData(packetHandle,0x10000003,0,ref size,header)==uint.MaxValue||size<header||size>65536){MalformedPacketCount++;return;}
        if(size>capacity){if(buffer!=0)Marshal.FreeHGlobal(buffer);buffer=Marshal.AllocHGlobal((int)size);capacity=size;}
        if(Native.GetRawInputData(packetHandle,0x10000003,buffer,ref size,header)!=size){MalformedPacketCount++;return;}
        Parse(buffer,size);
    }
    private nint batch;
    private const int BatchBytes=16384;
    /// <summary>Reads every Raw Input packet already queued behind the current WM_INPUT in one call
    /// (GetRawInputBuffer); Windows removes their WM_INPUT messages, so a 1000 Hz device costs one window
    /// message per dispatcher turn instead of one per packet. Packet order is preserved.</summary>
    private void DrainBuffer()
    {
        uint header=(uint)Marshal.SizeOf<Native.Header>();
        if(batch==0)batch=Marshal.AllocHGlobal(BatchBytes);
        for(int round=0;round<64;round++){
            uint size=BatchBytes;
            uint n=Native.GetRawInputBuffer(batch,ref size,header);
            if(n==0||n==uint.MaxValue)return;
            nint p=batch;
            for(uint i=0;i<n;i++){
                uint itemSize=(uint)Marshal.ReadInt32(p,4);
                if(itemSize<header||p+(nint)itemSize>batch+BatchBytes){MalformedPacketCount++;return;}
                Parse(p,itemSize);
                p=(p+(nint)itemSize+7)&~(nint)7; // NEXTRAWINPUTBLOCK: QWORD alignment
            }
        }
    }
    private unsafe void Parse(nint buffer,uint size)
    {
        uint header=(uint)Marshal.SizeOf<Native.Header>();
        var raw=*(Native.Header*)buffer;
        bool attributable=raw.Device!=0;
        if(attributable&&!handles.ContainsKey(raw.Device))RefreshDevices();
        string id=handles.GetValueOrDefault(raw.Device,"unattributed");
        attributable&=id!="unattributed";
        // Pointer movement Windows synthesizes without a device handle (e.g. some touchpad drivers) is exposed as one
        // assignable pseudo-device. Distinct only while it is the sole handle-less pointer source.
        if(raw.Device==0&&raw.Type==0&&(((Native.Mouse*)(buffer+(int)header))->Extra&0xFFFFFF00)!=0x4B4D0000&&((Native.Mouse*)(buffer+(int)header))->Extra!=0x4B4D5445){id=UnattributedPointerId;attributable=true;if(!devices.ContainsKey(id)){devices[id]=new InputDevice(id,"Built-in touchpad / handle-less pointer","Mouse","Internal","","","",true,null,"Windows reports this pointer without a device handle; all handle-less pointer input is treated as this one device");DevicesChanged?.Invoke();}}
        long seq=++sequence,stamp=Stopwatch.GetTimestamp();
        if(attributable)activity[id]=DateTimeOffset.UtcNow;
        nint data=buffer+(int)header;
        if(raw.Type==0&&size>=header+Marshal.SizeOf<Native.Mouse>()){
            var mouse=*(Native.Mouse*)data;
            Input?.Invoke(new RawInputPacket(id,seq,stamp,RawInputKind.Mouse,mouse.X,mouse.Y,(mouse.Flags&1)!=0,(mouse.Flags&2)!=0,mouse.ButtonFlags,mouse.ButtonData,Attributable:attributable,Extra:mouse.Extra));
        } else if(raw.Type==1&&size>=header+Marshal.SizeOf<Native.Keyboard>()){
            var key=*(Native.Keyboard*)data;
            if(key.Key==255)return;
            Input?.Invoke(new RawInputPacket(id,seq,stamp,RawInputKind.Keyboard,VirtualKey:key.Key,ScanCode:key.Scan,KeyFlags:key.Flags,Attributable:attributable,Extra:key.Extra));
        } else if(raw.Type==2)Input?.Invoke(new RawInputPacket(id,seq,stamp,RawInputKind.Hid,Attributable:attributable));
        else MalformedPacketCount++;
    }
    private static string ReadPath(nint handle)
    {
        uint count=0;Native.DeviceInfo(handle,0x20000007,0,ref count);
        if(count==0||count>32768)return "";
        nint text=Marshal.AllocHGlobal(checked((int)(count+1)*2));
        try { return Native.DeviceInfo(handle,0x20000007,text,ref count)==uint.MaxValue?"":Marshal.PtrToStringUni(text,(int)count)?.TrimEnd('\0')??""; } finally {Marshal.FreeHGlobal(text);}
    }
    private static string HidKind(nint handle)
    {
        uint size=32;nint info=Marshal.AllocHGlobal(32);
        try {Marshal.WriteInt32(info,32);if(Native.DeviceInfo(handle,0x2000000B,info,ref size)==uint.MaxValue)return "HID";
            ushort page=(ushort)Marshal.ReadInt16(info,20),usage=(ushort)Marshal.ReadInt16(info,22);
            return page==0xD?usage switch {2=>"Stylus",4=>"Touchscreen",5=>"Touchpad",_=>"Digitizer"}:page==0xC?"Consumer / media HID":"HID";
        } finally {Marshal.FreeHGlobal(info);}
    }
    private static (string Name,string Manufacturer,string Hardware,string Enumerator) ReadMetadata(string path)
    {
        nint set=Native.SetupDiCreateDeviceInfoList(0,0);
        if(set==new nint(-1))return ("","","","");
        try {
            var inter=new Native.InterfaceData {Size=(uint)Marshal.SizeOf<Native.InterfaceData>()};
            if(!Native.SetupDiOpenDeviceInterface(set,path,0,ref inter))return ("","","","");
            var device=new Native.DevInfoData{Size=(uint)Marshal.SizeOf<Native.DevInfoData>()};
            Native.SetupDiGetDeviceInterfaceDetail(set,ref inter,0,0,out uint required,ref device);
            if(required>65536||required<8)return ("","","","");
            nint detail=Marshal.AllocHGlobal((int)required);
            try {
                Marshal.WriteInt32(detail,IntPtr.Size==8?8:6);
                if(!Native.SetupDiGetDeviceInterfaceDetail(set,ref inter,detail,required,out _,ref device))return ("","","","");
                string Property(uint key){var bytes=new byte[8192];return Native.SetupDiGetDeviceRegistryProperty(set,ref device,key,out _,bytes,(uint)bytes.Length,out uint got)?Encoding.Unicode.GetString(bytes,0,(int)Math.Min(got,bytes.Length)).TrimEnd('\0').Replace('\0',';'):"";}
                string friendly=Property(12);if(friendly.Length==0)friendly=Property(0);
                return (friendly,Property(11),Property(1),Property(22));
            }finally{Marshal.FreeHGlobal(detail);}
        }finally{Native.SetupDiDestroyDeviceInfoList(set);}
    }
    public void Stop()
    {
        if(source is null)return;
        Native.UnregisterHotKey(source.Handle,StopHotkey);
        var remove=new[]{new Native.RawDevice{Page=1,Usage=2,Flags=1},new Native.RawDevice{Page=1,Usage=6,Flags=1}};
        Native.RegisterRawInputDevices(remove,2,(uint)Marshal.SizeOf<Native.RawDevice>());
        source.RemoveHook(Hook);source.Dispose();source=null;EmergencyShortcutRegistered=false;localSuppression=false;
        if(buffer!=0){Marshal.FreeHGlobal(buffer);buffer=0;capacity=0;}
        if(batch!=0){Marshal.FreeHGlobal(batch);batch=0;}
    }
    public void Dispose(){if(disposed)return;Stop();disposed=true;GC.SuppressFinalize(this);}
}




/// <summary>Plain Win32 message-only window (HWND_MESSAGE) pumped by the owning thread's message loop.
/// Replaces an HwndSource: WPF's HwndSource routes every message through HwndSubclass, Dispatcher.Invoke
/// and its input-provider filters, which cost tens of microseconds per WM_INPUT at 1000 Hz per device.
/// Hooks run last-added first (HwndSource semantics); unhandled messages (including WM_INPUT cleanup) go to DefWindowProc.</summary>
internal sealed class MessageWindow : IDisposable
{
    private delegate nint WndProcFn(nint hwnd,uint msg,nint wParam,nint lParam);
    [StructLayout(LayoutKind.Sequential,CharSet=CharSet.Unicode)] private struct WndClassEx { public uint cbSize,style; public nint lpfnWndProc; public int cbClsExtra,cbWndExtra; public nint hInstance,hIcon,hCursor,hbrBackground; public string? lpszMenuName; public string lpszClassName; public nint hIconSm; }
    [DllImport("user32.dll",CharSet=CharSet.Unicode,SetLastError=true)] private static extern ushort RegisterClassExW(ref WndClassEx wc);
    [DllImport("user32.dll",CharSet=CharSet.Unicode,SetLastError=true)] private static extern nint CreateWindowExW(uint exStyle,string className,string name,uint style,int x,int y,int w,int h,nint parent,nint menu,nint instance,nint param);
    [DllImport("user32.dll")] private static extern bool DestroyWindow(nint hwnd);
    [DllImport("user32.dll")] private static extern nint DefWindowProcW(nint hwnd,uint msg,nint wParam,nint lParam);
    [DllImport("kernel32.dll",CharSet=CharSet.Unicode)] private static extern nint GetModuleHandleW(string? name);
    private static readonly WndProcFn Proc=Dispatch; // rooted for the process lifetime
    private static readonly string ClassName="KeyMate.RawInput."+Environment.ProcessId;
    private static readonly object Gate=new();
    private static bool registered;
    [ThreadStatic] private static Dictionary<nint,MessageWindow>? windows;
    private HwndSourceHook[] hooks=Array.Empty<HwndSourceHook>();
    public nint Handle { get; private set; }
    public MessageWindow()
    {
        lock(Gate){
            if(!registered){
                var wc=new WndClassEx{cbSize=(uint)Marshal.SizeOf<WndClassEx>(),lpfnWndProc=Marshal.GetFunctionPointerForDelegate(Proc),hInstance=GetModuleHandleW(null),lpszClassName=ClassName};
                if(RegisterClassExW(ref wc)==0)throw new System.ComponentModel.Win32Exception(Marshal.GetLastWin32Error(),"Raw Input window class registration failed.");
                registered=true;
            }
        }
        Handle=CreateWindowExW(0,ClassName,"KeyMate.RawInput",0,0,0,0,0,new nint(-3),0,GetModuleHandleW(null),0);
        if(Handle==0)throw new System.ComponentModel.Win32Exception(Marshal.GetLastWin32Error(),"Raw Input window creation failed.");
        (windows??=new())[Handle]=this;
    }
    public void AddHook(HwndSourceHook hook)=>hooks=[hook,..hooks]; // last added runs first, like HwndSource
    public void RemoveHook(HwndSourceHook hook)=>hooks=hooks.Where(h=>h!=hook).ToArray();
    private static nint Dispatch(nint hwnd,uint msg,nint wParam,nint lParam)
    {
        if(windows is not null&&windows.TryGetValue(hwnd,out var window)){
            try {
                foreach(var hook in window.hooks){
                    bool handled=false;
                    nint result=hook(hwnd,(int)msg,wParam,lParam,ref handled);
                    if(handled)return result;
                }
            } catch(Exception ex) {
                // Never let an exception unwind through a native frame; surface it on the dispatcher instead.
                System.Windows.Threading.Dispatcher.CurrentDispatcher.BeginInvoke(new Action(() => throw new InvalidOperationException("Raw Input window hook failed.",ex)));
            }
        }
        return DefWindowProcW(hwnd,msg,wParam,lParam);
    }
    public void Dispose()
    {
        if(Handle==0)return;
        windows?.Remove(Handle);
        DestroyWindow(Handle);Handle=0;hooks=Array.Empty<HwndSourceHook>();
    }
}
