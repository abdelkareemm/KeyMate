//! Minimal UI Automation reads for --compat (harness side only: reads text and finds an input element's
//! rectangle; never sets focus or synthesises input). Each call runs on its own MTA thread with a timeout,
//! so a hung provider cannot wedge the harness.

use std::sync::mpsc;
use std::time::Duration;

use windows::core::Interface;
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};
use windows::Win32::UI::Accessibility::*;

fn with_timeout<T: Send + 'static>(
    ms: u64,
    f: impl FnOnce() -> Option<T> + Send + 'static,
) -> Option<T> {
    let (tx, rx) = mpsc::sync_channel(1);
    std::thread::spawn(move || {
        // SAFETY: initialises COM for this fresh worker thread only.
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let _ = tx.send(f());
    });
    rx.recv_timeout(Duration::from_millis(ms)).ok().flatten()
}

fn elements(h: isize, scope: TreeScope) -> windows::core::Result<Vec<IUIAutomationElement>> {
    // SAFETY: standard in-proc UIA client creation; all interfaces are reference counted by the windows crate.
    unsafe {
        let uia: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)?;
        let root = uia.ElementFromHandle(HWND(h as *mut _))?;
        let all = root.FindAll(scope, &uia.CreateTrueCondition()?)?;
        let n = all.Length()?;
        let mut v = Vec::with_capacity(n as usize);
        for i in 0..n {
            if let Ok(e) = all.GetElement(i) {
                v.push(e);
            }
        }
        Ok(v)
    }
}

fn is_edit_like(e: &IUIAutomationElement) -> bool {
    // SAFETY: COM property read on a live element.
    let ct = unsafe { e.CurrentControlType() }.unwrap_or_default();
    ct == UIA_EditControlTypeId || ct == UIA_DocumentControlTypeId
}

fn text_pattern(e: &IUIAutomationElement) -> Option<IUIAutomationTextPattern> {
    // SAFETY: COM pattern query on a live element.
    unsafe { e.GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId) }.ok()
}

/// Concatenated Value/Text pattern contents of all edit/document/text elements (and names when `names_too`).
pub fn text(h: isize, names_too: bool) -> String {
    with_timeout(15000, move || {
        let mut s = String::new();
        for e in elements(h, TreeScope_Subtree).ok()? {
            let tp = text_pattern(&e);
            if !names_too && !is_edit_like(&e) && tp.is_none() {
                continue;
            }
            // SAFETY: COM calls on live elements; failures are skipped.
            unsafe {
                if let Ok(vp) =
                    e.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                {
                    if let Ok(v) = vp.CurrentValue() {
                        s.push_str(&v.to_string());
                        s.push('|');
                    }
                }
                if let Some(tp) = tp {
                    if let Ok(t) = tp.DocumentRange().and_then(|r| r.GetText(20000)) {
                        s.push_str(&t.to_string());
                        s.push('|');
                    }
                }
                if names_too {
                    if let Ok(n) = e.CurrentName() {
                        s.push_str(&n.to_string());
                        s.push('|');
                    }
                }
            }
        }
        Some(s)
    })
    .unwrap_or_else(|| "<read timeout>".into())
}

/// A point inside the largest visible enabled edit/document element (or the one whose name contains `prefer`).
pub fn input_point(h: isize, prefer: Option<&'static str>) -> Option<(i32, i32)> {
    with_timeout(20000, move || {
        for _ in 0..10 {
            if let Ok(all) = elements(h, TreeScope_Descendants) {
                let mut best: Option<(f64, (i32, i32))> = None;
                for e in all.iter().filter(|e| is_edit_like(e)) {
                    // SAFETY: COM property reads on live elements.
                    let (off, en, r, name) = unsafe {
                        (
                            e.CurrentIsOffscreen().map(|b| b.as_bool()).unwrap_or(true),
                            e.CurrentIsEnabled().map(|b| b.as_bool()).unwrap_or(false),
                            e.CurrentBoundingRectangle().unwrap_or_default(),
                            e.CurrentName().map(|n| n.to_string()).unwrap_or_default(),
                        )
                    };
                    let (w, hh) = ((r.right - r.left) as f64, (r.bottom - r.top) as f64);
                    if off || !en || w <= 0.0 || hh <= 0.0 {
                        continue;
                    }
                    let mut area = w * hh;
                    if prefer.is_some_and(|p| name.to_lowercase().contains(&p.to_lowercase())) {
                        area += 1e9;
                    }
                    if best.is_none_or(|(a, _)| area > a) {
                        let pt = (
                            r.left + (w / 2.0).min(200.0) as i32,
                            r.top + (hh / 2.0).min(60.0) as i32,
                        );
                        best = Some((area, pt));
                    }
                }
                if let Some((_, p)) = best {
                    return Some(p);
                }
            }
            std::thread::sleep(Duration::from_millis(500));
        }
        None
    })
}

#[allow(dead_code)]
fn _iface_check(e: &IUIAutomationElement) -> windows::core::Result<IUIAutomationElement> {
    e.cast()
}
