//! Long-lived UI Automation session for AI seats (`KeyMate.exe --automation-host --session`), run only inside the
//! worker process. Reads one JSON request per line, answers one JSON line each.
//!
//! * `{"op":"snapshot","hwnd":N,...}` builds the control-view tree of a window with ONE cached cross-process call
//!   (`ElementFromHandleBuildCache`, subtree scope), prunes it ([`keymate_ui`]) and keeps the live elements so that
//!   later `act` requests can use the refs (`e12`). Refs of elements that keep their role+name+position in the tree
//!   stay the same across snapshots; refs only resolve against the latest snapshot.
//! * `{"op":"act","ref":"e12","action":"click|type|select_option|scroll_to|focus",...}` uses control patterns. It never
//!   calls `SetFocus` and never sends input: when no pattern fits it answers `used:"pointer"` / `"keyboard"` with the
//!   element centre and the caller performs the action through the seat's own pointer and keyboard.
//!
//! Chrome, Edge and Electron only build their accessibility tree after a UIA client asks for it, so the first snapshot
//! of such a window can come back nearly empty; the worker nudges the window (WM_GETOBJECT) and polls every 20 ms for up
//! to ~2 s (once per window).
//!
//! Speed: only on-screen elements are fetched (a tree filter on `IsOffscreen`, unless `include_offscreen`), the raw
//! tree of the last window is cached, and UIA structure/property events (plus a max age and every `act`) invalidate it,
//! so back-to-back `snapshot`/`find` calls cost one prune instead of a cross-process walk.

use keymate_ui::{Header, Node, Options, Rect};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use windows::core::{implement, Interface, Ref, BSTR, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, SAFEARRAY,
};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, SendMessageTimeoutW, SMTO_ABORTIFHUNG, WM_GETOBJECT,
};

const MAX_RAW_NODES: usize = 8000;
const MAX_RAW_DEPTH: usize = 60;

const ROLES: [&str; 41] = [
    "button",
    "calendar",
    "checkbox",
    "combobox",
    "edit",
    "link",
    "image",
    "listitem",
    "list",
    "menu",
    "menubar",
    "menuitem",
    "progressbar",
    "radio",
    "scrollbar",
    "slider",
    "spinner",
    "statusbar",
    "tab",
    "tabitem",
    "text",
    "toolbar",
    "tooltip",
    "tree",
    "treeitem",
    "custom",
    "group",
    "thumb",
    "datagrid",
    "dataitem",
    "document",
    "splitbutton",
    "window",
    "pane",
    "header",
    "headeritem",
    "table",
    "titlebar",
    "separator",
    "semanticzoom",
    "appbar",
];

pub fn role_name(id: i32) -> &'static str {
    id.checked_sub(50_000)
        .and_then(|i| ROLES.get(i as usize))
        .copied()
        .unwrap_or("custom")
}

struct Entry {
    element: IUIAutomationElement,
    chromium: bool,
}

/// Raw (unpruned) tree of one window, reusable until something changes.
struct TreeCache {
    hwnd: i64,
    include_offscreen: bool,
    raw: Node,
    elems: Vec<IUIAutomationElement>,
    raw_count: usize,
    chromium: bool,
    at: Instant,
}

struct Fetched {
    raw: Node,
    elems: Vec<IUIAutomationElement>,
    raw_count: usize,
    chromium: bool,
    root: IUIAutomationElement,
}

/// How long a cached tree may be reused even when no change event arrived (events are not reliable everywhere).
const CACHE_MAX_AGE: Duration = Duration::from_millis(2500);

#[implement(IUIAutomationStructureChangedEventHandler)]
struct StructureDirty(Arc<AtomicBool>);

impl IUIAutomationStructureChangedEventHandler_Impl for StructureDirty_Impl {
    fn HandleStructureChangedEvent(
        &self,
        _sender: Ref<'_, IUIAutomationElement>,
        _change: StructureChangeType,
        _runtime_id: *const SAFEARRAY,
    ) -> windows::core::Result<()> {
        self.0.store(true, Ordering::Release);
        Ok(())
    }
}

#[implement(IUIAutomationPropertyChangedEventHandler)]
struct PropertyDirty(Arc<AtomicBool>);

impl IUIAutomationPropertyChangedEventHandler_Impl for PropertyDirty_Impl {
    fn HandlePropertyChangedEvent(
        &self,
        _sender: Ref<'_, IUIAutomationElement>,
        _property: UIA_PROPERTY_ID,
        _value: &VARIANT,
    ) -> windows::core::Result<()> {
        self.0.store(true, Ordering::Release);
        Ok(())
    }
}

const WATCHED: [UIA_PROPERTY_ID; 7] = [
    UIA_NamePropertyId,
    UIA_BoundingRectanglePropertyId,
    UIA_IsOffscreenPropertyId,
    UIA_ValueValuePropertyId,
    UIA_ToggleToggleStatePropertyId,
    UIA_IsEnabledPropertyId,
    UIA_HasKeyboardFocusPropertyId,
];

pub struct Session {
    uia: IUIAutomation,
    refs: HashMap<String, u32>,
    next_ref: u32,
    table: HashMap<u32, Entry>,
    primed: HashSet<i64>,
    last_hwnd: i64,
    cache: Option<TreeCache>,
    /// Set by UIA events of the watched window; cleared before every fetch.
    dirty: Arc<AtomicBool>,
    watched: i64,
}

fn bool_of(v: windows::core::Result<VARIANT>) -> bool {
    v.ok()
        .and_then(|v| bool::try_from(&v).ok())
        .unwrap_or(false)
}
fn i32_of(v: windows::core::Result<VARIANT>) -> Option<i32> {
    v.ok().and_then(|v| i32::try_from(&v).ok())
}
fn str_of(v: windows::core::Result<VARIANT>) -> Option<String> {
    v.ok()
        .and_then(|v| BSTR::try_from(&v).ok())
        .map(|b| b.to_string())
}

fn err(msg: impl Into<String>) -> Value {
    json!({"ok": false, "error": msg.into()})
}

fn pattern_cache_props() -> Vec<UIA_PROPERTY_ID> {
    vec![
        UIA_NamePropertyId,
        UIA_ControlTypePropertyId,
        UIA_BoundingRectanglePropertyId,
        UIA_IsOffscreenPropertyId,
        UIA_IsEnabledPropertyId,
        UIA_HasKeyboardFocusPropertyId,
        UIA_IsPasswordPropertyId,
        UIA_ValueValuePropertyId,
        UIA_ValueIsReadOnlyPropertyId,
        UIA_ToggleToggleStatePropertyId,
        UIA_SelectionItemIsSelectedPropertyId,
        UIA_ExpandCollapseExpandCollapseStatePropertyId,
        UIA_IsInvokePatternAvailablePropertyId,
        UIA_IsTogglePatternAvailablePropertyId,
        UIA_IsSelectionItemPatternAvailablePropertyId,
        UIA_IsValuePatternAvailablePropertyId,
        UIA_IsExpandCollapsePatternAvailablePropertyId,
        UIA_IsRangeValuePatternAvailablePropertyId,
    ]
}

impl Session {
    pub fn new() -> windows::core::Result<Self> {
        // SAFETY: MTA init on this thread; the session owns the process.
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok()? };
        // SAFETY: standard in-proc activation of the system UIA client.
        let uia: IUIAutomation =
            unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)? };
        Ok(Session {
            uia,
            refs: HashMap::new(),
            next_ref: 1,
            table: HashMap::new(),
            primed: HashSet::new(),
            last_hwnd: 0,
            cache: None,
            dirty: Arc::new(AtomicBool::new(false)),
            watched: 0,
        })
    }

    pub fn handle(&mut self, req: &Value) -> Value {
        match req["op"].as_str().unwrap_or("") {
            "snapshot" => self.snapshot(req),
            "act" => {
                let mut r = self.act(req);
                if r["ok"] == true && self.last_hwnd != 0 {
                    // the window the ref belongs to (the table holds one snapshot): lets the app target it
                    r["hwnd"] = json!(self.last_hwnd);
                }
                r
            }
            "ping" => json!({"ok": true}),
            other => err(format!("unknown ui op {other:?}")),
        }
    }

    fn cache_request(
        &self,
        include_offscreen: bool,
    ) -> windows::core::Result<IUIAutomationCacheRequest> {
        // SAFETY: plain UIA calls on owned COM references.
        unsafe {
            let req = self.uia.CreateCacheRequest()?;
            for p in pattern_cache_props() {
                req.AddProperty(p)?;
            }
            req.SetTreeScope(TreeScope_Subtree)?;
            req.SetAutomationElementMode(AutomationElementMode_Full)?;
            let control = self.uia.ControlViewCondition()?;
            if include_offscreen {
                req.SetTreeFilter(&control)?;
            } else {
                // offscreen elements are never cached or marshalled: on a long page that is most of the tree
                let on = self
                    .uia
                    .CreatePropertyCondition(UIA_IsOffscreenPropertyId, &VARIANT::from(false))?;
                req.SetTreeFilter(&self.uia.CreateAndCondition(&control, &on)?)?;
            }
            Ok(req)
        }
    }

    fn fetch(&self, hwnd: i64, include_offscreen: bool) -> windows::core::Result<Fetched> {
        let req = self.cache_request(include_offscreen)?;
        // SAFETY: valid cache request; the window handle is only used for the lookup.
        let root = unsafe {
            self.uia
                .ElementFromHandleBuildCache(HWND(hwnd as isize as *mut _), &req)?
        };
        let chromium = unsafe { root.CurrentClassName() }
            .map(|c| c.to_string().starts_with("Chrome_WidgetWin"))
            .unwrap_or(false);
        let mut elems = Vec::new();
        let mut raw_count = 0usize;
        let raw = build(&root, &mut elems, 0, &mut raw_count);
        Ok(Fetched {
            raw,
            elems,
            raw_count,
            chromium,
            root,
        })
    }

    /// Chromium builds its accessibility tree only after a UIA/MSAA client asks the window for it.
    fn nudge(hwnd: i64) {
        let top = HWND(hwnd as isize as *mut _);
        let class: Vec<u16> = "Chrome_RenderWidgetHostHWND\0".encode_utf16().collect();
        // SAFETY: plain window messages with a short timeout to a window of another process.
        unsafe {
            let child = FindWindowExW(Some(top), None, PCWSTR(class.as_ptr()), PCWSTR::null())
                .unwrap_or_default();
            for w in [top, child] {
                if !w.is_invalid() {
                    // UiaRootObjectId = -25
                    let _ = SendMessageTimeoutW(
                        w,
                        WM_GETOBJECT,
                        WPARAM(0),
                        LPARAM(-25),
                        SMTO_ABORTIFHUNG,
                        150,
                        None,
                    );
                }
            }
        }
    }

    /// Watches the window for changes so the cached tree can be trusted until something happens.
    fn watch(&mut self, hwnd: i64, root: &IUIAutomationElement) {
        if self.watched == hwnd {
            return;
        }
        // SAFETY: handlers are COM objects owned by UIA after registration; failures only mean "no events".
        unsafe {
            let _ = self.uia.RemoveAllEventHandlers();
            let sh: IUIAutomationStructureChangedEventHandler =
                StructureDirty(self.dirty.clone()).into();
            let ph: IUIAutomationPropertyChangedEventHandler =
                PropertyDirty(self.dirty.clone()).into();
            let a = self
                .uia
                .AddStructureChangedEventHandler(root, TreeScope_Subtree, None, &sh);
            let b = self.uia.AddPropertyChangedEventHandlerNativeArray(
                root,
                TreeScope_Subtree,
                None,
                &ph,
                &WATCHED,
            );
            self.watched = if a.is_ok() && b.is_ok() { hwnd } else { 0 };
        }
    }

    fn cached(&self, hwnd: i64, include_offscreen: bool) -> Option<&TreeCache> {
        self.cache.as_ref().filter(|c| {
            c.hwnd == hwnd
                && (c.include_offscreen || !include_offscreen)
                && self.watched == hwnd
                && !self.dirty.load(Ordering::Acquire)
                && c.at.elapsed() < CACHE_MAX_AGE
        })
    }

    fn snapshot(&mut self, req: &Value) -> Value {
        let hwnd = req["hwnd"].as_i64().unwrap_or(0);
        if hwnd == 0 {
            return err("snapshot needs a window handle");
        }
        let t0 = Instant::now();
        let include_offscreen = req["include_offscreen"].as_bool().unwrap_or(false);
        let name = req["name"].as_str().filter(|s| !s.is_empty());
        let role = req["role"].as_str().filter(|s| !s.is_empty());
        let finding = name.is_some() || role.is_some();
        let fresh = req["fresh"].as_bool().unwrap_or(false);
        let from_cache = !fresh && self.cached(hwnd, include_offscreen).is_some();
        if !from_cache {
            self.dirty.store(false, Ordering::Release);
            let mut fetched = self.fetch(hwnd, include_offscreen);
            if let Ok((chromium, count)) = fetched.as_ref().map(|f| (f.chromium, f.raw_count)) {
                if chromium && count < 40 && !self.primed.contains(&hwnd) {
                    Self::nudge(hwnd);
                    let end = Instant::now() + Duration::from_millis(2000);
                    while Instant::now() < end {
                        std::thread::sleep(Duration::from_millis(20));
                        fetched = self.fetch(hwnd, include_offscreen);
                        if !matches!(&fetched, Ok(f) if f.raw_count < 40) {
                            break;
                        }
                    }
                }
                if chromium {
                    self.primed.insert(hwnd);
                }
            }
            match fetched {
                Ok(f) => {
                    self.watch(hwnd, &f.root);
                    self.cache = Some(TreeCache {
                        hwnd,
                        include_offscreen,
                        raw: f.raw,
                        elems: f.elems,
                        raw_count: f.raw_count,
                        chromium: f.chromium,
                        at: Instant::now(),
                    });
                }
                Err(e) => {
                    self.cache = None;
                    return err(format!(
                        "cannot read that window's accessibility tree ({}); use screenshot instead",
                        crate::worker::message_for(e.code())
                    ));
                }
            }
        }
        let c = self.cache.as_ref().expect("filled above");
        let (raw, raw_count, chromium) = (c.raw.clone(), c.raw_count, c.chromium);
        let elems: Vec<IUIAutomationElement> = c.elems.clone();
        let fetch_ms = t0.elapsed().as_millis() as u64;
        let opts = Options {
            max_depth: req["max_depth"].as_u64().unwrap_or(24) as usize,
            // `find` searches the whole cached tree, not just the part a snapshot would print
            max_nodes: if finding {
                MAX_RAW_NODES
            } else {
                req["max_nodes"].as_u64().unwrap_or(400) as usize
            },
            include_offscreen,
        };
        let bounds = req["bounds"].as_bool().unwrap_or(true);
        let title = raw.name.clone();
        let url = find_url(&raw);
        let (mut root, mut stats) = keymate_ui::prune(raw, &opts);
        stats.offscreen_filtered = !self.cache.as_ref().is_some_and(|c| c.include_offscreen);
        if let Some(u) = &url {
            keymate_ui::shorten_links(&mut root, u);
        }
        keymate_ui::assign_keys(&mut root);
        // refs: stable by key across snapshots
        self.table.clear();
        if self.refs.len() > 20_000 {
            self.refs.clear();
        }
        let mut elems_opt: Vec<Option<IUIAutomationElement>> =
            elems.into_iter().map(Some).collect();
        keymate_ui::walk_mut(&mut root, &mut |n| {
            if !n.actionable {
                return;
            }
            let id = *self.refs.entry(n.key.clone()).or_insert_with(|| {
                let v = self.next_ref;
                self.next_ref += 1;
                v
            });
            n.ref_id = Some(id);
            if let Some(el) = elems_opt.get_mut(n.handle).and_then(Option::take) {
                self.table.insert(
                    id,
                    Entry {
                        element: el,
                        chromium,
                    },
                );
            }
        });
        self.last_hwnd = hwnd;
        let header = Header {
            title: title.clone(),
            hwnd,
            process: req["process"].as_str().unwrap_or("").to_string(),
            url: url.clone(),
        };
        let mut matches = 0usize;
        let text = if finding {
            let limit = req["limit"].as_u64().unwrap_or(25) as usize;
            let hits = keymate_ui::find(&root, name, role, limit);
            matches = hits.len();
            let mut s = format!(
                "{} match(es) in window {:?} hwnd={}\n",
                hits.len(),
                title,
                hwnd
            );
            for h in hits {
                s.push_str(&keymate_ui::node_line_with(h, bounds));
                s.push('\n');
            }
            s
        } else {
            keymate_ui::render_with(&header, &root, &stats, bounds)
        };
        if finding && matches == 0 && !include_offscreen && req["no_widen"] != true {
            // nothing on screen: look at the whole window before giving up
            let mut wide = req.clone();
            wide["include_offscreen"] = json!(true);
            wide["fresh"] = json!(false); // the fetch above is current; only the offscreen filter differs
            return self.snapshot(&wide);
        }
        json!({
            "ok": true, "matches": matches, "text": text, "title": title, "url": url, "hwnd": hwnd,
            "nodes": stats.kept, "raw_nodes": raw_count, "truncated": stats.truncated,
            "fetch_ms": fetch_ms, "cached": from_cache, "total_ms": t0.elapsed().as_millis() as u64,
        })
    }

    fn entry(&self, req: &Value) -> Result<(u32, &Entry), Value> {
        let label = req["ref"].as_str().unwrap_or("");
        let Some(id) = keymate_ui::parse_ref(label) else {
            return Err(err(format!("{label:?} is not an element ref like e12")));
        };
        match self.table.get(&id) {
            Some(e) => Ok((id, e)),
            None => Err(err(format!(
                "ref e{id} is not in the latest snapshot; take a new snapshot (refs only live until the next snapshot)"
            ))),
        }
    }

    fn live_rect(e: &IUIAutomationElement) -> Option<Rect> {
        // SAFETY: property getter on a live element.
        let r = unsafe { e.CurrentBoundingRectangle() }.ok()?;
        Some(Rect {
            x: r.left,
            y: r.top,
            w: r.right - r.left,
            h: r.bottom - r.top,
        })
    }

    fn act(&mut self, req: &Value) -> Value {
        // whatever the action does, the next snapshot must look at the window again
        self.cache = None;
        let (id, entry) = match self.entry(req) {
            Ok(v) => v,
            Err(e) => return e,
        };
        let e = &entry.element;
        let stale = |c: windows::core::Error| {
            let m = crate::worker::message_for(c.code());
            if m == crate::worker::MSG_GONE {
                format!("e{id} is gone from the screen; take a new snapshot")
            } else {
                m.to_string()
            }
        };
        // SAFETY: property getters on a live element.
        let enabled = match unsafe { e.CurrentIsEnabled() } {
            Ok(b) => b.as_bool(),
            Err(c) => return err(stale(c)),
        };
        let action = req["action"].as_str().unwrap_or("click");
        if !enabled && action != "scroll_to" {
            return err(format!("e{id} is disabled"));
        }
        let Some(mut rect) = Self::live_rect(e) else {
            return err(format!(
                "e{id} is gone from the screen; take a new snapshot"
            ));
        };
        let pointer = |rect: &Rect, why: &str| {
            let (x, y) = rect.centre();
            json!({"ok": true, "used": "pointer", "x": x, "y": y, "note": why})
        };
        match action {
            "scroll_to" => {
                if let Some(p) = has::<IUIAutomationScrollItemPattern>(e, UIA_ScrollItemPatternId) {
                    // SAFETY: live pattern.
                    if let Err(c) = unsafe { p.ScrollIntoView() } {
                        return err(stale(c));
                    }
                    rect = Self::live_rect(e).unwrap_or(rect);
                    let (x, y) = rect.centre();
                    json!({"ok": true, "used": "scroll_item", "x": x, "y": y})
                } else {
                    err(format!("e{id} cannot be scrolled into view; scroll its container with the scroll tool"))
                }
            }
            "focus" => {
                // Real UIA focus reaches elements a pointer cannot (offscreen, tiny or covered inputs) and moves the
                // page's focus without a click.
                if unsafe { e.SetFocus() }.is_ok() {
                    let (x, y) = rect.centre();
                    return json!({"ok": true, "used": "focus", "focused": true, "x": x, "y": y});
                }
                pointer(&rect, "focus by clicking the element with the seat pointer")
            }
            "click" => {
                // offscreen: bring it on screen first so a pointer click lands
                if unsafe { e.CurrentIsOffscreen() }
                    .map(|b| b.as_bool())
                    .unwrap_or(false)
                {
                    if let Some(p) =
                        has::<IUIAutomationScrollItemPattern>(e, UIA_ScrollItemPatternId)
                    {
                        let _ = unsafe { p.ScrollIntoView() };
                        rect = Self::live_rect(e).unwrap_or(rect);
                    }
                }
                if req["mode"].as_str() == Some("pointer") {
                    return pointer(&rect, "pointer requested");
                }
                // still offscreen (a hidden input): no pointer can reach it, focus it instead
                if unsafe { e.CurrentIsOffscreen() }
                    .map(|b| b.as_bool())
                    .unwrap_or(false)
                    && unsafe { e.SetFocus() }.is_ok()
                {
                    let (x, y) = rect.centre();
                    return json!({"ok": true, "used": "focus", "focused": true, "x": x, "y": y});
                }
                let (x, y) = rect.centre();
                let done = |used: &str| json!({"ok": true, "used": used, "x": x, "y": y});
                // SAFETY: patterns are live references of this element.
                unsafe {
                    if let Some(p) = has::<IUIAutomationInvokePattern>(e, UIA_InvokePatternId) {
                        return match p.Invoke() {
                            Ok(()) => done("invoke"),
                            Err(c) => err(stale(c)),
                        };
                    }
                    if let Some(p) = has::<IUIAutomationTogglePattern>(e, UIA_TogglePatternId) {
                        return match p.Toggle() {
                            Ok(()) => done("toggle"),
                            Err(c) => err(stale(c)),
                        };
                    }
                    if let Some(p) =
                        has::<IUIAutomationSelectionItemPattern>(e, UIA_SelectionItemPatternId)
                    {
                        return match p.Select() {
                            Ok(()) => done("select"),
                            Err(c) => err(stale(c)),
                        };
                    }
                    if let Some(p) =
                        has::<IUIAutomationExpandCollapsePattern>(e, UIA_ExpandCollapsePatternId)
                    {
                        let open = p
                            .CurrentExpandCollapseState()
                            .map(|s| s == ExpandCollapseState_Expanded)
                            .unwrap_or(false);
                        let r = if open { p.Collapse() } else { p.Expand() };
                        return match r {
                            Ok(()) => done("expand_collapse"),
                            Err(c) => err(stale(c)),
                        };
                    }
                }
                pointer(&rect, "no pattern; clicking at the centre")
            }
            "type" => {
                if unsafe { e.CurrentIsPassword() }
                    .map(|b| b.as_bool())
                    .unwrap_or(false)
                {
                    return err("password fields are excluded from automation");
                }
                let text = req["value"].as_str().unwrap_or("");
                let clear = req["clear"].as_bool().unwrap_or(false);
                // Chromium inputs do not always raise input events for SetValue; real keystrokes are reliable.
                let prefer_keys = entry.chromium || req["mode"].as_str() == Some("keyboard");
                if !prefer_keys {
                    if let Some(p) = has::<IUIAutomationValuePattern>(e, UIA_ValuePatternId) {
                        // SAFETY: live pattern.
                        unsafe {
                            if !p.CurrentIsReadOnly().map(|b| b.as_bool()).unwrap_or(false) {
                                let cur = if clear {
                                    String::new()
                                } else {
                                    p.CurrentValue().map(|b| b.to_string()).unwrap_or_default()
                                };
                                let full = format!("{cur}{text}");
                                if p.SetValue(&BSTR::from(full.as_str())).is_ok() {
                                    let (x, y) = rect.centre();
                                    return json!({"ok": true, "used": "value", "x": x, "y": y});
                                }
                            }
                        }
                    }
                }
                let (x, y) = rect.centre();
                // focus the field itself: no pointer click needed (and none can land in a window on top)
                let focused = unsafe { e.SetFocus() }.is_ok();
                json!({"ok": true, "used": "keyboard", "focused": focused, "x": x, "y": y})
            }
            "select_option" => {
                self.select_option(e, req["value"].as_str().unwrap_or(""), id, &rect)
            }
            other => err(format!("unknown element action {other:?}")),
        }
    }

    fn find_named(&self, scope: &IUIAutomationElement, name: &str) -> Option<IUIAutomationElement> {
        // SAFETY: plain UIA calls on live references.
        unsafe {
            let cond = self
                .uia
                .CreatePropertyCondition(UIA_NamePropertyId, &VARIANT::from(BSTR::from(name)))
                .ok()?;
            scope.FindFirst(TreeScope_Descendants, &cond).ok()
        }
    }

    fn select_option(&self, e: &IUIAutomationElement, option: &str, id: u32, rect: &Rect) -> Value {
        let ec = has::<IUIAutomationExpandCollapsePattern>(e, UIA_ExpandCollapsePatternId);
        let mut target = self.find_named(e, option);
        let mut expanded = false;
        if target.is_none() {
            if let Some(p) = &ec {
                // SAFETY: live pattern.
                if unsafe { p.Expand() }.is_ok() {
                    expanded = true;
                    for _ in 0..10 {
                        std::thread::sleep(Duration::from_millis(40));
                        target = self.find_named(e, option).or_else(|| {
                            // popups may hang off the desktop root
                            unsafe { self.uia.GetRootElement() }
                                .ok()
                                .and_then(|r| self.find_named(&r, option))
                        });
                        if target.is_some() {
                            break;
                        }
                    }
                }
            }
        }
        let Some(t) = target else {
            return err(format!("option {option:?} not found in e{id}"));
        };
        // SAFETY: live patterns.
        let ok = unsafe {
            if let Some(p) =
                has::<IUIAutomationSelectionItemPattern>(&t, UIA_SelectionItemPatternId)
            {
                p.Select().is_ok()
            } else if let Some(p) = has::<IUIAutomationInvokePattern>(&t, UIA_InvokePatternId) {
                p.Invoke().is_ok()
            } else {
                false
            }
        };
        if expanded {
            if let Some(p) = &ec {
                let _ = unsafe { p.Collapse() };
            }
        }
        if ok {
            let (x, y) = rect.centre();
            json!({"ok": true, "used": "select", "x": x, "y": y})
        } else {
            err(format!(
                "option {option:?} cannot be selected through automation"
            ))
        }
    }
}

fn has<T: Interface>(e: &IUIAutomationElement, id: UIA_PATTERN_ID) -> Option<T> {
    // SAFETY: unsupported patterns return an error which maps to None.
    unsafe { e.GetCurrentPatternAs::<T>(id) }.ok()
}

fn find_url(root: &Node) -> Option<String> {
    let mut url = None;
    keymate_ui::walk(root, &mut |n| {
        if url.is_none() && n.role == "document" {
            if let Some(v) = &n.value {
                if v.contains("://") || v.starts_with("about:") {
                    url = Some(v.clone());
                }
            }
        }
    });
    url
}

fn build(
    el: &IUIAutomationElement,
    elems: &mut Vec<IUIAutomationElement>,
    depth: usize,
    count: &mut usize,
) -> Node {
    *count += 1;
    // SAFETY: cached property getters on elements returned by the cache request.
    unsafe {
        let ct = el.CachedControlType().map(|c| c.0).unwrap_or(0);
        let role = role_name(ct);
        let name = el.CachedName().map(|b| b.to_string()).unwrap_or_default();
        let r = el.CachedBoundingRectangle().unwrap_or_default();
        let offscreen = el.CachedIsOffscreen().map(|b| b.as_bool()).unwrap_or(false);
        let enabled = el.CachedIsEnabled().map(|b| b.as_bool()).unwrap_or(true);
        let focused = el
            .CachedHasKeyboardFocus()
            .map(|b| b.as_bool())
            .unwrap_or(false);
        let password = el.CachedIsPassword().map(|b| b.as_bool()).unwrap_or(false);
        let gp = |id| el.GetCachedPropertyValue(id);
        let invoke = bool_of(gp(UIA_IsInvokePatternAvailablePropertyId));
        let toggle = bool_of(gp(UIA_IsTogglePatternAvailablePropertyId));
        let selitem = bool_of(gp(UIA_IsSelectionItemPatternAvailablePropertyId));
        let valuep = bool_of(gp(UIA_IsValuePatternAvailablePropertyId));
        let expand = bool_of(gp(UIA_IsExpandCollapsePatternAvailablePropertyId));
        let range = bool_of(gp(UIA_IsRangeValuePatternAvailablePropertyId));
        let readonly = bool_of(gp(UIA_ValueIsReadOnlyPropertyId));
        let mut states = Vec::new();
        let mut value = None;
        if valuep {
            value = str_of(gp(UIA_ValueValuePropertyId));
        }
        if password {
            states.push("password".to_string());
            value = None;
        }
        if toggle {
            match i32_of(gp(UIA_ToggleToggleStatePropertyId)) {
                Some(1) => states.push("checked".into()),
                Some(2) => states.push("mixed".into()),
                _ => {}
            }
        }
        if selitem && bool_of(gp(UIA_SelectionItemIsSelectedPropertyId)) {
            states.push("selected".into());
        }
        if expand {
            match i32_of(gp(UIA_ExpandCollapseExpandCollapseStatePropertyId)) {
                Some(1) => states.push("expanded".into()),
                Some(0) => states.push("collapsed".into()),
                _ => {}
            }
        }
        if !enabled {
            states.push("disabled".into());
        }
        if focused {
            states.push("focused".into());
        }
        if valuep && readonly && role == "edit" {
            states.push("readonly".into());
        }
        let actionable = invoke
            || toggle
            || selitem
            || expand
            || range
            || (valuep && !readonly && role != "document")
            || role == "edit";
        let handle = elems.len();
        elems.push(el.clone());
        let mut children = Vec::new();
        if depth < MAX_RAW_DEPTH && !matches!(role, "scrollbar" | "thumb" | "separator") {
            if let Ok(arr) = el.GetCachedChildren() {
                let n = arr.Length().unwrap_or(0);
                for i in 0..n {
                    if *count >= MAX_RAW_NODES {
                        break;
                    }
                    if let Ok(c) = arr.GetElement(i) {
                        children.push(build(&c, elems, depth + 1, count));
                    }
                }
            }
        }
        Node {
            handle,
            role: role.to_string(),
            name,
            value,
            states,
            rect: Rect {
                x: r.left,
                y: r.top,
                w: r.right - r.left,
                h: r.bottom - r.top,
            },
            offscreen,
            actionable,
            key: String::new(),
            ref_id: None,
            children,
        }
    }
}

/// Runs the session loop on stdin/stdout until stdin closes.
pub fn run_loop() -> std::process::ExitCode {
    use std::io::{BufRead, Write};
    let mut session = match Session::new() {
        Ok(s) => s,
        Err(_) => return std::process::ExitCode::from(2),
    };
    let stdin = std::io::stdin();
    let mut out = std::io::stdout().lock();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let resp = match serde_json::from_str::<Value>(&line) {
            Ok(req) => {
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| session.handle(&req)))
                    .unwrap_or_else(|_| err("automation provider failed"))
            }
            Err(_) => err("invalid automation request"),
        };
        if writeln!(out, "{resp}").and_then(|_| out.flush()).is_err() {
            break;
        }
    }
    std::process::ExitCode::SUCCESS
}
