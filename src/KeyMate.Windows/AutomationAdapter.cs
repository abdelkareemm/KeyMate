using System.Windows.Automation;
using Point=System.Windows.Point;

namespace KeyMate.Windows;

public enum AutomationAction { Invoke,Toggle,Select,ScrollUp,ScrollDown,SetValue }
public sealed record AutomationTarget(string Id,string Name,string ControlType,bool CanInvoke,bool CanToggle,bool CanSelect,bool CanScroll,bool CanSetValue,bool IsPassword,int ProcessId);
public sealed record AutomationResult(bool Success,string Message);

/// <summary>Explicit control-level interactions; does not synthesize hardware focus or consume ordinary input.</summary>
public static class AutomationAdapter
{
    public static AutomationTarget? InspectAt(int x,int y)
    {
        try {
            AutomationElement element=ResolveControl(x,y);
            var current=element.Current;
            string id=$"{current.ProcessId}:{string.Join('.',element.GetRuntimeId())}";
            bool password=current.IsPassword;
            return new(id,password?"Protected text control":Trim(current.Name,160),current.ControlType.ProgrammaticName,
                element.TryGetCurrentPattern(InvokePattern.Pattern,out _),element.TryGetCurrentPattern(TogglePattern.Pattern,out _),
                element.TryGetCurrentPattern(SelectionItemPattern.Pattern,out _),element.TryGetCurrentPattern(ScrollPattern.Pattern,out _),
                !password&&element.TryGetCurrentPattern(ValuePattern.Pattern,out _),password,current.ProcessId);
        }catch(ElementNotAvailableException){return null;}catch(System.Runtime.InteropServices.COMException){return null;}catch(UnauthorizedAccessException){return null;}catch(InvalidOperationException){return null;}
    }
    public static AutomationResult ActAt(int x,int y,AutomationAction action,string? value=null,string? expectedTargetId=null)
    {
        try {
            var element=ResolveControl(x,y);
            string targetId=$"{element.Current.ProcessId}:{string.Join('.',element.GetRuntimeId())}";
            if(expectedTargetId is not null&&!StringComparer.Ordinal.Equals(expectedTargetId,targetId))return new(false,"The selected target changed; inspect and select it again before acting.");
            if(!element.Current.IsEnabled)return new(false,"The target control is disabled.");
            if(element.Current.IsPassword)return new(false,"Protected text controls are excluded from automation.");
            switch(action){
                case AutomationAction.Invoke:
                    if(element.TryGetCurrentPattern(InvokePattern.Pattern,out var inv)){((InvokePattern)inv).Invoke();return new(true,"Invoked the target control.");}break;
                case AutomationAction.Toggle:
                    if(element.TryGetCurrentPattern(TogglePattern.Pattern,out var toggle)){((TogglePattern)toggle).Toggle();return new(true,"Toggled the target control.");}break;
                case AutomationAction.Select:
                    if(element.TryGetCurrentPattern(SelectionItemPattern.Pattern,out var select)){((SelectionItemPattern)select).Select();return new(true,"Selected the target item. Application selection may be shared.");}break;
                case AutomationAction.ScrollUp:case AutomationAction.ScrollDown:
                    if(element.TryGetCurrentPattern(ScrollPattern.Pattern,out var scroll)){
                        var pattern=(ScrollPattern)scroll;if(!pattern.Current.VerticallyScrollable)return new(false,"The control does not support vertical scrolling.");
                        pattern.Scroll(ScrollAmount.NoAmount,action==AutomationAction.ScrollUp?ScrollAmount.SmallDecrement:ScrollAmount.SmallIncrement);
                        return new(true,"Scrolled the target control.");
                    }break;
                case AutomationAction.SetValue:
                    if(value is null||value.Length>1048576)return new(false,"Provide a value of at most 1 MiB.");
                    if(element.TryGetCurrentPattern(ValuePattern.Pattern,out var set)){
                        var pattern=(ValuePattern)set;if(pattern.Current.IsReadOnly)return new(false,"The target value is read-only.");
                        pattern.SetValue(value);return new(true,"Set the explicit target value. This does not create another keyboard caret.");
                    }break;
            }
            return new(false,$"The target does not expose a supported {action} control pattern. Use coordinated native control.");
        }catch(ElementNotAvailableException){return new(false,"The target disappeared; no action was redirected.");}
        catch(UnauthorizedAccessException){return new(false,"Windows denied access to the target. Integrity boundaries are preserved.");}
        catch(System.Runtime.InteropServices.COMException){return new(false,"The application provider rejected the operation or is unavailable.");}
        catch(InvalidOperationException){return new(false,"The application does not currently permit that operation.");}
        catch(ArgumentException){return new(false,"The control rejected the supplied value.");}
    }
    private static string Trim(string text,int length)=>text.Length<=length?text:text[..length]+"…";
    private static AutomationElement ResolveControl(int x,int y)
    {
        var original=AutomationElement.FromPoint(new Point(x,y));
        var element=original;
        // Hit testing can return the text label inside a button instead of the actionable control.
        for(int depth=0;depth<6;depth++){
            if(element.Current.IsPassword||element.TryGetCurrentPattern(InvokePattern.Pattern,out _)||element.TryGetCurrentPattern(TogglePattern.Pattern,out _)||element.TryGetCurrentPattern(SelectionItemPattern.Pattern,out _)||element.TryGetCurrentPattern(ScrollPattern.Pattern,out _)||element.TryGetCurrentPattern(ValuePattern.Pattern,out _))return element;
            if(element.Current.ControlType==ControlType.Window)break;
            var parent=TreeWalker.ControlViewWalker.GetParent(element);
            if(parent is null||parent.Current.ProcessId!=original.Current.ProcessId)break;
            element=parent;
        }
        return original;
    }
}
