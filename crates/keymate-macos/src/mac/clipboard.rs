//! Memory-only per-person text pasteboards. Rich formats remain on the shared system pasteboard.
pub use keymate_platform::clipboard::{ClipboardSlotInfo, ClipboardStats};
use objc2::{class, msg_send, runtime::AnyObject};
use objc2_foundation::NSString;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Instant,
};

#[derive(Default)]
struct State {
    slots: HashMap<Arc<str>, (String, Instant)>,
    owner: Option<Arc<str>>,
    stats: ClipboardStats,
    ticket: u64,
    pending: Option<(Arc<str>, isize, Instant)>,
}
pub struct ClipboardBroker(Mutex<State>);
fn change_count() -> isize {
    objc2::rc::autoreleasepool(|_| unsafe {
        let pb: *mut AnyObject = msg_send![class!(NSPasteboard), generalPasteboard];
        msg_send![pb, changeCount]
    })
}
fn capture_pending(s: &mut State) {
    let Some((user, count, at)) = s.pending.take() else {
        return;
    };
    if change_count() == count {
        if at.elapsed().as_secs() < 2 {
            s.pending = Some((user, count, at));
        }
        return;
    }
    if let Some(text) = read().filter(|t| t.len() <= 16 * 1024 * 1024) {
        s.slots.insert(user.clone(), (text, Instant::now()));
        s.owner = Some(user);
        s.stats.copies_attributed += 1;
    }
}
fn read() -> Option<String> {
    // SAFETY: standard thread-safe NSPasteboard operations within an autorelease pool.
    objc2::rc::autoreleasepool(|_| unsafe {
        let pb: *mut AnyObject = msg_send![class!(NSPasteboard), generalPasteboard];
        let ty = NSString::from_str("public.utf8-plain-text");
        let s: Option<objc2::rc::Retained<NSString>> = msg_send![pb, stringForType: &*ty];
        s.map(|s| s.to_string())
    })
}
fn write(s: &str) -> bool {
    objc2::rc::autoreleasepool(|_| unsafe {
        let pb: *mut AnyObject = msg_send![class!(NSPasteboard), generalPasteboard];
        let _: isize = msg_send![pb, clearContents];
        let s = NSString::from_str(s);
        let ty = NSString::from_str("public.utf8-plain-text");
        let ok: bool = msg_send![pb, setString: &*s, forType: &*ty];
        ok
    })
}
impl ClipboardBroker {
    pub fn start() -> super::Result<Self> {
        Ok(Self(Mutex::default()))
    }
    pub fn note_copy(&self, user: &Arc<str>) {
        let mut s = self.0.lock().unwrap_or_else(|p| p.into_inner());
        capture_pending(&mut s);
        s.pending = Some((user.clone(), change_count(), Instant::now()));
    }
    pub fn note_click(&self, _user: &Arc<str>) {}
    pub fn request(&self, user: &Arc<str>) -> Option<u64> {
        let mut s = self.0.lock().unwrap_or_else(|p| p.into_inner());
        capture_pending(&mut s);
        let text = s.slots.get(user)?.0.clone();
        if !write(&text) {
            s.stats.swap_failures += 1;
            return None;
        }
        s.owner = Some(user.clone());
        s.stats.swaps += 1;
        s.ticket += 1;
        Some(s.ticket)
    }
    pub fn is_done(&self, ticket: u64) -> bool {
        ticket <= self.0.lock().unwrap_or_else(|p| p.into_inner()).ticket
    }
    pub fn transfer(&self, from: &str, to: &Arc<str>) -> bool {
        let mut s = self.0.lock().unwrap_or_else(|p| p.into_inner());
        capture_pending(&mut s);
        let Some((text, _)) = s.slots.get(from) else {
            return false;
        };
        let text = text.clone();
        s.slots.insert(to.clone(), (text, Instant::now()));
        true
    }
    pub fn clear_user(&self, user: &str) {
        let mut s = self.0.lock().unwrap_or_else(|p| p.into_inner());
        s.slots.remove(user);
        if s.pending
            .as_ref()
            .is_some_and(|(id, _, _)| id.as_ref() == user)
        {
            s.pending = None;
        }
        if s.owner.as_deref() == Some(user) {
            s.owner = None;
        }
    }
    pub fn slots(&self) -> Vec<ClipboardSlotInfo> {
        let mut s = self.0.lock().unwrap_or_else(|p| p.into_inner());
        capture_pending(&mut s);
        s.slots
            .iter()
            .map(|(id, (text, at))| ClipboardSlotInfo {
                user_id: id.clone(),
                formats: 1,
                bytes: text.len(),
                age_ms: at.elapsed().as_millis() as u64,
                on_system_clipboard: s.owner.as_ref() == Some(id),
            })
            .collect()
    }
    pub fn stats(&self) -> ClipboardStats {
        self.0
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .stats
            .clone()
    }
}
