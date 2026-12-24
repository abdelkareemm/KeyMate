using KeyMate.Core;
using System.Diagnostics;
using System.Text.Json;

var failures = 0;
var passed = 0;
void Check(bool condition, string message) { if (!condition) throw new Exception(message); }
void Test(string name, Action action) { try { action(); passed++; Console.WriteLine($"PASS {name}"); } catch (Exception e) { failures++; Console.WriteLine($"FAIL {name}: {e.Message}"); } }
InputEngine Engine(out KeyMateConfig config) { config = KeyMateConfig.CreateDefault(); config.Assignments["keyboard-a"] = "user-1"; config.Assignments["mouse-a"] = "user-1"; config.Assignments["keyboard-b"] = "user-2"; config.Assignments["mouse-b"] = "user-2"; return new(config); }

Test("Shared desktop defaults", () => { var c = KeyMateConfig.CreateDefault(); c.Validate(); Check(c.Profiles.Count == 2 && c.Mode == OperatingMode.SharedDesktop && !c.OwnershipEnabled && c.Profiles.All(p => p.ShowCursor && !p.RestrictToWorkspace), "Default restrictions enabled"); });
Test("Stable identities and identical models", () => { Check(DeviceInfo.StableId("HID#a") == DeviceInfo.StableId("hid#A"), "Case normalization"); Check(DeviceInfo.StableId("HID#a") != DeviceInfo.StableId("HID#b"), "Identical device paths collapsed"); Check(DeviceInfo.StableId("port1#COL01", "SERIAL", "CONTAINER") == DeviceInfo.StableId("port2#COL01", "SERIAL", "CONTAINER"), "Serial identity changed across ports"); Check(DeviceInfo.StableId("port1#COL01", "SERIAL", "CONTAINER") != DeviceInfo.StableId("port1#COL02", "SERIAL", "CONTAINER"), "Composite collections merged"); });
Test("Modifier isolation", () => { var e = Engine(out _); e.Process(new("keyboard-a", InputKind.KeyDown, Code:160)); e.Process(new("keyboard-b", InputKind.KeyDown, Code:162)); Check(e.States["user-1"].Shift && !e.States["user-1"].Control && !e.States["user-2"].Shift && e.States["user-2"].Control, "Modifiers leaked"); });
Test("Same-user two keyboards reference-counted cleanup", () => { var e = Engine(out _); e.Assign("keyboard-b", "user-1"); e.Process(new("keyboard-a",InputKind.KeyDown,Code:160)); e.Process(new("keyboard-b",InputKind.KeyDown,Code:160)); e.Disconnect("keyboard-a"); Check(e.States["user-1"].Shift,"Other held key released"); e.Process(new("keyboard-b",InputKind.KeyUp,Code:160)); Check(!e.States["user-1"].Shift,"Stuck modifier"); });
Test("Mouse drag and button combinations isolated", () => { var e=Engine(out _); e.Process(new("mouse-a",InputKind.ButtonDown,Code:1)); e.Process(new("mouse-a",InputKind.ButtonDown,Code:4)); e.Process(new("mouse-b",InputKind.Move,30,40)); Check(e.States["user-1"].Dragging && e.States["user-1"].Buttons.Count==2 && !e.States["user-2"].Dragging && e.States["user-2"].X==30,"Mouse state leaked"); e.Disconnect("mouse-a"); Check(e.States["user-1"].Buttons.Count==0,"Stuck button"); });
Test("All keys including extended and repeats", () => { var e=Engine(out _); foreach(var k in new[]{13,9,91,112,37,96,176,165}) { e.Process(new("keyboard-a",InputKind.KeyDown,Code:k)); e.Process(new("keyboard-a",InputKind.KeyDown,Code:k)); } Check(e.States["user-1"].Keys.Count==8,"Repeats duplicate state"); e.Reset(); Check(e.States.Values.All(s=>s.Keys.Count==0),"Reset stuck key"); });
Test("Reassignment releases previous owner", () => { var e=Engine(out _); e.Process(new("keyboard-a",InputKind.KeyDown,Code:17)); e.Assign("keyboard-a","user-2"); Check(!e.States["user-1"].Control,"Reassignment leaked modifier"); Check(!e.States["user-2"].Control,"New owner inherited state"); });
Test("Negative monitor coordinates and workspace opt-in", () => { var e=Engine(out var c); e.DesktopBounds=new(-1920,-1080,3840,2160); e.Process(new("mouse-a",InputKind.AbsoluteMove,-1600,-900)); Check(e.States["user-1"].X==-1600,"Negative coordinates lost"); c.Profiles[0].Workspace=new(0,0,960,1080); c.Profiles[0].RestrictToWorkspace=true; e.Process(new("mouse-a",InputKind.Move,-5,-5)); Check(e.States["user-1"].X==0 && e.States["user-1"].Y==0,"Boundary violation"); e.Process(new("mouse-b",InputKind.AbsoluteMove,-1500,-100)); Check(e.States["user-2"].X==-1500,"Other user restricted"); });
Test("Scroll directions and sensitivities", () => { var e=Engine(out var c); c.Profiles[0].Sensitivity=2; c.Profiles[0].ScrollSpeed=.5; e.Process(new("mouse-a",InputKind.Move,5,6)); e.Process(new("mouse-a",InputKind.Scroll,Value:120)); e.Process(new("mouse-a",InputKind.HorizontalScroll,Value:-120)); var s=e.States["user-1"]; Check(s.X==10&&s.Y==12&&s.VerticalScroll==60&&s.HorizontalScroll==-60,"Scale incorrect"); });
Test("Double click state per user", () => { var e=Engine(out _); var t=Stopwatch.GetTimestamp(); e.Process(new("mouse-a",InputKind.ButtonDown,Code:1,Timestamp:t)); e.Process(new("mouse-a",InputKind.ButtonUp,Code:1,Timestamp:t)); e.Process(new("mouse-a",InputKind.ButtonDown,Code:1,Timestamp:t+Stopwatch.Frequency/10)); Check(e.States["user-1"].ClickCount==2 && e.States["user-2"].ClickCount==0,"Double click merged"); });
Test("Touch contact lifecycle by source", () => { var e=Engine(out _); e.Assign("touch-a","user-1"); e.Assign("touch-b","user-1"); e.Process(new("touch-a",InputKind.TouchDown,1,2,ContactId:1)); e.Process(new("touch-b",InputKind.TouchDown,3,4,ContactId:1)); Check(e.States["user-1"].Touches.Count==2,"Contact IDs collided"); e.Disconnect("touch-a"); Check(e.States["user-1"].Touches.Count==1,"Wrong contacts removed"); e.Process(new("touch-b",InputKind.TouchUp,ContactId:1)); Check(e.States["user-1"].Touches.Count==0,"Stuck touch"); });
Test("Feedback loops and malformed events rejected", () => { var e=Engine(out _); Check(!e.Process(new("mouse-a",InputKind.Move,1,2,Synthetic:true)),"Synthetic loop accepted"); Check(!e.Process(new("unknown",InputKind.KeyDown,Code:13)),"Unknown source accepted"); Check(!e.Process(new("mouse-a",InputKind.Move,double.NaN,1)),"NaN accepted"); Check(!e.Process(new("keyboard-a",InputKind.KeyDown,Code:99999)),"Invalid key accepted"); Check(e.Sequence==0,"Rejected event changed sequence"); });
Test("Conflict leases only block same object", () => { var m=new ConflictManager(); var now=DateTimeOffset.UtcNow; Check(m.TryAcquire("window1/field1","u1",now,TimeSpan.FromSeconds(1)),"Acquire failed"); Check(!m.TryAcquire("window1/field1","u2",now,TimeSpan.FromSeconds(1)),"Conflict allowed"); Check(m.TryAcquire("window1/field2","u2",now,TimeSpan.FromSeconds(1)),"Whole app locked"); Check(m.TryAcquire("window1/field1","u2",now.AddSeconds(2),TimeSpan.FromSeconds(1)),"Expired lease blocked"); m.Release("window1/field1","u1"); Check(m.Owner("window1/field1",now.AddSeconds(2))=="u2","Nonowner released lease"); m.ReleaseUser("u2"); Check(m.Owner("window1/field1",now.AddSeconds(2)) is null,"User cleanup failed"); });
Test("Clipboard sharing needs approval and remains memory-only", () => { var c=new LogicalClipboard(); c.Set("u1","test"); Check(!c.Transfer("u1","u2",true),"Sharing enabled by default"); c.SharingEnabled=true; Check(!c.Transfer("u1","u2",false),"Approval ignored"); Check(c.Transfer("u1","u2",true)&&c.Get("u2")=="test","Transfer failed"); c.Clear(); Check(c.Get("u1") is null,"Clear failed"); });
Test("Optional ownership transfer and stale window reuse",()=> {var manager=new WindowOwnershipManager();var w=new WindowIdentity(123,42,100);Check(manager.Claim(w,"u1"),"Claim failed");Check(manager.CanInteract(w,"u2"),"Ownership enforced by default");manager.Enabled=true;Check(!manager.CanInteract(w,"u2"),"Owner ignored");Check(!manager.Update(w,"u2",new("u2",false)),"Nonowner transfer allowed");Check(manager.Update(w,"u1",new("u2",false)),"Transfer failed");Check(manager.Update(w,"u2",new("u2",false,Locked:true)),"Lock failed");Check(!manager.Release(w,"u2"),"Locked window released");Check(manager.Unlock(w,"u2"),"Owner unlock failed");var reused=new WindowIdentity(123,43,200);Check(manager.CanInteract(reused,"u1"),"HWND reuse inherited owner");manager.Prune([reused]);Check(manager.Get(w).OwnerId is null,"Stale window retained");});
Test("Odd monitor splits preserve all pixels",()=> {var regions=WorkspaceLayouts.VerticalSplit(new(-1920,0,1921,1080),3);Check(regions.Count==3&&regions.Sum(r=>r.Width)==1921,"Split lost pixels");Check(regions[0].X==-1920&&regions[1].X==regions[0].X+regions[0].Width&&regions[2].X+regions[2].Width==1,"Split gap or overlap");});

var temp=Path.Combine(Path.GetTempPath(),"KeyMate-core-tests-"+Guid.NewGuid().ToString("N")); Directory.CreateDirectory(temp);
try
{
    Test("Atomic persistence backup and restart",()=> { var store=new ConfigStore(Path.Combine(temp,"config.json")); var c=KeyMateConfig.CreateDefault(); store.Save(c); c.Profiles[0].Name="Changed"; store.Save(c); Check(store.Load().Profiles[0].Name=="Changed","Restart lost profile"); Check(File.Exists(store.Path+".bak"),"Missing backup"); File.WriteAllText(store.Path,"{ corrupt"); var recovered=store.Load(); Check(recovered.Profiles[0].Name=="User 1" && store.LastRecoveryMessage is not null,"Backup recovery failed"); store.Save(recovered); Check(Directory.GetFiles(temp,"*.corrupt-*").Length==1,"Corrupt original lost"); });
    Test("Malformed import preserves working configuration",()=> { var store=new ConfigStore(Path.Combine(temp,"import.json")); store.Save(KeyMateConfig.CreateDefault()); var original=File.ReadAllText(store.Path); var malformed=Path.Combine(temp,"bad.json"); File.WriteAllText(malformed,"{\"Profiles\":null}"); try { store.Import(malformed); throw new Exception("Malformed import accepted"); } catch(InvalidDataException){} Check(File.ReadAllText(store.Path)==original,"Working config overwritten"); });
    Test("Version migration and future-version recovery",()=> { var p=Path.Combine(temp,"migration.json"); var json=JsonSerializer.Serialize(KeyMateConfig.CreateDefault(),ConfigStore.JsonOptions).Replace($"\"SchemaVersion\": {KeyMateConfig.CurrentSchemaVersion}","\"SchemaVersion\": 1"); Check(json.Contains("\"SchemaVersion\": 1"),"Fixture not downgraded"); File.WriteAllText(p,json); var c=new ConfigStore(p).Load(); Check(c.SchemaVersion==KeyMateConfig.CurrentSchemaVersion&&c.Profiles.Count==2,"Migration failed"); File.WriteAllText(p,"{\"SchemaVersion\":999}"); var store=new ConfigStore(p); store.Load(); Check(store.LastRecoveryMessage is not null&&File.ReadAllText(p).Contains("999"),"Future config overwritten"); });
    Test("Config validation rejects privilege and geometry mistakes",()=> { foreach(var mutate in new Action<KeyMateConfig>[] { c=>c.Profiles.Add(c.Profiles[0]), c=>c.Assignments["d"]="ghost", c=>c.Profiles[0].Sensitivity=double.NaN, c=>c.Profiles[0].Color="red", c=>c.Profiles[0].RestrictToWorkspace=true,c=>c.Profiles[0].Workspace=new(0,0,-1,5) }) {var c=KeyMateConfig.CreateDefault(); mutate(c); try {c.Validate();throw new Exception("Invalid config accepted");}catch(InvalidDataException){}} });
    Test("Import/export roundtrip",()=> {var store=new ConfigStore(Path.Combine(temp,"roundtrip.json"));var c=KeyMateConfig.CreateDefault(); c.Assignments["ABC"]="user-2"; store.Export(c,Path.Combine(temp,"export.json"));var result=store.Import(Path.Combine(temp,"export.json"));Check(result.Assignments["abc"]=="user-2","Assignment comparer lost");});
}
finally { Directory.Delete(temp,true); }
Test("Repeated activation/reconnect stress",()=> {var e=Engine(out _);for(var i=0;i<10000;i++){e.Process(new("keyboard-a",InputKind.KeyDown,Code:160));e.Process(new("mouse-a",InputKind.ButtonDown,Code:1));e.Disconnect("keyboard-a");e.Disconnect("mouse-a");if(i%10==0)e.Reset();}Check(e.States.Values.All(s=>s.Keys.Count==0&&s.Buttons.Count==0),"Stress stuck state");});
Test("Mixed simultaneous streams preserve deterministic order",()=> {var e=Engine(out _);for(var i=0;i<100000;i++){e.Process(new("mouse-a",InputKind.Move,1,0));e.Process(new("keyboard-b",InputKind.KeyDown,Code:65));e.Process(new("mouse-b",InputKind.Move,0,1));e.Process(new("keyboard-a",InputKind.KeyDown,Code:160));e.Process(new("keyboard-b",InputKind.KeyUp,Code:65));e.Process(new("keyboard-a",InputKind.KeyUp,Code:160));}Check(e.Sequence==600000&&e.IgnoredEvents==0&&e.States["user-1"].X==100000&&e.States["user-2"].Y==100000,"Stream ordering or loss");Check(e.States.Values.All(s=>s.Keys.Count==0),"Mixed stream stuck key");});
Test("Overflow input rejected without poisoning state",()=> {var e=Engine(out var c);c.Profiles[0].Sensitivity=20;Check(!e.Process(new("mouse-a",InputKind.Move,double.MaxValue,0)),"Overflow accepted");Check(e.States["user-1"].X==0,"State poisoned");});
Test("Position reset uses validated monitor and workspace bounds",()=>{var e=Engine(out var c);e.DesktopBounds=new(-100,0,200,100);e.SetPosition("user-1",1000,-50);Check(e.States["user-1"].X==99&&e.States["user-1"].Y==0,"Desktop clamp failed");c.Profiles[0].RestrictToWorkspace=true;c.Profiles[0].Workspace=new(-50,20,40,40);e.SetPosition("user-1",100,100);Check(e.States["user-1"].X==-11&&e.States["user-1"].Y==59,"Workspace clamp failed");try{e.SetPosition("user-1",double.NaN,0);throw new Exception("Nonfinite accepted");}catch(ArgumentOutOfRangeException){} });
Test("Touch lifecycle rejects stray moves and bounds contacts",()=>{var e=Engine(out _);Check(!e.Process(new("mouse-a",InputKind.TouchMove,ContactId:7)),"Stray move accepted");for(var i=0;i<128;i++)Check(e.Process(new("mouse-a",InputKind.TouchDown,ContactId:i)),"Valid contact rejected");Check(!e.Process(new("mouse-a",InputKind.TouchDown,ContactId:129)),"Unbounded contacts accepted");e.Reset();Check(e.States["user-1"].Touches.Count==0,"Touch reset failed");});

// ---- Collaboration policy (masterprompt §8, §14, §15, §17, §18, §19, §26) ----
var temp2=Path.Combine(Path.GetTempPath(),"KeyMate-core-tests2-"+Guid.NewGuid().ToString("N")); Directory.CreateDirectory(temp2);
try
{
    Test("Schema v2 to v3 migration captures workspaces and preserves original",()=>{
        var c=KeyMateConfig.CreateDefault(); c.Profiles[0].Workspace=new(0,0,960,1080); c.Profiles[0].RestrictToWorkspace=true; c.Profiles[0].MonitorId="MON1";
        var node=System.Text.Json.Nodes.JsonNode.Parse(JsonSerializer.Serialize(c,ConfigStore.JsonOptions))!.AsObject();
        foreach(var k in new[]{"ConflictPolicy","ClipboardMode","SavedLayouts","ActiveLayout"}) node.Remove(k);
        node["SchemaVersion"]=2; var p=Path.Combine(temp2,"v2.json"); File.WriteAllText(p,node.ToJsonString());
        var store=new ConfigStore(p); var m=store.Load();
        Check(m.SchemaVersion==3&&m.ConflictPolicy==ConflictPolicy.FirstInteraction&&m.ClipboardMode==ClipboardMode.SharedSystem,"Defaults not applied");
        Check(m.SavedLayouts.Count==1&&m.ActiveLayout=="Migrated layout"&&m.SavedLayouts[0].Assignments.Single().UserId=="user-1"&&m.SavedLayouts[0].Assignments[0].Restricted&&m.SavedLayouts[0].Assignments[0].MonitorId=="MON1","Workspace not migrated");
        Check(m.Profiles[0].Workspace==new RectD(0,0,960,1080)&&m.Profiles[0].RestrictToWorkspace,"Profile workspace lost");
        Check(File.Exists(p+".v2.bak")&&File.ReadAllText(p+".v2.bak").Contains("\"SchemaVersion\":2"),"Pre-migration file not preserved");
        Check(store.LastRecoveryMessage!.Contains("version 2"),"Migration not reported");
        store.Save(m); var again=new ConfigStore(p); var reloaded=again.Load(); Check(again.LastRecoveryMessage is null&&reloaded.SavedLayouts.Count==1,"Saved v3 not stable");
        var v2plain=JsonSerializer.Serialize(KeyMateConfig.CreateDefault(),ConfigStore.JsonOptions).Replace("\"SchemaVersion\": 3","\"SchemaVersion\": 2"); var p2=Path.Combine(temp2,"v2plain.json"); File.WriteAllText(p2,v2plain);
        Check(new ConfigStore(p2).Load().SavedLayouts.Count==0,"Layout invented for config without workspaces");
    });
    Test("Saved layout persistence roundtrip",()=>{
        var store=new ConfigStore(Path.Combine(temp2,"layouts.json")); var c=KeyMateConfig.CreateDefault();
        var mons=new[]{new MonitorInfo("A",new(0,0,1920,1080),true),new MonitorInfo("B",new(1920,0,1280,1024),false)};
        c.SavedLayouts.Add(WorkspacePresets.Build(WorkspacePreset.OnePerMonitor,c.Profiles.Select(p=>p.Id).ToList(),mons,name:"Desk")); c.ActiveLayout="Desk"; c.ConflictPolicy=ConflictPolicy.OwnerPriority; c.ClipboardMode=ClipboardMode.PerUserLogical;
        store.Save(c); var r=store.Load(); Check(r.ActiveLayout=="Desk"&&r.SavedLayouts[0].Assignments[1].MonitorId=="B"&&r.ConflictPolicy==ConflictPolicy.OwnerPriority&&r.ClipboardMode==ClipboardMode.PerUserLogical,"Layout roundtrip lost data");
    });
}
finally { Directory.Delete(temp2,true); }
Test("Config validation rejects bad layouts and policies",()=>{
    var mons=new[]{new MonitorInfo("A",new(0,0,1920,1080),true)};
    foreach(var mutate in new Action<KeyMateConfig>[]{
        c=>c.ActiveLayout="missing",
        c=>c.SavedLayouts.Add(new(){Name="x",Assignments=[new(){UserId="ghost",Region=new(0,0,10,10)}]}),
        c=>c.SavedLayouts.Add(new(){Name="x",Assignments=[new(){UserId="user-1",Region=new(0,0,0,10)}]}),
        c=>{c.SavedLayouts.Add(new(){Name="Dup"});c.SavedLayouts.Add(new(){Name="dup"});},
        c=>c.ConflictPolicy=(ConflictPolicy)99, c=>c.ClipboardMode=(ClipboardMode)99, c=>c.SavedLayouts=null! })
    { var c=KeyMateConfig.CreateDefault(); mutate(c); try{c.Validate(); throw new Exception("Invalid config accepted");}catch(InvalidDataException){} }
    var ok=KeyMateConfig.CreateDefault(); ok.SavedLayouts.Add(WorkspacePresets.Build(WorkspacePreset.SideBySide,["user-1","user-2"],mons)); ok.ActiveLayout="SIDEBYSIDE"; ok.Validate();
});
Test("Shortcut parsing normalizes and rejects malformed chords",()=>{
    Check(ShortcutChord.TryParse(" ctrl + alt + f6 ",out var a)&&a.ToString()=="Ctrl+Alt+F6","Normalization");
    Check(ShortcutChord.TryParse("Shift+Control+a",out var b)&&b.ToString()=="Ctrl+Shift+A","Modifier order");
    Check(ShortcutChord.TryParse("Win+L",out var w)&&ShortcutPolicy.IsWindowsGlobal(w),"Win+L global");
    Check(ShortcutChord.TryParse("Ctrl+PgDn",out var pg)&&pg.Key=="PageDown","Named key alias");
    foreach(var bad in new[]{"","Ctrl","Ctrl+","Ctrl+Ctrl+A","A+B","F25","Ctrl+Alt+Foo","A+Ctrl",new string('x',200)}) Check(!ShortcutChord.TryParse(bad,out _),"Accepted "+bad);
});
Test("Shortcut conflicts detected per user and across Windows",()=>{
    var c=KeyMateConfig.CreateDefault();
    c.Profiles[0].Shortcuts["Ctrl+Alt+F6"]="identify"; c.Profiles[0].Shortcuts["ctrl+alt+f6"]="dup"; c.Profiles[0].Shortcuts["Ctrl+Alt+F11"]="x"; c.Profiles[0].Shortcuts["Win+D"]="x"; c.Profiles[0].Shortcuts["Alt+Tab"]="x"; c.Profiles[0].Shortcuts["Ctrl+C"]="x"; c.Profiles[0].Shortcuts["Q"]="x"; c.Profiles[0].Shortcuts["nonsense"]="x";
    c.Profiles[1].Shortcuts["Ctrl+Alt+F6"]="identify";
    var issues=ShortcutPolicy.Validate(c.Profiles);
    bool Has(string s,ShortcutIssueSeverity sev,string? u="user-1")=>issues.Any(i=>i.Shortcut==s&&i.Severity==sev&&i.UserId==u);
    Check(Has("Ctrl+Alt+F6",ShortcutIssueSeverity.Error),"Duplicate after normalization missed");
    Check(Has("Ctrl+Alt+F11",ShortcutIssueSeverity.Error),"Emergency chord assignable");
    Check(Has("Win+D",ShortcutIssueSeverity.Error)&&Has("Alt+Tab",ShortcutIssueSeverity.Error),"Windows global allowed");
    Check(Has("Ctrl+C",ShortcutIssueSeverity.Warning)&&Has("Q",ShortcutIssueSeverity.Warning)&&Has("nonsense",ShortcutIssueSeverity.Error),"Warnings missing");
    Check(Has("Ctrl+Alt+F6",ShortcutIssueSeverity.Info,null),"Cross-user reuse not surfaced");
    Check(!issues.Any(i=>i.UserId=="user-2"),"Legal per-user shortcut flagged");
});
Test("Action scope classification",()=>{
    ActionScope S(string s){Check(ShortcutChord.TryParse(s,out var c),"parse "+s);return ShortcutPolicy.Classify(c);}
    Check(S("Alt+F4")==ActionScope.Destructive&&S("Win+L")==ActionScope.Destructive&&S("Shift+Delete")==ActionScope.Destructive,"Destructive");
    Check(S("Win+E")==ActionScope.GlobalSystem&&S("Alt+Tab")==ActionScope.GlobalSystem,"Global");
    Check(S("Ctrl+B")==ActionScope.SharedApplication&&S("A")==ActionScope.Local,"Local");
});
Test("Conflict arbiter first-interaction with timeout and request-control",()=>{
    var t0=DateTimeOffset.UnixEpoch; var arb=new ConflictArbiter(ConflictPolicy.FirstInteraction,TimeSpan.FromMilliseconds(1000)); var notified=new List<ControlRequest>(); arb.ControlRequested+=notified.Add;
    Check(arb.Request("slider","u1",t0).Granted,"First denied");
    var d=arb.Request("slider","u2",t0.AddMilliseconds(500)); Check(!d.Granted&&d.HolderId=="u1"&&notified.Count==1&&arb.PendingRequests.Count==1,"Conflict not arbitrated");
    arb.Request("slider","u2",t0.AddMilliseconds(600)); Check(notified.Count==1,"Duplicate request notification");
    Check(arb.Request("slider","u1",t0.AddMilliseconds(900)).Granted,"Holder renewal denied");
    Check(!arb.Request("slider","u2",t0.AddMilliseconds(1800)).Granted,"Renewal ignored");
    Check(arb.Request("slider","u2",t0.AddMilliseconds(2000)).Granted&&arb.PendingRequests.Count==0,"Expired lease not reclaimed");
    Check(arb.Request("other","u1",t0.AddMilliseconds(2000)).Granted,"Independent resources coupled");
});
Test("Conflict arbiter owner priority, handoff and shared policies",()=>{
    var t0=DateTimeOffset.UnixEpoch;
    var owner=new ConflictArbiter(ConflictPolicy.OwnerPriority); owner.Request("win","guest",t0);
    Check(owner.Request("win","alice",t0,ownerId:"alice").Granted,"Owner not prioritized");
    Check(!owner.Request("win","guest",t0,ownerId:"alice").Granted,"Guest preempted owner");
    var dz=owner.Request("win","alice",t0,ActionScope.Destructive,"alice"); Check(dz.Granted&&dz.RequiresConfirmation,"Owner destructive action must require confirmation");
    var hand=new ConflictArbiter(ConflictPolicy.ExplicitHandoff,TimeSpan.FromMilliseconds(10)); hand.Request("doc","u1",t0);
    Check(!hand.Request("doc","u2",t0.AddHours(1)).Granted,"Handoff lease expired by time");
    Check(!hand.Handoff("doc","u2","u2",t0),"Non-holder handed off");
    Check(hand.Handoff("doc","u1","u2",t0)&&hand.Holder("doc",t0)=="u2"&&hand.PendingRequests.Count==0,"Handoff failed");
    hand.ReleaseUser("u2"); Check(hand.Holder("doc",t0) is null,"ReleaseUser kept lease");
    var shared=new ConflictArbiter(ConflictPolicy.Shared); Check(shared.Request("x","u1",t0).Granted&&shared.Request("x","u2",t0).Granted,"Shared blocked");
    Check(shared.Request("os","u1",t0,ActionScope.GlobalSystem).Granted&&!shared.Request("os","u2",t0,ActionScope.GlobalSystem).Granted,"Global action not exclusive");
    var del=shared.Request("del","u1",t0,ActionScope.Destructive); Check(del.Granted&&del.RequiresConfirmation,"Destructive needs confirmation");
});
Test("Clipboard modes and approval flow",()=>{
    var sys=new ClipboardBroker(); Check(sys.Copy("u1","a")==ClipboardTarget.SystemClipboard&&sys.Paste("u1") is null&&sys.RequestTransfer("u1","u2") is null,"Shared system mode");
    var per=new ClipboardBroker(ClipboardMode.PerUserLogical); Check(per.Copy("u1","one")==ClipboardTarget.LogicalClipboard&&per.Copy("u2","two")==ClipboardTarget.LogicalClipboard,"Logical copy");
    Check(per.Paste("u1")=="one"&&per.Paste("u2")=="two","Per-user isolation");
    var req=per.RequestTransfer("u1","u2")!; Check(!per.Approve(req.Id,"u1"),"Sender approved own transfer"); Check(per.Paste("u2")=="two","Transferred without approval");
    Check(per.Approve(req.Id,"u2")&&per.Paste("u2")=="one"&&per.PendingTransfers.Count==0,"Approved transfer failed");
    var r2=per.RequestTransfer("u2","u1")!; Check(per.Deny(r2.Id)&&!per.Approve(r2.Id,"u1"),"Denied transfer applied");
    var exp=new ClipboardBroker(ClipboardMode.ExplicitCommands); Check(exp.Copy("u1","x")==ClipboardTarget.Rejected&&exp.CopyExplicit("u1","x")&&exp.Paste("u1")=="x","Explicit mode");
    var off=new ClipboardBroker(ClipboardMode.Disabled); Check(off.Copy("u1","x")==ClipboardTarget.Rejected&&!off.CopyExplicit("u1","x")&&off.Paste("u1") is null,"Disabled mode leaked");
    per.Clear(); Check(per.Paste("u1") is null,"Clear failed");
});
Test("Workspace presets cover single and multi-monitor setups",()=>{
    var one=new[]{new MonitorInfo("A",new(0,0,1920,1080),true)};
    var two=new[]{new MonitorInfo("B",new(1920,0,1280,1024),false),new MonitorInfo("A",new(0,0,1920,1080),true)};
    var three=two.Append(new MonitorInfo("C",new(-1024,0,1024,768),false)).ToArray();
    string[] users2=["u1","u2"], users3=["u1","u2","u3"];
    var shared=WorkspacePresets.Build(WorkspacePreset.Shared,users2,two); Check(shared.Assignments.All(a=>a.Region==new RectD(0,0,3200,1080)&&!a.Restricted),"Shared");
    var sbs=WorkspacePresets.Build(WorkspacePreset.SideBySide,users2,one); Check(sbs.Assignments[0].Region==new RectD(0,0,960,1080)&&sbs.Assignments[1].Region==new RectD(960,0,960,1080)&&sbs.Assignments.All(a=>!a.Restricted),"Side by side (restriction must stay opt-in)");
    var tb=WorkspacePresets.Build(WorkspacePreset.TopBottom,users2,one,restrict:true); Check(tb.Assignments[1].Region==new RectD(0,540,1920,540)&&tb.Assignments.All(a=>a.Restricted),"Top/bottom");
    var pm=WorkspacePresets.Build(WorkspacePreset.OnePerMonitor,users2,two); Check(pm.Assignments[0].MonitorId=="A"&&pm.Assignments[1].MonitorId=="B"&&pm.Assignments[1].Region==two[0].Bounds,"Primary first ordering");
    var pm3=WorkspacePresets.Build(WorkspacePreset.OnePerMonitor,users3,three); Check(pm3.Assignments.Select(a=>a.MonitorId).Distinct().Count()==3,"Three monitors three users");
    var crowd=WorkspacePresets.Build(WorkspacePreset.OnePerMonitor,users3,one); Check(crowd.Assignments.Count==3&&crowd.Assignments.Sum(a=>a.Region.Width)==1920,"Users beyond monitors not split");
    var sp=WorkspacePresets.Build(WorkspacePreset.SharedPrimary,users2,two); Check(sp.Assignments.All(a=>a.MonitorId=="A"),"Shared primary");
    var pa=WorkspacePresets.Build(WorkspacePreset.PresenterAudience,users3,two); Check(pa.Assignments[0].MonitorId is null&&pa.Assignments.Skip(1).All(a=>a.MonitorId=="B"),"Presenter/audience");
    var c=KeyMateConfig.CreateDefault(); WorkspacePresets.Apply(c,WorkspacePresets.Build(WorkspacePreset.SideBySide,["user-1","user-2","ghost"],one,restrict:true)); c.Validate(); Check(c.Profiles[1].Workspace==new RectD(640,0,640,1080)&&c.Profiles[1].RestrictToWorkspace,"Apply");
    try{WorkspacePresets.Build(WorkspacePreset.Custom,users2,one);throw new Exception("Custom built");}catch(ArgumentException){}
});
Test("Layouts survive monitor reconnection and resolution change",()=>{
    var two=new[]{new MonitorInfo("A",new(0,0,1920,1080),true),new MonitorInfo("B",new(1920,0,1280,1024),false)};
    var saved=WorkspacePresets.Build(WorkspacePreset.OnePerMonitor,["u1","u2"],two,restrict:true);
    var same=WorkspacePresets.Reconcile(saved,two); Check(same.Assignments.All(a=>!a.Fallback)&&same.Assignments[1].Region==saved.Assignments[1].Region,"Identity reconcile changed layout");
    var onlyA=WorkspacePresets.Reconcile(saved,[two[0]]); Check(onlyA.Assignments[1].Fallback&&onlyA.Assignments[1].MonitorId=="A"&&onlyA.Assignments[1].Region==two[0].Bounds,"Disconnected monitor not mapped to primary");
    var back=WorkspacePresets.Reconcile(saved,two); Check(back.Assignments[1].MonitorId=="B"&&!back.Assignments[1].Fallback,"Reconnected monitor not restored");
    var hidpi=WorkspacePresets.Reconcile(WorkspacePresets.Build(WorkspacePreset.SideBySide,["u1","u2"],[two[0]]),[new MonitorInfo("A",new(0,0,3840,2160),true)]);
    Check(hidpi.Assignments[1].Region==new RectD(1920,0,1920,2160),"Resolution change not rescaled");
});
Test("Application rules: matching, auto-ownership, locks, compatibility",()=>{
    var c=KeyMateConfig.CreateDefault();
    c.ApplicationRules.Add(new(){Executable="notepad.exe",Shared=false,OwnerId=null});
    c.ApplicationRules.Add(new(){Executable=@"C:\Tools\notepad.exe",OwnerId="user-2",Locked=true});
    c.ApplicationRules.Add(new(){Executable="mspaint.exe",Shared=true,Backend="TargetableWithLimitations"});
    c.Validate();
    Check(ApplicationRuleResolver.Match(c.ApplicationRules,@"c:\tools\NOTEPAD.EXE")!.OwnerId=="user-2","Full path must win");
    Check(ApplicationRuleResolver.Match(c.ApplicationRules,@"C:\Windows\notepad.exe")!.OwnerId is null,"File name match");
    Check(ApplicationRuleResolver.Match(c.ApplicationRules,@"C:\x\calc.exe") is null,"Spurious match");
    Check(ApplicationRuleResolver.OwnerForNewWindow(c,@"C:\Windows\notepad.exe","user-1") is null,"Auto-ownership while ownership disabled");
    Check(ApplicationRuleResolver.CanInteract(c,@"C:\Tools\notepad.exe","user-1"),"Lock enforced while ownership disabled (shared default)");
    c.OwnershipEnabled=true;
    Check(ApplicationRuleResolver.OwnerForNewWindow(c,@"C:\Windows\notepad.exe","user-1")=="user-1","Launching user not auto-assigned");
    Check(ApplicationRuleResolver.OwnerForNewWindow(c,@"C:\Tools\notepad.exe","user-1")=="user-2","Rule owner ignored");
    Check(ApplicationRuleResolver.OwnerForNewWindow(c,@"C:\x\mspaint.exe","user-1") is null,"Shared app got owner");
    Check(!ApplicationRuleResolver.CanInteract(c,@"C:\Tools\notepad.exe","user-1")&&ApplicationRuleResolver.CanInteract(c,@"C:\Tools\notepad.exe","user-2"),"Lock");
    Check(ApplicationRuleResolver.Compatibility(c,@"C:\x\mspaint.exe")==CompatibilityLevel.TargetableWithLimitations,"Backend level");
    c.CompatibilityOverrides["mspaint.exe"]=CompatibilityLevel.MonitorOnly; Check(ApplicationRuleResolver.Compatibility(c,@"C:\x\mspaint.exe")==CompatibilityLevel.MonitorOnly,"Override");
});
Test("Color palettes: defaults, high contrast and next color",()=>{
    Check(ColorPalettes.Standard.SequenceEqual(new[]{"#168BFF","#00A875","#9868E8","#F18A30","#E85AA6","#00B7CA"}),"Default colors changed");
    Check(ColorPalettes.HighContrast.All(h=>ColorPalettes.ContrastRatio(h,"#FFFFFF")>=4.5),"High contrast palette below 4.5:1 on white");
    Check(Math.Abs(ColorPalettes.ContrastRatio("#000000","#FFFFFF")-21)<1e-9,"Contrast formula");
    foreach(var p in new[]{ColorPalettes.Standard,ColorPalettes.HighContrast,ColorPalettes.ColorBlindSafe}) Check(p.Distinct(StringComparer.OrdinalIgnoreCase).Count()==6,"Palette duplicates");
    var c=KeyMateConfig.CreateDefault(); Check(ColorPalettes.NextColor(c.Profiles)=="#9868E8","Next color");
    try{ColorPalettes.RelativeLuminance("red");throw new Exception("Bad color accepted");}catch(ArgumentException){}
});
Test("Profile export/import with collision handling and rollback",()=>{
    var src=KeyMateConfig.CreateDefault(); src.Profiles[0].DisplayName="Alice"; src.Profiles[0].Shortcuts["Ctrl+Alt+F6"]="identify";
    var json=ProfilePortability.Export(src.Profiles[0]);
    var dst=KeyMateConfig.CreateDefault(); var added=ProfilePortability.Import(dst,json);
    Check(dst.Profiles.Count==3&&added.Id=="user-3"&&added.DisplayName=="Alice"&&added.Shortcuts["Ctrl+Alt+F6"]=="identify","Import with new id");
    var replaced=ProfilePortability.Import(dst,json,replaceExisting:true); Check(dst.Profiles.Count==3&&dst.Profiles[0].DisplayName=="Alice","Replace");
    var before=dst.Profiles.Count;
    foreach(var bad in new[]{"{}","not json","{\"Format\":\"keymate-profile\",\"Version\":9,\"Profile\":{}}",json.Replace("#168BFF","red")})
    { try{ProfilePortability.Import(dst,bad);throw new Exception("Bad profile accepted: "+bad);}catch(InvalidDataException){} }
    Check(dst.Profiles.Count==before,"Failed import mutated config"); dst.Validate();
});

var benchmarkRows=new List<object>();
foreach(var count in new[]{1,2,4})
{
    var c=KeyMateConfig.CreateDefault(); while(c.Profiles.Count<count)c.Profiles.Add(new(){Id="user-"+(c.Profiles.Count+1),Name="Extra",DisplayName="Extra"});
    for(var i=0;i<count;i++)c.Assignments["d"+i]=c.Profiles[i].Id;
    var e=new InputEngine(c); var events=new InputEvent[count];for(var i=0;i<count;i++)events[i]=new("d"+i,InputKind.Move,.01,-.01);
    for(var i=0;i<10000;i++)e.Process(events[i%count]);
    const int samples=20000; const int batch=50; var latencies=new double[samples]; var cpu=Process.GetCurrentProcess().TotalProcessorTime;var allocation=GC.GetAllocatedBytesForCurrentThread();var total=Stopwatch.StartNew();
    for(var sample=0;sample<samples;sample++){var begin=Stopwatch.GetTimestamp();for(var i=0;i<batch;i++)e.Process(events[(sample+i)%count]);latencies[sample]=Stopwatch.GetElapsedTime(begin).TotalMicroseconds/batch;}
    total.Stop();var allocated=GC.GetAllocatedBytesForCurrentThread()-allocation;var cpuMs=(Process.GetCurrentProcess().TotalProcessorTime-cpu).TotalMilliseconds;Array.Sort(latencies);
    var row=new{Users=count,Events=samples*batch,ElapsedMs=total.Elapsed.TotalMilliseconds,AverageMicroseconds=latencies.Average(),P50Microseconds=latencies[samples/2],P95Microseconds=latencies[(int)(samples*.95)],P99Microseconds=latencies[(int)(samples*.99)],CpuMs=cpuMs,AllocatedBytes=allocated,WorkingSetBytes=Process.GetCurrentProcess().WorkingSet64,DroppedEvents=e.IgnoredEvents,RoutingErrors=(long?)null}; benchmarkRows.Add(row); Console.WriteLine(JsonSerializer.Serialize(row));
}
var report=new{TimestampUtc=DateTimeOffset.UtcNow,Runtime=System.Runtime.InteropServices.RuntimeInformation.FrameworkDescription,Platform=System.Runtime.InteropServices.RuntimeInformation.OSDescription,Passed=passed,Failed=failures,Scope="Simulated core tests and batched processing benchmark; no physical-device, native-target, render or end-to-end latency verification",Benchmarks=benchmarkRows};
Directory.CreateDirectory("artifacts");File.WriteAllText("artifacts/core-test-report.json",JsonSerializer.Serialize(report,new JsonSerializerOptions{WriteIndented=true}));
Console.WriteLine($"RESULT {passed} passed, {failures} failed");
return failures==0?0:1;
