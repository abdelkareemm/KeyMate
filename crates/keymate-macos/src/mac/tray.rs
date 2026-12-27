//! Native AppKit menu-bar status item. All methods run on the application main thread.
pub use keymate_platform::tray::{MenuEntry, TrayCallback, TrayEvent};
use objc2::{class, msg_send, rc::Retained, runtime::AnyObject, ClassType, MainThreadMarker};
use objc2_foundation::{NSObject, NSObjectProtocol, NSString};
use std::cell::RefCell;
thread_local! {static CALLBACK:RefCell<Option<TrayCallback>>=RefCell::default();}
objc2::define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = objc2::MainThreadOnly]
    struct MenuTarget;
    unsafe impl NSObjectProtocol for MenuTarget {}
    impl MenuTarget {
        #[unsafe(method(keymatePick:))]
        fn pick(&self,sender:&AnyObject){let id:isize=unsafe{msg_send![sender,tag]}; CALLBACK.with(|c|{if let Some(f)=c.borrow().as_ref(){f(TrayEvent::Pick(id as usize));}});}
    }
);
pub struct StatusItem {
    item: Retained<AnyObject>,
    target: Retained<AnyObject>,
}
fn build_menu(entries: &[MenuEntry], target: &AnyObject) -> Retained<AnyObject> {
    unsafe {
        let alloc: objc2::rc::Allocated<AnyObject> = msg_send![class!(NSMenu), alloc];
        let menu: Retained<AnyObject> = msg_send![alloc,initWithTitle:&*NSString::from_str("")];
        let _: () = msg_send![&*menu,setAutoenablesItems:false];
        for entry in entries {
            let (label, id, checked, enabled, sub) = match entry {
                MenuEntry::Separator => {
                    let item: *mut AnyObject = msg_send![class!(NSMenuItem), separatorItem];
                    let _: () = msg_send![&*menu,addItem:item];
                    continue;
                }
                MenuEntry::Item {
                    id,
                    label,
                    checked,
                    enabled,
                } => (label, *id, *checked, *enabled, None),
                MenuEntry::Submenu { label, items } => (label, 0, false, true, Some(items)),
            };
            let alloc: objc2::rc::Allocated<AnyObject> = msg_send![class!(NSMenuItem), alloc];
            let item: Retained<AnyObject> = msg_send![alloc,initWithTitle:&*NSString::from_str(label),action:objc2::sel!(keymatePick:),keyEquivalent:&*NSString::from_str("")];
            let _: () = msg_send![&*item,setTarget:target];
            let _: () = msg_send![&*item,setTag:id as isize];
            let _: () = msg_send![&*item,setState:if checked{1isize}else{0isize}];
            let _: () = msg_send![&*item,setEnabled:enabled];
            if let Some(items) = sub {
                let sub = build_menu(items, target);
                let _: () = msg_send![&*item,setSubmenu:&*sub];
            }
            let _: () = msg_send![&*menu,addItem:&*item];
        }
        menu
    }
}
impl StatusItem {
    pub fn start(
        tooltip: &str,
        _icon_rgba: Vec<u8>,
        _size: u32,
        on_event: TrayCallback,
    ) -> super::Result<Self> {
        if MainThreadMarker::new().is_none() {
            return Err(super::Error::Unsupported("menu bar outside main thread"));
        }
        unsafe {
            let bar: *mut AnyObject = msg_send![class!(NSStatusBar), systemStatusBar];
            let item: Retained<AnyObject> = msg_send![bar,statusItemWithLength:-1.0f64];
            let alloc: objc2::rc::Allocated<AnyObject> = msg_send![MenuTarget::class(), alloc];
            let target: Retained<AnyObject> = msg_send![alloc, init];
            let button: *mut AnyObject = msg_send![&*item, button];
            let _: () = msg_send![button,setTitle:&*NSString::from_str("KeyMate")];
            CALLBACK.with(|c| *c.borrow_mut() = Some(on_event));
            let result = Self { item, target };
            result.set_tooltip(tooltip);
            Ok(result)
        }
    }
    pub fn set_menu(&self, menu: Vec<MenuEntry>) {
        unsafe {
            let menu = build_menu(&menu, &self.target);
            let _: () = msg_send![&*self.item,setMenu:&*menu];
        }
    }
    pub fn set_tooltip(&self, tooltip: &str) {
        unsafe {
            let button: *mut AnyObject = msg_send![&*self.item, button];
            let _: () = msg_send![button,setToolTip:&*NSString::from_str(tooltip)];
        }
    }
}
impl Drop for StatusItem {
    fn drop(&mut self) {
        unsafe {
            let bar: *mut AnyObject = msg_send![class!(NSStatusBar), systemStatusBar];
            let _: () = msg_send![bar,removeStatusItem:&*self.item];
        }
        CALLBACK.with(|c| *c.borrow_mut() = None);
    }
}
