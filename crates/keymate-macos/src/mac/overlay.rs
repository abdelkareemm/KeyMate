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
    /// Presentation tool for the primary button (None = presentation ink off).
    tool: Option<Tool>,
    /// Ink to clear on the next pump.
    clear_ink: bool,
    /// Ink still on screen or animating (laser fade), so the pump keeps running.
    ink_live: bool,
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
thread_local! { static INK:RefCell<InkState>=RefCell::default(); }
/// Presentation ink, kept on the main thread: the pure model shared with Windows plus one full-screen
/// click-through window under the pointers.
#[derive(Default)]
struct InkState {
    model: keymate_overlay::InkModel,
    pens: keymate_overlay::PenTracker,
    pending: keymate_overlay::Change,
    layer: Option<InkLayer>,
}
struct InkLayer {
    window: Retained<AnyObject>,
    view: Retained<AnyObject>,
    /// CG points of the top-left corner and the pixel density the canvas is drawn at.
    origin: (f64, f64),
    scale: f64,
    persistent: keymate_overlay::Canvas,
    had_laser: bool,
}
/// Paints new strokes and the laser trails and shows the result. Returns whether ink remains on screen.
unsafe fn draw_ink(
    st: &mut InkState,
    area: (f64, f64, f64, f64),
    main_height: f64,
    scale: f64,
    now: Instant,
) -> bool {
    use keymate_overlay::{Canvas, Change, Rgba};
    let change = std::mem::take(&mut st.pending);
    if st.model.is_empty() {
        if let Some(l) = st.layer.take() {
            let _: () = msg_send![&*l.window, orderOut: std::ptr::null::<AnyObject>()];
        }
        return false;
    }
    let (pw, ph) = (
        (area.2 * scale).round().max(1.0) as usize,
        (area.3 * scale).round().max(1.0) as usize,
    );
    let frame = NSRect::new(
        NSPoint::new(area.0, main_height - area.1 - area.3),
        NSSize::new(area.2, area.3),
    );
    let stale = st.layer.as_ref().is_none_or(|l| {
        l.origin != (area.0, area.1)
            || l.scale != scale
            || l.persistent.width != pw
            || l.persistent.height != ph
    });
    if stale {
        if let Some(l) = st.layer.take() {
            let _: () = msg_send![&*l.window, orderOut: std::ptr::null::<AnyObject>()];
        }
        let alloc: objc2::rc::Allocated<AnyObject> = msg_send![PointerWindow::class(), alloc];
        let w: Retained<AnyObject> =
            msg_send![alloc,initWithContentRect:frame,styleMask:0usize,backing:2usize,defer:false];
        let _: () = msg_send![&*w, setReleasedWhenClosed: false];
        let _: () = msg_send![&*w, setOpaque: false];
        let _: () = msg_send![&*w, setIgnoresMouseEvents: true];
        let _: () = msg_send![&*w, setHasShadow: false];
        let clear: *mut AnyObject = msg_send![class!(NSColor), clearColor];
        let _: () = msg_send![&*w, setBackgroundColor: clear];
        // Just under the pointer windows, on every Space.
        let _: () = msg_send![&*w, setLevel: super::ffi::CGWindowLevelForKey(14) as isize - 1];
        let _: () = msg_send![&*w, setCollectionBehavior: (1usize | 16 | 64 | 256)];
        let alloc: objc2::rc::Allocated<AnyObject> = msg_send![class!(NSImageView), alloc];
        let view: Retained<AnyObject> =
            msg_send![alloc, initWithFrame: NSRect::new(NSPoint::new(0.0, 0.0), frame.size)];
        let _: () = msg_send![&*view, setImageScaling: 1usize];
        let _: () = msg_send![&*w, setContentView:&*view];
        let _: () = msg_send![&*w, orderFrontRegardless];
        st.model.painted = 0;
        st.layer = Some(InkLayer {
            window: w,
            view,
            origin: (area.0, area.1),
            scale,
            persistent: Canvas::new(pw, ph),
            had_laser: false,
        });
    }
    let Some(l) = st.layer.as_mut() else {
        return false;
    };
    let k = scale as f32;
    let at = |p: (f32, f32)| ((p.0 - area.0 as f32) * k, (p.1 - area.1 as f32) * k);
    let mut dirty = stale || change != Change::None;
    if change == Change::Rebuilt || st.model.painted > st.model.segments.len() {
        l.persistent.clear();
        st.model.painted = 0;
        dirty = true;
    }
    for seg in &st.model.segments[st.model.painted..] {
        let (a, b) = (at(seg.a), at(seg.b));
        l.persistent
            .line(a.0, a.1, b.0, b.1, seg.width * k, seg.paint_color());
        dirty = true;
    }
    st.model.painted = st.model.segments.len();
    let has_laser = !st.model.lasers.is_empty();
    if !(dirty || has_laser || l.had_laser) {
        return true;
    }
    l.had_laser = has_laser;
    let mut laser_canvas = None;
    if has_laser {
        let mut c = l.persistent.clone();
        let life = keymate_overlay::ink::LASER_LIFETIME.as_secs_f32();
        for laser in st.model.lasers.values() {
            let pts: Vec<_> = laser.points.iter().collect();
            let size = laser.size * k;
            for w in pts.windows(2) {
                let age = (now.saturating_duration_since(w[1].stamp).as_secs_f32() / life)
                    .clamp(0.0, 1.0);
                let (a, b) = (at(w[0].at), at(w[1].at));
                c.line(
                    a.0,
                    a.1,
                    b.0,
                    b.1,
                    size * 0.6,
                    laser.color.with_alpha((1.0 - age) * 200.0 / 255.0),
                );
            }
            if let Some(head) = pts.last() {
                let fade = 1.0
                    - (now.saturating_duration_since(head.stamp).as_secs_f32() / life)
                        .clamp(0.0, 1.0);
                let (x, y) = at(head.at);
                c.fill_circle(
                    x,
                    y,
                    size * 1.4,
                    laser.color.with_alpha(70.0 / 255.0 * fade),
                );
                c.fill_circle(x, y, size * 0.5 + 1.5 * k, Rgba::WHITE.with_alpha(fade));
                c.fill_circle(x, y, size * 0.5, laser.color.with_alpha(fade));
            }
        }
        laser_canvas = Some(c);
    }
    let canvas = laser_canvas.as_ref().unwrap_or(&l.persistent);
    let alloc: objc2::rc::Allocated<AnyObject> = msg_send![class!(NSBitmapImageRep), alloc];
    let space = NSString::from_str("NSDeviceRGBColorSpace");
    let rep: Option<Retained<AnyObject>> = msg_send![alloc,initWithBitmapDataPlanes:std::ptr::null_mut::<*mut u8>(),pixelsWide:pw as isize,pixelsHigh:ph as isize,bitsPerSample:8isize,samplesPerPixel:4isize,hasAlpha:true,isPlanar:false,colorSpaceName:&*space,bitmapFormat:0usize,bytesPerRow:(pw*4) as isize,bitsPerPixel:32isize];
    let Some(rep) = rep else { return true };
    let dst: *mut u8 = msg_send![&*rep, bitmapData];
    if dst.is_null() {
        return true;
    }
    let out = std::slice::from_raw_parts_mut(dst, pw * ph * 4);
    for (o, p) in out.chunks_exact_mut(4).zip(&canvas.px) {
        let b = p.to_le_bytes();
        o.copy_from_slice(&[b[2], b[1], b[0], b[3]]);
    }
    let _: () = msg_send![&*rep, setSize: frame.size];
    let alloc: objc2::rc::Allocated<AnyObject> = msg_send![class!(NSImage), alloc];
    let image: Retained<AnyObject> = msg_send![alloc, initWithSize: frame.size];
    let _: () = msg_send![&*image, addRepresentation:&*rep];
    let _: () = msg_send![&*l.view, setImage:&*image];
    true
}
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
    /// Enables presentation ink with the given primary-button tool, or turns it off and wipes it (`None`).
    pub fn set_presentation(&self, tool: Option<Tool>) -> super::Result<()> {
        let mut s = self.0.lock().unwrap_or_else(|p| p.into_inner());
        s.tool = tool;
        if tool.is_none() {
            s.clear_ink = true;
        }
        drop(s);
        self.schedule(0);
        Ok(())
    }
    pub fn clear_ink(&self) -> super::Result<()> {
        self.0.lock().unwrap_or_else(|p| p.into_inner()).clear_ink = true;
        self.schedule(0);
        Ok(())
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
        let (frames, fresh, tool, clear) = {
            let mut shared = self.0.lock().unwrap_or_else(|p| p.into_inner());
            let clear = std::mem::take(&mut shared.clear_ink);
            let (frames, fresh) = match shared.frames.take() {
                Some(frames) => {
                    shared.last_frames = frames.clone();
                    (frames, true)
                }
                None if !shared.located.is_empty()
                    || !shared.released.is_empty()
                    || shared.ink_live
                    || clear =>
                {
                    (shared.last_frames.clone(), false)
                }
                None => return,
            };
            (frames, fresh, shared.tool, clear)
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
        let now = Instant::now();
        let ink_animating = INK.with(|ink| {
            let mut ink = ink.borrow_mut();
            let st = &mut *ink;
            if clear || tool.is_none() {
                st.pending = st.pending.merge(st.model.clear());
            }
            if let (Some(tool), true) = (tool, fresh) {
                for f in frames.iter().filter(|f| f.visible) {
                    let c = st.pens.apply(
                        &mut st.model,
                        tool,
                        &f.id,
                        (f.x as f32, f.y as f32),
                        f.buttons,
                        f.style.color,
                        f.style.size,
                        now,
                    );
                    st.pending = st.pending.merge(c);
                }
            }
            st.model.expire(now);
            !st.model.lasers.is_empty()
        });
        if !located.0.is_empty() || !located.1.is_empty() || ink_animating {
            // Keep the locate / release / laser animations running.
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
            // Union of every screen in CG points (top-left origin on the primary screen) for the ink layer.
            let (mut x0,mut y0,mut x1,mut y1)=(f64::MAX,f64::MAX,f64::MIN,f64::MIN);
            for i in 0..count{let sc:*mut AnyObject=msg_send![screens,objectAtIndex:i];let r:NSRect=msg_send![sc,frame];let top=main.size.height-(r.origin.y+r.size.height);x0=x0.min(r.origin.x);y0=y0.min(top);x1=x1.max(r.origin.x+r.size.width);y1=y1.max(top+r.size.height);}
            let live=INK.with(|ink|draw_ink(&mut ink.borrow_mut(),(x0,y0,x1-x0,y1-y0),main.size.height,scale,now));
            self.0.lock().unwrap_or_else(|p|p.into_inner()).ink_live=live;
        })
        });
        self.0
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .stats
            .frames += 1;
    }
}
