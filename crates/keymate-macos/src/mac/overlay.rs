//! Main-thread AppKit pointer overlays. Producers publish into a latest-frame slot.
pub use keymate_overlay::{OverlayStats, PointerFrame, Tool};
use objc2::{class, msg_send, rc::Retained, runtime::AnyObject, ClassType, MainThreadMarker};
use objc2_foundation::{NSObjectProtocol, NSPoint, NSRect, NSSize, NSString};
use std::{
    cell::RefCell,
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
objc2::define_class!(
    #[unsafe(super(objc2_app_kit::NSWindow))]
    #[thread_kind = objc2::MainThreadOnly]
    struct PointerWindow;
    unsafe impl NSObjectProtocol for PointerWindow {}
    impl PointerWindow {
        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key(&self)->bool {false}
        #[unsafe(method(canBecomeMainWindow))]
        fn can_become_main(&self)->bool {false}
        #[unsafe(method(keymateReassert:))]
        fn reassert(&self,_note:&AnyObject) { unsafe {
            let _:()=msg_send![self,setLevel:super::ffi::CGWindowLevelForKey(14) as isize];
            let _:()=msg_send![self,orderFrontRegardless];
        } }
    }
);
/// The label text as an 8-bit coverage mask (semibold system font), so the shared sprite code draws the same
/// rounded coloured pill as on Windows.
unsafe fn text_mask(text: &str, px: f64) -> Option<keymate_overlay::raster::Mask> {
    if text.is_empty() {
        return None;
    }
    let string = NSString::from_str(text);
    let weight: f64 = 0.3; // NSFontWeightSemibold
    let font: *mut AnyObject = msg_send![class!(NSFont),systemFontOfSize:px,weight:weight];
    let white: *mut AnyObject = msg_send![class!(NSColor), whiteColor];
    let attrs: Retained<AnyObject> = msg_send![class!(NSMutableDictionary), dictionary];
    let (kf, kc) = (NSString::from_str("NSFont"), NSString::from_str("NSColor"));
    let _: () = msg_send![&*attrs,setObject:font,forKey:&*kf];
    let _: () = msg_send![&*attrs,setObject:white,forKey:&*kc];
    let size: NSSize = msg_send![&*string,sizeWithAttributes:&*attrs];
    let (width, height) = (
        (size.width.ceil() as usize).max(1) + 2,
        (size.height.ceil() as usize).max(1),
    );
    let alloc: objc2::rc::Allocated<AnyObject> = msg_send![class!(NSBitmapImageRep), alloc];
    let space = NSString::from_str("NSDeviceRGBColorSpace");
    let rep: Retained<AnyObject> = msg_send![alloc,initWithBitmapDataPlanes:std::ptr::null_mut::<*mut u8>(),pixelsWide:width as isize,pixelsHigh:height as isize,bitsPerSample:8isize,samplesPerPixel:4isize,hasAlpha:true,isPlanar:false,colorSpaceName:&*space,bitmapFormat:0usize,bytesPerRow:(width*4) as isize,bitsPerPixel:32isize];
    let data: *mut u8 = msg_send![&*rep, bitmapData];
    if data.is_null() {
        return None;
    }
    std::ptr::write_bytes(data, 0, width * height * 4);
    let ctx: *mut AnyObject =
        msg_send![class!(NSGraphicsContext),graphicsContextWithBitmapImageRep:&*rep];
    if ctx.is_null() {
        return None;
    }
    let _: () = msg_send![class!(NSGraphicsContext), saveGraphicsState];
    let _: () = msg_send![class!(NSGraphicsContext),setCurrentContext:ctx];
    let _: () = msg_send![&*string,drawAtPoint:NSPoint::new(1.0,0.0),withAttributes:&*attrs];
    let _: () = msg_send![ctx, flushGraphics];
    let _: () = msg_send![class!(NSGraphicsContext), restoreGraphicsState];
    // Premultiplied RGBA of white text: the alpha byte is the coverage.
    let px = std::slice::from_raw_parts(data, width * height * 4);
    Some(keymate_overlay::raster::Mask {
        width,
        height,
        data: px.chunks_exact(4).map(|p| p[3]).collect(),
    })
}
// libdispatch (part of libSystem): run the AppKit work on the main queue, so pointers move even while the
// KeyMate window is hidden, minimised or idle (egui only repaints the window when something in it changes).
#[repr(C)]
struct DispatchQueue {
    _private: [u8; 0],
}
extern "C" {
    static _dispatch_main_q: DispatchQueue;
    fn dispatch_async_f(
        queue: *const DispatchQueue,
        ctx: *mut std::ffi::c_void,
        work: extern "C" fn(*mut std::ffi::c_void),
    );
    fn dispatch_after_f(
        when: u64,
        queue: *const DispatchQueue,
        ctx: *mut std::ffi::c_void,
        work: extern "C" fn(*mut std::ffi::c_void),
    );
    fn dispatch_time(when: u64, delta: i64) -> u64;
}
extern "C" fn pump_on_main(ctx: *mut std::ffi::c_void) {
    // SAFETY: ctx is the Arc leaked by `schedule`; reclaimed exactly once here.
    let shared = unsafe { Arc::from_raw(ctx as *const Mutex<Shared>) };
    shared.lock().unwrap_or_else(|p| p.into_inner()).scheduled = false;
    Handle(shared).pump();
}

#[derive(Default)]
struct Shared {
    scheduled: bool,
    logged_first: bool,
    frames: Option<Vec<PointerFrame>>,
    last_frames: Vec<PointerFrame>,
    stats: OverlayStats,
    located: HashMap<String, Instant>,
    released: HashMap<String, Instant>,
    buttons: HashMap<String, u32>,
}
#[derive(Clone)]
pub struct Handle(Arc<Mutex<Shared>>);
pub struct OverlayHost;
impl keymate_core::backend::OverlayBackend for Handle {
    type Error = super::Error;
    fn present(&mut self, pointers: &[keymate_core::backend::OverlayPointer]) -> super::Result<()> {
        self.update(keymate_overlay::backend_frames(pointers));
        Ok(())
    }
    fn hide(&mut self) -> super::Result<()> {
        self.hide_all();
        Ok(())
    }
}
thread_local! { static WINDOWS:RefCell<HashMap<String,Retained<AnyObject>>>=RefCell::default(); }
impl OverlayHost {
    pub fn start() -> super::Result<Handle> {
        if MainThreadMarker::new().is_none() {
            return Err(super::Error::Unsupported(
                "overlay creation outside main thread",
            ));
        }
        Ok(Handle(Arc::default()))
    }
}
impl Handle {
    pub fn update(&self, frames: Vec<PointerFrame>) {
        let mut s = self.0.lock().unwrap_or_else(|p| p.into_inner());
        if s.frames.is_none() && s.last_frames == frames {
            return; // nothing moved (the host refreshes on a timer)
        }
        if s.frames.is_some() {
            s.stats.skipped_frames += 1;
        }
        s.frames = Some(frames);
        drop(s);
        self.schedule(0);
    }
    /// Queues one `pump` on the main thread (coalesced), optionally after `delay_ms`.
    fn schedule(&self, delay_ms: u64) {
        {
            let mut s = self.0.lock().unwrap_or_else(|p| p.into_inner());
            if s.scheduled {
                return;
            }
            s.scheduled = true;
        }
        let ctx = Arc::into_raw(self.0.clone()) as *mut std::ffi::c_void;
        // SAFETY: the main queue is static; pump_on_main reclaims ctx.
        unsafe {
            let q = std::ptr::addr_of!(_dispatch_main_q);
            if delay_ms == 0 {
                dispatch_async_f(q, ctx, pump_on_main);
            } else {
                dispatch_after_f(
                    dispatch_time(0, delay_ms as i64 * 1_000_000),
                    q,
                    ctx,
                    pump_on_main,
                );
            }
        }
    }
    pub fn stats(&self) -> OverlayStats {
        self.0
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .stats
            .clone()
    }
    pub fn hide_all(&self) {
        self.update(Vec::new());
    }
    /// Desktop ink has no macOS renderer yet; report the capability instead of silently succeeding.
    pub fn set_presentation(&self, tool: Option<Tool>) -> super::Result<()> {
        if tool.is_none() {
            Ok(())
        } else {
            Err(super::Error::Unsupported("desktop presentation ink"))
        }
    }
    pub fn clear_ink(&self) -> super::Result<()> {
        Err(super::Error::Unsupported("desktop presentation ink"))
    }
    pub fn locate(&self, id: &str, _name: &str) {
        let mut s = self.0.lock().unwrap_or_else(|p| p.into_inner());
        s.stats.locates += 1;
        s.located.insert(id.to_owned(), Instant::now());
        drop(s);
        self.schedule(0);
    }
    /// Call from egui's main-thread update; never send AppKit objects to the input thread.
    pub fn pump(&self) {
        if MainThreadMarker::new().is_none() {
            return;
        }
        let frames = {
            let mut shared = self.0.lock().unwrap_or_else(|p| p.into_inner());
            match shared.frames.take() {
                Some(frames) => {
                    shared.last_frames = frames.clone();
                    frames
                }
                None if !shared.located.is_empty() || !shared.released.is_empty() => {
                    shared.last_frames.clone()
                }
                None => return,
            }
        };
        let located = {
            let mut s = self.0.lock().unwrap_or_else(|p| p.into_inner());
            s.located
                .retain(|_, t| t.elapsed() < Duration::from_secs(1));
            for f in &frames {
                if s.buttons.insert(f.id.clone(), f.buttons).unwrap_or(0) != 0 && f.buttons == 0 {
                    s.released.insert(f.id.clone(), Instant::now());
                }
            }
            s.released
                .retain(|_, t| t.elapsed() < Duration::from_millis(360));
            let visible = frames.iter().filter(|f| f.visible).count();
            if visible > 0 && !s.logged_first {
                s.logged_first = true;
                mlog!(
                    "overlay",
                    "showing {visible} pointer overlay(s); first at ({:.0}, {:.0})",
                    frames[0].x,
                    frames[0].y
                );
            } else if visible == 0 {
                s.logged_first = false;
            }
            (s.located.clone(), s.released.clone())
        };
        if !located.0.is_empty() || !located.1.is_empty() {
            // Keep the locate / release animations running.
            self.schedule(16);
        }
        objc2::rc::autoreleasepool(|_| {
            WINDOWS.with(|windows| unsafe {
            let mut windows=windows.borrow_mut();
            windows.retain(|id,w|{let keep=frames.iter().any(|f|f.id==*id&&f.visible);if !keep{let _:()=msg_send![&**w,orderOut:std::ptr::null::<AnyObject>()];}keep});
            // Cocoa y is measured up from the bottom of the primary (menu-bar) screen, screens[0], which is
            // also the origin of the CG coordinates the router uses; mainScreen is just the key window's screen.
            let screens:*mut AnyObject=msg_send![class!(NSScreen),screens];
            if screens.is_null(){mlog!("overlay","no screens");return;}
            let count:usize=msg_send![screens,count];
            if count==0{mlog!("overlay","no screens");return;}
            let screen:*mut AnyObject=msg_send![screens,objectAtIndex:0usize];
            let main:NSRect=msg_send![screen,frame];
            // Draw at the sharpest screen's pixel density (2 on Retina) and size the window in points.
            let mut scale:f64=1.0;
            for i in 0..count{let sc:*mut AnyObject=msg_send![screens,objectAtIndex:i];let f:f64=msg_send![sc,backingScaleFactor];if f.is_finite(){scale=scale.max(f.min(4.0));}}
            for f in frames.iter().filter(|f|f.visible){
                let label_px=(f.style.size*0.46).clamp(11.0,22.0).round() as f64;
                let label=if f.style.label.is_empty(){None}else{text_mask(&f.style.label.chars().take(64).collect::<String>(),label_px*scale)};
                let sprite=keymate_overlay::sprite::render(&f.style,scale as f32,&keymate_overlay::SpriteState{pressed:f.buttons!=0,ripple:located.1.get(&f.id).map(|t|(t.elapsed().as_secs_f32()/0.36).min(1.0)),locate:located.0.get(&f.id).map(|t|t.elapsed().as_secs_f32().min(1.0)),..Default::default()},label.as_ref());
                let (pw,ph)=(sprite.canvas.width as f64/scale,sprite.canvas.height as f64/scale);
                let rect=NSRect::new(NSPoint::new(f.x-sprite.hot_x as f64/scale,main.size.height-f.y-ph+sprite.hot_y as f64/scale),NSSize::new(pw,ph));
                let w=windows.entry(f.id.clone()).or_insert_with(||{
                    let alloc:objc2::rc::Allocated<AnyObject>=msg_send![PointerWindow::class(),alloc];
                    let w:Retained<AnyObject>=msg_send![alloc,initWithContentRect:rect,styleMask:0usize,backing:2usize,defer:false];
                    let _:()=msg_send![&*w,setReleasedWhenClosed:false];let _:()=msg_send![&*w,setOpaque:false];let _:()=msg_send![&*w,setIgnoresMouseEvents:true];let _:()=msg_send![&*w,setHasShadow:false];
                    let color:*mut AnyObject=msg_send![class!(NSColor),clearColor];let _:()=msg_send![&*w,setBackgroundColor:color];
                    // Public maximumWindow level; all Spaces, stationary, ignored by Cmd-`, full-screen auxiliary.
                    let _:()=msg_send![&*w,setLevel:super::ffi::CGWindowLevelForKey(14) as isize];let _:()=msg_send![&*w,setCollectionBehavior:(1usize|16|64|256)];
                    let center:*mut AnyObject=msg_send![class!(NSNotificationCenter),defaultCenter];
                    let name=NSString::from_str("NSApplicationDidChangeScreenParametersNotification");
                    let _:()=msg_send![center,addObserver:&*w,selector:objc2::sel!(keymateReassert:),name:&*name,object:std::ptr::null::<AnyObject>()];
                    let workspace:*mut AnyObject=msg_send![class!(NSWorkspace),sharedWorkspace];
                    let center:*mut AnyObject=msg_send![workspace,notificationCenter];
                    let name=NSString::from_str("NSWorkspaceDidWakeNotification");
                    let _:()=msg_send![center,addObserver:&*w,selector:objc2::sel!(keymateReassert:),name:&*name,object:std::ptr::null::<AnyObject>()];
                    w
                });
                // NSWindowSharingNone (0): shown on this screen, left out of ScreenCaptureKit / CGWindowList captures.
                let _:()=msg_send![&**w,setSharingType:if f.exclude_from_capture{0usize}else{1usize}];
                let alloc:objc2::rc::Allocated<AnyObject>=msg_send![class!(NSBitmapImageRep),alloc];
                let color=NSString::from_str("NSDeviceRGBColorSpace");
                let rep:Retained<AnyObject>=msg_send![alloc,initWithBitmapDataPlanes:std::ptr::null_mut::<*mut u8>(),pixelsWide:sprite.canvas.width as isize,pixelsHigh:sprite.canvas.height as isize,bitsPerSample:8isize,samplesPerPixel:4isize,hasAlpha:true,isPlanar:false,colorSpaceName:&*color,bitmapFormat:0usize,bytesPerRow:(sprite.canvas.width*4) as isize,bitsPerPixel:32isize];
                let dst:*mut u8=msg_send![&*rep,bitmapData];
                if dst.is_null(){continue;}
                for (i,p) in sprite.canvas.px.iter().enumerate(){let b=p.to_le_bytes();std::ptr::copy_nonoverlapping([b[2],b[1],b[0],b[3]].as_ptr(),dst.add(i*4),4);}
                let image_alloc:objc2::rc::Allocated<AnyObject>=msg_send![class!(NSImage),alloc];let _:()=msg_send![&*rep,setSize:NSSize::new(pw,ph)];
                let image:Retained<AnyObject>=msg_send![image_alloc,initWithSize:NSSize::new(pw,ph)];let _:()=msg_send![&*image,addRepresentation:&*rep];
                let view_alloc:objc2::rc::Allocated<AnyObject>=msg_send![class!(NSImageView),alloc];let view:Retained<AnyObject>=msg_send![view_alloc,initWithFrame:NSRect::new(NSPoint::new(0.0,0.0),NSSize::new(pw,ph))];let _:()=msg_send![&*view,setImageScaling:1usize];let _:()=msg_send![&*view,setImage:&*image];
                let container_alloc:objc2::rc::Allocated<AnyObject>=msg_send![class!(NSView),alloc];
                let container:Retained<AnyObject>=msg_send![container_alloc,initWithFrame:NSRect::new(NSPoint::new(0.0,0.0),rect.size)];
                let _:()=msg_send![&*container,addSubview:&*view];
                let _:()=msg_send![&**w,setContentView:&*container];let _:()=msg_send![&**w,setFrame:rect,display:true];let _:()=msg_send![&**w,orderFrontRegardless];
            }
        })
        });
        self.0
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .stats
            .frames += 1;
    }
}
