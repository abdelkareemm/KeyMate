using System.IO;
using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Text.Json;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Interop;
using System.Windows.Threading;
using KeyMate.Windows;

internal static class Program
{
    [DllImport("user32.dll")] static extern nint GetForegroundWindow();
    [DllImport("user32.dll",EntryPoint="GetWindowLongPtrW")] static extern nint GetWindowLongPtr(nint hwnd,int index);
    [DllImport("user32.dll")] static extern uint GetRegisteredRawInputDevices([Out] Registration[]? data,ref uint count,uint size);
    [StructLayout(LayoutKind.Sequential)] struct Registration {public ushort Page,Usage;public uint Flags;public nint Target;}
    static readonly List<object> results=new();
    static int failures;
    static void Check(string test,bool passed,string detail=""){results.Add(new{test,passed,detail});Console.WriteLine($"{(passed?"PASS":"FAIL")} {test} {detail}");if(!passed)failures++;}
    [STAThread] static int Main()
    {
        var app=new Application{ShutdownMode=ShutdownMode.OnExplicitShutdown};
        using var service=new RawInputService();
        try {
            for(int i=0;i<10;i++){service.Start();Check($"raw-start-{i}",service.IsRunning);service.Stop();Check($"raw-stop-{i}",!service.IsRunning);}
            service.Start();var devices=service.Devices;
            Check("emergency-ctrl-alt-f11-registration",service.EmergencyShortcutRegistered);
            Check("enumeration",devices.All(d=>d.Id.Length==64&&d.Connected),$"{devices.Count} native raw devices, identities not printed.");
            Check("distinct-interface-identities",devices.Select(d=>d.Id).Distinct().Count()==devices.Count);
            uint count=0;GetRegisteredRawInputDevices(null,ref count,(uint)Marshal.SizeOf<Registration>());var reg=new Registration[count];GetRegisteredRawInputDevices(reg,ref count,(uint)Marshal.SizeOf<Registration>());
            Check("raw-default-preserves-native",reg.Where(r=>r.Page==1&&r.Usage is 2 or 6).All(r=>(r.Flags&0x30)==0));
            var foreground=GetForegroundWindow();
            using var overlay=new CursorOverlay();overlay.SetCursor("one",160,160,"#007AFF","User 1");overlay.SetCursor("two",420,240,"#059669","User 2");
            Pump(200);
            var own=DesktopWindows.Enumerate().Where(w=>w.ProcessId==Environment.ProcessId).ToArray();
            // Tool windows have no title, so inspect current application windows rather than enumerator filtering.
            var pointers=app.Windows.Cast<Window>().Where(w=>w.IsVisible&&w is not TestWindow).ToArray();
            Check("two-independent-overlay-windows",pointers.Length==2);
            Check("overlay-does-not-steal-focus",GetForegroundWindow()==foreground);
            Check("overlay-click-through-and-noactivate",pointers.All(w=>{long style=GetWindowLongPtr(new WindowInteropHelper(w).Handle,-20).ToInt64();return (style&0x08000020)==0x08000020;}));
            overlay.SetCursor("one",180,200,"#007AFF","User 1",click:true);Pump(50);
            overlay.HideAll();Check("overlay-emergency-hide",pointers.All(w=>!w.IsVisible));
            var target=new TestWindow();target.Show();Pump(150);
            var hwnd=new WindowInteropHelper(target).Handle;
            var window=DesktopWindows.Enumerate().Single(w=>w.Handle==hwnd);
            Check("window-enumeration-own-target",window.ProcessId==Environment.ProcessId&&window.Title=="KeyMate native verification");
            Check("workspace-native-placement",DesktopWindows.Move(window,90,90,500,300));Pump(100);
            var positioned=DesktopWindows.Enumerate().Single(w=>w.Handle==hwnd);
            Check("workspace-placement-roundtrip",positioned.Left==90&&positioned.Top==90&&positioned.Width==500&&positioned.Height==300);
            target.Button.Focus();Pump(50);
            var point=target.Button.PointToScreen(new Point(target.Button.ActualWidth/2,target.Button.ActualHeight/2));
            nint before=GetForegroundWindow();
            var inspection=RunWorker(()=>AutomationAdapter.InspectAt((int)point.X,(int)point.Y));
            Check("uia-control-inspection",inspection is {CanInvoke:true,IsPassword:false});
            var mismatch=RunWorker(()=>AutomationAdapter.ActAt((int)point.X,(int)point.Y,AutomationAction.Invoke,expectedTargetId:"stale"));
            Check("uia-stale-target-rejected",!mismatch.Success&&target.Clicks==0);
            var invoked=RunWorker(()=>AutomationAdapter.ActAt((int)point.X,(int)point.Y,AutomationAction.Invoke,expectedTargetId:inspection?.Id));Pump(50);
            Check("uia-explicit-invoke",invoked.Success&&target.Clicks==1,invoked.Message);
            Check("uia-no-focus-switch",GetForegroundWindow()==before);
            var workerInspection=RunWorker(()=>AutomationWorkerClient.RunAsync(new((int)point.X,(int)point.Y,"Inspect")).GetAwaiter().GetResult());
            Check("worker-inspection-redacted",workerInspection is {Success:true,Target.Name:"",Target.CanInvoke:true});
            var workerInvoke=RunWorker(()=>AutomationWorkerClient.RunAsync(new((int)point.X,(int)point.Y,"Invoke",ExpectedTargetId:workerInspection.Target?.Id)).GetAwaiter().GetResult());Pump(50);
            Check("worker-explicit-control-action",workerInvoke.Success&&target.Clicks==2);
            var rejected=RunWorker(()=>AutomationWorkerClient.RunAsync(new(-100000,-100000,"Inspect")).GetAwaiter().GetResult());
            Check("worker-offscreen-rejected",!rejected.Success);
            var shortDeadline=RunWorker(()=>AutomationWorkerClient.RunAsync(new((int)point.X,(int)point.Y,"Inspect"),TimeSpan.FromMilliseconds(1)).GetAwaiter().GetResult());
            Check("worker-timeout-recovery",!shortDeadline.Success);
            var first=new UserTextTranslator();var second=new UserTextTranslator();
            string upper=first.Translate(0x41,0x1E,0,new[]{0x10,0x41});string lower=second.Translate(0x41,0x1E,0,new[]{0x41});
            if(System.Globalization.CultureInfo.CurrentCulture.TwoLetterISOLanguageName=="en")Check("translation-modifier-isolation",upper=="A"&&lower=="a");
            Check("translation-keyup-produces-no-text",first.Translate(0x41,0x1E,1,Array.Empty<int>())=="");
            first.Reset();Check("translation-reset",first.Translate(0x41,0x1E,0,new[]{0x41})==lower);
            target.Close();Check("stale-window-placement-rejected",!DesktopWindows.Move(window,0,0,500,300));
            var bounds=DesktopWindows.GetVirtualBounds();Check("virtual-desktop-available",bounds.Width>0&&bounds.Height>0);
            var touch=PointerCapabilities.Detect();Check("touch-capability-query",touch.TouchContacts>=0);
            service.Stop();
        }catch(Exception ex){Check("native-suite-exception",false,ex.GetType().Name+": "+ex.Message);}
        Directory.CreateDirectory("artifacts");File.WriteAllText("artifacts/windows-native-tests.json",JsonSerializer.Serialize(new{utc=DateTimeOffset.UtcNow,failures,results,physicalVerification=false},new JsonSerializerOptions{WriteIndented=true}));
        app.Shutdown();return failures==0?0:1;
    }
    static void Pump(int ms){var frame=new DispatcherFrame();var t=new DispatcherTimer{Interval=TimeSpan.FromMilliseconds(ms)};t.Tick+=(_,_)=>{t.Stop();frame.Continue=false;};t.Start();Dispatcher.PushFrame(frame);}
    static T RunWorker<T>(Func<T> work){var task=Task.Run(work);var watch=Stopwatch.StartNew();while(!task.IsCompleted&&watch.Elapsed<TimeSpan.FromSeconds(10))Pump(15);if(!task.IsCompleted)throw new TimeoutException("UIA provider exceeded test deadline.");return task.GetAwaiter().GetResult();}
    sealed class TestWindow:Window {public Button Button=new(){Content="Verify explicit action",Margin=new Thickness(40)};public int Clicks;public TestWindow(){Title="KeyMate native verification";Width=500;Height=300;Content=Button;Button.Click+=(_,_)=>Clicks++;}}
}

