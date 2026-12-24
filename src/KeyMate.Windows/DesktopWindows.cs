using System.Diagnostics;
using System.Drawing;
using System.Text;

namespace KeyMate.Windows;

public sealed record DesktopWindow(nint Handle,string Title,string ProcessName,int ProcessId,int Left,int Top,int Width,int Height);
public sealed record MonitorInfo(string Id,int Left,int Top,int Width,int Height,bool Primary);
public static class DesktopWindows
{
    public static IReadOnlyList<DesktopWindow> Enumerate()
    {
        var windows=new List<DesktopWindow>();
        Native.EnumWindows((hwnd,_)=>{
            if(!Native.IsWindowVisible(hwnd))return true;
            var title=new StringBuilder(1024);Native.GetWindowText(hwnd,title,title.Capacity);
            if(title.Length==0||!Native.GetWindowRect(hwnd,out var r)||r.Right<=r.Left||r.Bottom<=r.Top)return true;
            Native.GetWindowThreadProcessId(hwnd,out uint pid);
            string process="Unavailable";
            try {using var p=Process.GetProcessById((int)pid);process=p.ProcessName;}catch(ArgumentException){}catch(System.ComponentModel.Win32Exception){}
            windows.Add(new DesktopWindow(hwnd,title.ToString(),process,(int)pid,r.Left,r.Top,r.Right-r.Left,r.Bottom-r.Top));return true;
        },0);
        return windows.OrderBy(w=>w.Title,StringComparer.CurrentCultureIgnoreCase).ToArray();
    }
    public static bool Move(DesktopWindow window,int x,int y,int width,int height)
    {
        if(width<100||height<80||width>32768||height>32768||!Native.IsWindow(window.Handle))return false;
        Native.GetWindowThreadProcessId(window.Handle,out uint current);
        if(current!=window.ProcessId)return false;
        return Native.SetWindowPos(window.Handle,0,x,y,width,height,0x4|0x10); // NOZORDER | NOACTIVATE
    }
    public static nint AtPoint(int x,int y)=>Native.GetAncestor(Native.WindowFromPoint(new Native.Point(x,y)),2);
    public static Rectangle GetVirtualBounds()=>new(Native.GetSystemMetrics(76),Native.GetSystemMetrics(77),Native.GetSystemMetrics(78),Native.GetSystemMetrics(79));
    public static IReadOnlyList<MonitorInfo> Monitors()=>System.Windows.Forms.Screen.AllScreens.Select(m=>new MonitorInfo(m.DeviceName,m.Bounds.X,m.Bounds.Y,m.Bounds.Width,m.Bounds.Height,m.Primary)).ToArray();
}
public sealed record PointerCapabilityReport(int TouchContacts,bool TouchAvailable,bool PenAvailable,string Detail);
public static class PointerCapabilities
{
    public static PointerCapabilityReport Detect()
    {
        int digitizer=Native.GetSystemMetrics(94),contacts=Native.GetSystemMetrics(95);
        return new(contacts,(digitizer&0x3)!=0,(digitizer&0xC)!=0,"Windows digitizer capability detection. Raw Input touchpad mouse events may carry a zero source handle; unattributable events are never assigned to a user. Generic HID digitizers require device-specific report parsing. No exclusive touch routing is claimed.");
    }
}
/// <summary>Converts only an active KeyMate-aware user's key state, without reading global modifier state or logging text.</summary>
public sealed class UserTextTranslator
{
    private readonly byte[] state=new byte[256];
    private nint layout;
    private char? dead;
    private bool caps,number,capsHeld,numberHeld;
    public void Reset(){Array.Clear(state);dead=null;caps=number=capsHeld=numberHeld=false;}
    public string Translate(ushort virtualKey,ushort scanCode,ushort flags,IReadOnlyCollection<int> pressedKeys)
    {
        bool up=(flags&1)!=0;
        if(virtualKey==0x14){if(!up&&!capsHeld)caps=!caps;capsHeld=!up;}
        if(virtualKey==0x90){if(!up&&!numberHeld)number=!number;numberHeld=!up;}
        Array.Clear(state);foreach(int key in pressedKeys)if(key>=0&&key<256)state[key]=0x80;
        if(caps)state[0x14]|=1;if(number)state[0x90]|=1;
        if(pressedKeys.Contains(0xA0)||pressedKeys.Contains(0xA1)||pressedKeys.Contains(0x10))state[0x10]=0x80;
        if(pressedKeys.Contains(0xA2)||pressedKeys.Contains(0xA3)||pressedKeys.Contains(0x11))state[0x11]=0x80;
        if(pressedKeys.Contains(0xA4)||pressedKeys.Contains(0xA5)||pressedKeys.Contains(0x12))state[0x12]=0x80;
        if(up)return "";
        nint activeLayout=Native.GetKeyboardLayout(0);
        if(layout!=activeLayout){layout=activeLayout;dead=null;}
        var text=new StringBuilder(16);
        // Bit 2 requests no mutation of OS dead-key state (Windows 10 1607+).
        int count=Native.ToUnicodeEx(virtualKey,scanCode,state,text,text.Capacity,4,layout);
        if(count<0){if(text.Length>0){char next=text[0];if(dead==next){dead=null;return next.ToString();}dead=next;}return "";}
        if(count==0)return "";
        string result=text.ToString(0,Math.Min(count,text.Length));
        if(dead is not char accent)return result;
        dead=null;if(result==" ")return accent.ToString();
        char mark=accent switch {'`'=>'\u0300','\u00B4' or '\''=>'\u0301','^'=>'\u0302','~'=>'\u0303','\u00A8' or '"'=>'\u0308','\u00AF'=>'\u0304','\u02DA' or '\u00B0'=>'\u030A','\u00B8'=>'\u0327',_=>'\0'};
        return mark=='\0'?accent+result:(result+mark).Normalize(NormalizationForm.FormC);
    }
}
