//! The UI Automation side, run only inside the worker process (`KeyMate.exe --automation-host`).
//!
//! Uses control patterns exclusively. There is deliberately no code path that calls `SetFocus`, moves the
//! system caret, or synthesises keyboard/mouse input: other people may be typing in other windows.

use crate::protocol::{Action, Target, WorkerRequest, WorkerResponse};
use crate::MAX_VALUE_CHARS;
use windows::core::{Interface, BSTR, HRESULT};
use windows::Win32::Foundation::POINT;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, SAFEARRAY,
};
use windows::Win32::System::Ole::{
    SafeArrayDestroy, SafeArrayGetElement, SafeArrayGetLBound, SafeArrayGetUBound,
};
use windows::Win32::UI::Accessibility::*;

pub const MSG_NO_MONITOR: &str = "Select a point on a connected monitor.";
pub const MSG_NO_CONTROL: &str = "No accessible control at that point.";
pub const MSG_INSPECTED: &str = "Control capabilities inspected.";
pub const MSG_INVALID_REQUEST: &str = "Invalid automation request.";
pub const MSG_PROVIDER_FAILED: &str = "The automation provider failed; no action was redirected.";
pub const MSG_CHANGED: &str =
    "The selected target changed; inspect and select it again before acting.";
pub const MSG_DISABLED: &str = "The target control is disabled.";
pub const MSG_PASSWORD: &str = "Protected text controls are excluded from automation.";
pub const MSG_INVOKED: &str = "Invoked the target control.";
pub const MSG_TOGGLED: &str = "Toggled the target control.";
pub const MSG_SELECTED: &str = "Selected the target item. Application selection may be shared.";
pub const MSG_NOT_VSCROLL: &str = "The control does not support vertical scrolling.";
pub const MSG_SCROLLED: &str = "Scrolled the target control.";
pub const MSG_VALUE_SIZE: &str = "Provide a value of at most 1 MiB.";
pub const MSG_READ_ONLY: &str = "The target value is read-only.";
pub const MSG_VALUE_SET: &str =
    "Set the explicit target value. This does not create another keyboard caret.";
pub const MSG_GONE: &str = "The target disappeared; no action was redirected.";
pub const MSG_ACCESS: &str =
    "Windows denied access to the target. Integrity boundaries are preserved.";
pub const MSG_COM: &str = "The application provider rejected the operation or is unavailable.";
pub const MSG_NOT_PERMITTED: &str = "The application does not currently permit that operation.";
pub const MSG_BAD_VALUE: &str = "The control rejected the supplied value.";

const UIA_E_ELEMENTNOTENABLED: HRESULT = HRESULT(0x8004_0200_u32 as i32);
const UIA_E_ELEMENTNOTAVAILABLE: HRESULT = HRESULT(0x8004_0201_u32 as i32);
const UIA_E_NOTSUPPORTED: HRESULT = HRESULT(0x8004_0204_u32 as i32);
const UIA_E_INVALIDOPERATION: HRESULT = HRESULT(0x8013_1509_u32 as i32);
const E_ACCESSDENIED: HRESULT = HRESULT(0x8007_0005_u32 as i32);
const E_INVALIDARG: HRESULT = HRESULT(0x8007_0057_u32 as i32);
const MAX_PARENT_HOPS: usize = 6;

pub fn unsupported(action: Action) -> String {
    format!("The target does not expose a supported {} control pattern. Use coordinated native control.", action.name())
}

/// Maps a provider failure to a user-facing message that never includes provider text.
pub fn message_for(code: HRESULT) -> &'static str {
    match code {
        UIA_E_ELEMENTNOTAVAILABLE => MSG_GONE,
        UIA_E_ELEMENTNOTENABLED => MSG_DISABLED,
        E_ACCESSDENIED => MSG_ACCESS,
        UIA_E_INVALIDOPERATION | UIA_E_NOTSUPPORTED => MSG_NOT_PERMITTED,
        E_INVALIDARG => MSG_BAD_VALUE,
        _ => MSG_COM,
    }
}

/// UIA programmatic control-type names (`ControlType.Button`, …) for ids 50000..=50040.
pub fn control_type_name(id: i32) -> String {
    const NAMES: [&str; 41] = [
        "Button",
        "Calendar",
        "CheckBox",
        "ComboBox",
        "Edit",
        "Hyperlink",
        "Image",
        "ListItem",
        "List",
        "Menu",
        "MenuBar",
        "MenuItem",
        "ProgressBar",
        "RadioButton",
        "ScrollBar",
        "Slider",
        "Spinner",
        "StatusBar",
        "Tab",
        "TabItem",
        "Text",
        "ToolBar",
        "ToolTip",
        "Tree",
        "TreeItem",
        "Custom",
        "Group",
        "Thumb",
        "DataGrid",
        "DataItem",
        "Document",
        "SplitButton",
        "Window",
        "Pane",
        "Header",
        "HeaderItem",
        "Table",
        "TitleBar",
        "Separator",
        "SemanticZoom",
        "AppBar",
    ];
    match id.checked_sub(50_000).and_then(|i| NAMES.get(i as usize)) {
        Some(n) => format!("ControlType.{n}"),
        None => format!("ControlType.{id}"),
    }
}

pub fn point_on_monitor(x: i32, y: i32) -> bool {
    use windows_sys::Win32::Graphics::Gdi::{MonitorFromPoint, MONITOR_DEFAULTTONULL};
    // SAFETY: pure query.
    !unsafe {
        MonitorFromPoint(
            windows_sys::Win32::Foundation::POINT { x, y },
            MONITOR_DEFAULTTONULL,
        )
    }
    .is_null()
}

pub struct Automation {
    uia: IUIAutomation,
}

impl Automation {
    pub fn new() -> windows::core::Result<Self> {
        // SAFETY: MTA init on this thread; the worker is single-purpose and exits after one request.
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok()? };
        // SAFETY: standard in-proc activation of the system UIA client.
        let uia: IUIAutomation =
            unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)? };
        Ok(Automation { uia })
    }

    fn has<T: Interface>(e: &IUIAutomationElement, id: UIA_PATTERN_ID) -> Option<T> {
        // SAFETY: e is a live element; an unsupported pattern yields an error/null which maps to None.
        unsafe { e.GetCurrentPatternAs::<T>(id) }.ok()
    }

    fn is_password(e: &IUIAutomationElement) -> bool {
        // SAFETY: property getter on a live element.
        unsafe { e.CurrentIsPassword() }
            .map(|b| b.as_bool())
            .unwrap_or(false)
    }

    fn actionable(e: &IUIAutomationElement) -> bool {
        Self::is_password(e)
            || Self::has::<IUIAutomationInvokePattern>(e, UIA_InvokePatternId).is_some()
            || Self::has::<IUIAutomationTogglePattern>(e, UIA_TogglePatternId).is_some()
            || Self::has::<IUIAutomationSelectionItemPattern>(e, UIA_SelectionItemPatternId)
                .is_some()
            || Self::has::<IUIAutomationScrollPattern>(e, UIA_ScrollPatternId).is_some()
            || Self::has::<IUIAutomationValuePattern>(e, UIA_ValuePatternId).is_some()
            || Self::has::<IUIAutomationRangeValuePattern>(e, UIA_RangeValuePatternId).is_some()
    }

    /// Element at the point, or its nearest actionable ancestor in the same process (≤ 6 hops, stops at a window).
    pub fn resolve(&self, x: i32, y: i32) -> windows::core::Result<IUIAutomationElement> {
        // SAFETY: plain UIA call; result is an owned COM reference.
        let hit = unsafe { self.uia.ElementFromPoint(POINT { x, y })? };
        if Self::actionable(&hit) {
            return Ok(hit);
        }
        // SAFETY: property getters / tree walk on live elements.
        unsafe {
            let pid = hit.CurrentProcessId()?;
            let walker = self.uia.ControlViewWalker()?;
            let mut cur = hit.clone();
            for _ in 0..MAX_PARENT_HOPS {
                let Ok(parent) = walker.GetParentElement(&cur) else {
                    break;
                };
                if parent.CurrentProcessId().unwrap_or(-1) != pid {
                    break;
                }
                if Self::actionable(&parent) {
                    return Ok(parent);
                }
                if parent
                    .CurrentControlType()
                    .map(|c| c == UIA_WindowControlTypeId)
                    .unwrap_or(true)
                {
                    break;
                }
                cur = parent;
            }
        }
        Ok(hit)
    }

    pub fn describe(&self, e: &IUIAutomationElement) -> windows::core::Result<Target> {
        // SAFETY: property getters on a live element.
        let (pid, ct) = unsafe {
            (
                e.CurrentProcessId()?,
                e.CurrentControlType().map(|c| c.0).unwrap_or(0),
            )
        };
        let password = Self::is_password(e);
        let value = Self::has::<IUIAutomationValuePattern>(e, UIA_ValuePatternId);
        Ok(Target {
            id: format!("{pid}:{}", runtime_id(e)),
            name: String::new(), // control names and text never leave the worker
            control_type: control_type_name(ct),
            can_invoke: Self::has::<IUIAutomationInvokePattern>(e, UIA_InvokePatternId).is_some(),
            can_toggle: Self::has::<IUIAutomationTogglePattern>(e, UIA_TogglePatternId).is_some(),
            can_select: Self::has::<IUIAutomationSelectionItemPattern>(
                e,
                UIA_SelectionItemPatternId,
            )
            .is_some(),
            can_scroll: Self::has::<IUIAutomationScrollPattern>(e, UIA_ScrollPatternId).is_some(),
            can_set_value: !password && value.is_some(),
            is_password: password,
            process_id: pid,
        })
    }

    pub fn handle(&self, req: &WorkerRequest) -> WorkerResponse {
        if !point_on_monitor(req.x, req.y) {
            return WorkerResponse::fail(MSG_NO_MONITOR);
        }
        match self.act(req) {
            Ok(r) => r,
            Err(e) => WorkerResponse::fail(message_for(e.code())),
        }
    }

    fn act(&self, req: &WorkerRequest) -> windows::core::Result<WorkerResponse> {
        let e = match self.resolve(req.x, req.y) {
            Ok(e) => e,
            Err(err) if req.action == Action::Inspect && err.code() != E_ACCESSDENIED => {
                return Ok(WorkerResponse::fail(MSG_NO_CONTROL))
            }
            Err(err) => return Err(err),
        };
        let target = self.describe(&e)?;
        if req.action == Action::Inspect {
            return Ok(WorkerResponse::ok(MSG_INSPECTED, Some(target)));
        }
        if req
            .expected_target_id
            .as_deref()
            .is_some_and(|id| id != target.id)
        {
            return Ok(WorkerResponse::fail(MSG_CHANGED));
        }
        // SAFETY: property getter on a live element.
        if !unsafe { e.CurrentIsEnabled() }
            .map(|b| b.as_bool())
            .unwrap_or(true)
        {
            return Ok(WorkerResponse::fail(MSG_DISABLED));
        }
        if target.is_password {
            return Ok(WorkerResponse::fail(MSG_PASSWORD));
        }
        let fail_unsupported = || Ok(WorkerResponse::fail(unsupported(req.action)));
        // SAFETY (all arms): pattern methods on live COM references obtained from this element.
        let msg = match req.action {
            Action::Inspect => unreachable!("handled above"),
            Action::Invoke => {
                match Self::has::<IUIAutomationInvokePattern>(&e, UIA_InvokePatternId) {
                    // SAFETY: live pattern reference from this element; Invoke takes no arguments.
                    Some(p) => unsafe { p.Invoke().map(|_| MSG_INVOKED)? },
                    None => return fail_unsupported(),
                }
            }
            Action::Toggle => {
                match Self::has::<IUIAutomationTogglePattern>(&e, UIA_TogglePatternId) {
                    // SAFETY: live pattern reference from this element; Toggle takes no arguments.
                    Some(p) => unsafe { p.Toggle().map(|_| MSG_TOGGLED)? },
                    None => return fail_unsupported(),
                }
            }
            Action::Select => {
                match Self::has::<IUIAutomationSelectionItemPattern>(&e, UIA_SelectionItemPatternId)
                {
                    // SAFETY: live pattern reference from this element; Select takes no arguments.
                    Some(p) => unsafe { p.Select().map(|_| MSG_SELECTED)? },
                    None => return fail_unsupported(),
                }
            }
            Action::ScrollUp | Action::ScrollDown => {
                match Self::has::<IUIAutomationScrollPattern>(&e, UIA_ScrollPatternId) {
                    Some(p) => {
                        // SAFETY: live pattern reference; property getter with no arguments.
                        if !unsafe { p.CurrentVerticallyScrollable() }
                            .map(|b| b.as_bool())
                            .unwrap_or(false)
                        {
                            return Ok(WorkerResponse::fail(MSG_NOT_VSCROLL));
                        }
                        let amount = if req.action == Action::ScrollUp {
                            ScrollAmount_SmallDecrement
                        } else {
                            ScrollAmount_SmallIncrement
                        };
                        // SAFETY: live pattern reference; enum arguments by value.
                        unsafe {
                            p.Scroll(ScrollAmount_NoAmount, amount)
                                .map(|_| MSG_SCROLLED)?
                        }
                    }
                    None => return fail_unsupported(),
                }
            }
            Action::SetValue => {
                let Some(v) = req
                    .value
                    .as_deref()
                    .filter(|v| v.encode_utf16().count() <= MAX_VALUE_CHARS)
                else {
                    return Ok(WorkerResponse::fail(MSG_VALUE_SIZE));
                };
                match Self::has::<IUIAutomationValuePattern>(&e, UIA_ValuePatternId) {
                    Some(p) => {
                        // SAFETY: live pattern reference; property getter with no arguments.
                        if unsafe { p.CurrentIsReadOnly() }
                            .map(|b| b.as_bool())
                            .unwrap_or(false)
                        {
                            return Ok(WorkerResponse::fail(MSG_READ_ONLY));
                        }
                        // SAFETY: live pattern reference; the BSTR outlives the call.
                        unsafe { p.SetValue(&BSTR::from(v)).map(|_| MSG_VALUE_SET)? }
                    }
                    None => return fail_unsupported(),
                }
            }
            Action::SetRangeValue => {
                let Some(v) = req
                    .value
                    .as_deref()
                    .and_then(|v| v.parse::<f64>().ok())
                    .filter(|v| v.is_finite())
                else {
                    return Ok(WorkerResponse::fail(MSG_BAD_VALUE));
                };
                let Some(p) =
                    Self::has::<IUIAutomationRangeValuePattern>(&e, UIA_RangeValuePatternId)
                else {
                    return fail_unsupported();
                };
                unsafe {
                    if p.CurrentIsReadOnly()?.as_bool() {
                        return Ok(WorkerResponse::fail(MSG_READ_ONLY));
                    }
                    let (min, max) = (p.CurrentMinimum()?, p.CurrentMaximum()?);
                    if !min.is_finite() || !max.is_finite() || min > max || v < min || v > max {
                        return Ok(WorkerResponse::fail(MSG_BAD_VALUE));
                    }
                    p.SetValue(v)?;
                }
                MSG_VALUE_SET
            }
        };
        Ok(WorkerResponse::ok(msg, Some(target)))
    }
}

/// UIA runtime id as dot-joined integers (empty if unavailable).
fn runtime_id(e: &IUIAutomationElement) -> String {
    // SAFETY: GetRuntimeId returns an owned SAFEARRAY of VT_I4 which is destroyed below.
    unsafe {
        let Ok(psa) = e.GetRuntimeId() else {
            return String::new();
        };
        if psa.is_null() {
            return String::new();
        }
        let out = read_i32_array(psa)
            .iter()
            .map(i32::to_string)
            .collect::<Vec<_>>()
            .join(".");
        let _ = SafeArrayDestroy(psa);
        out
    }
}

/// # Safety
/// `psa` must be a valid one-dimensional SAFEARRAY of 4-byte integers.
unsafe fn read_i32_array(psa: *const SAFEARRAY) -> Vec<i32> {
    // SAFETY: caller guarantees a valid 1-D array; bounds come from the array itself.
    unsafe {
        let (Ok(lo), Ok(hi)) = (SafeArrayGetLBound(psa, 1), SafeArrayGetUBound(psa, 1)) else {
            return Vec::new();
        };
        let mut v = Vec::new();
        for i in lo..=hi.min(lo.saturating_add(64)) {
            let mut x = 0i32;
            if SafeArrayGetElement(psa, &i, &mut x as *mut i32 as *mut _).is_ok() {
                v.push(x);
            }
        }
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_type_names() {
        assert_eq!(control_type_name(50000), "ControlType.Button");
        assert_eq!(control_type_name(50032), "ControlType.Window");
        assert_eq!(control_type_name(50040), "ControlType.AppBar");
        assert_eq!(control_type_name(1), "ControlType.1");
    }

    #[test]
    fn error_mapping() {
        assert_eq!(message_for(UIA_E_ELEMENTNOTAVAILABLE), MSG_GONE);
        assert_eq!(message_for(E_ACCESSDENIED), MSG_ACCESS);
        assert_eq!(message_for(UIA_E_INVALIDOPERATION), MSG_NOT_PERMITTED);
        assert_eq!(message_for(E_INVALIDARG), MSG_BAD_VALUE);
        assert_eq!(message_for(HRESULT(0x8000_4005_u32 as i32)), MSG_COM);
        assert!(unsupported(Action::Toggle).contains("supported Toggle control pattern"));
    }

    #[test]
    fn off_monitor_point_rejected() {
        let a = Automation::new().expect("UIA available");
        let r = a.handle(&WorkerRequest {
            x: -32000,
            y: -32000,
            action: Action::Inspect,
            value: None,
            expected_target_id: None,
        });
        assert_eq!(r, WorkerResponse::fail(MSG_NO_MONITOR));
    }
}
