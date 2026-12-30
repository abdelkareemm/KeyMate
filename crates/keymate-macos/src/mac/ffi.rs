//! Raw declarations for the C frameworks KeyMate uses on macOS (CoreFoundation, CoreGraphics, IOKit HID,
//! Accessibility). Signatures follow Apple's SDK headers; only what KeyMate calls is declared.
//!
//! Safety: every function here is a plain C call. Callers own the CF objects returned by `Create`/`Copy`
//! functions and release them with [`CFRelease`] (see [`Cf`]).

#![allow(
    non_upper_case_globals,
    non_snake_case,
    dead_code,
    clippy::upper_case_acronyms
)]

use std::ffi::{c_char, c_void};

pub type CFTypeRef = *const c_void;
pub type CFAllocatorRef = *const c_void;
pub type CFStringRef = *const c_void;
pub type CFDictionaryRef = *const c_void;
pub type CFMutableDictionaryRef = *mut c_void;
pub type CFArrayRef = *const c_void;
pub type CFMutableArrayRef = *mut c_void;
pub type CFNumberRef = *const c_void;
pub type CFBooleanRef = *const c_void;
pub type CFDataRef = *const c_void;
pub type CFSetRef = *const c_void;
pub type CFRunLoopRef = *mut c_void;
pub type CFRunLoopSourceRef = *mut c_void;
pub type CFRunLoopTimerRef = *mut c_void;
pub type CFMachPortRef = *mut c_void;
pub type CFIndex = isize;
pub type CFTypeID = usize;
pub type Boolean = u8;

pub type CGEventRef = *mut c_void;
pub type CGEventSourceRef = *mut c_void;
pub type CGEventTapProxy = *mut c_void;
pub type CGImageRef = *mut c_void;
pub type CGColorSpaceRef = *mut c_void;
pub type CGDataProviderRef = *mut c_void;
pub type CGDirectDisplayID = u32;
pub type CGError = i32;
pub type CGWindowID = u32;

pub type IOHIDManagerRef = *mut c_void;
pub type IOHIDDeviceRef = *mut c_void;
pub type IOHIDValueRef = *mut c_void;
pub type IOHIDElementRef = *mut c_void;
pub type IOReturn = i32;
pub type IoService = u32;

pub type AXUIElementRef = *const c_void;
pub type AXValueRef = *const c_void;
pub type AXError = i32;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CGPoint {
    pub x: f64,
    pub y: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CGSize {
    pub width: f64,
    pub height: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CGRect {
    pub origin: CGPoint,
    pub size: CGSize,
}

#[repr(C)]
pub struct CFRunLoopTimerContext {
    pub version: CFIndex,
    pub info: *mut c_void,
    pub retain: *const c_void,
    pub release: *const c_void,
    pub copy_description: *const c_void,
}

pub type CGEventTapCallBack = extern "C" fn(
    proxy: CGEventTapProxy,
    kind: u32,
    event: CGEventRef,
    user: *mut c_void,
) -> CGEventRef;
pub type CFRunLoopTimerCallBack = extern "C" fn(timer: CFRunLoopTimerRef, info: *mut c_void);
pub type IOHIDDeviceCallback =
    extern "C" fn(ctx: *mut c_void, result: IOReturn, sender: *mut c_void, device: IOHIDDeviceRef);
pub type IOHIDValueCallback =
    extern "C" fn(ctx: *mut c_void, result: IOReturn, sender: *mut c_void, value: IOHIDValueRef);

pub const kCFStringEncodingUTF8: u32 = 0x0800_0100;
pub const kCFNumberSInt64Type: CFIndex = 4;
pub const kCFNumberSInt32Type: CFIndex = 3;
pub const kCFNumberFloat64Type: CFIndex = 6;

// CGEventTapLocation / placement / options
pub const kCGHIDEventTap: u32 = 0;
pub const kCGSessionEventTap: u32 = 1;
pub const kCGHeadInsertEventTap: u32 = 0;
pub const kCGEventTapOptionDefault: u32 = 0;
pub const kCGEventTapOptionListenOnly: u32 = 1;

// CGEventType
pub const kCGEventNull: u32 = 0;
pub const kCGEventLeftMouseDown: u32 = 1;
pub const kCGEventLeftMouseUp: u32 = 2;
pub const kCGEventRightMouseDown: u32 = 3;
pub const kCGEventRightMouseUp: u32 = 4;
pub const kCGEventMouseMoved: u32 = 5;
pub const kCGEventLeftMouseDragged: u32 = 6;
pub const kCGEventRightMouseDragged: u32 = 7;
pub const kCGEventKeyDown: u32 = 10;
pub const kCGEventKeyUp: u32 = 11;
pub const kCGEventFlagsChanged: u32 = 12;
pub const kCGEventScrollWheel: u32 = 22;
pub const kCGEventTabletPointer: u32 = 23;
pub const kCGEventTabletProximity: u32 = 24;
pub const kCGEventOtherMouseDown: u32 = 25;
pub const kCGEventOtherMouseUp: u32 = 26;
pub const kCGEventOtherMouseDragged: u32 = 27;
pub const kCGEventTapDisabledByTimeout: u32 = 0xFFFF_FFFE;
pub const kCGEventTapDisabledByUserInput: u32 = 0xFFFF_FFFF;

// CGEventField
pub const kCGMouseEventNumber: u32 = 0;
pub const kCGMouseEventClickState: u32 = 1;
pub const kCGMouseEventButtonNumber: u32 = 3;
pub const kCGMouseEventDeltaX: u32 = 4;
pub const kCGMouseEventDeltaY: u32 = 5;
pub const kCGKeyboardEventAutorepeat: u32 = 8;
pub const kCGKeyboardEventKeycode: u32 = 9;
pub const kCGScrollWheelEventDeltaAxis1: u32 = 11;
pub const kCGScrollWheelEventDeltaAxis2: u32 = 12;
pub const kCGScrollWheelEventIsContinuous: u32 = 88;
pub const kCGEventSourceUserData: u32 = 42;
pub const kCGEventSourceUnixProcessID: u32 = 41;
pub const kCGEventTargetUnixProcessID: u32 = 40;

// CGMouseButton
pub const kCGMouseButtonLeft: u32 = 0;
pub const kCGMouseButtonRight: u32 = 1;
pub const kCGMouseButtonCenter: u32 = 2;

// CGEventSourceStateID
pub const kCGEventSourceStatePrivate: i32 = -1;
pub const kCGEventSourceStateCombinedSessionState: i32 = 0;
pub const kCGEventSourceStateHIDSystemState: i32 = 1;

// CGScrollEventUnit
pub const kCGScrollEventUnitPixel: u32 = 0;
pub const kCGScrollEventUnitLine: u32 = 1;

// CGWindowListOption
pub const kCGWindowListOptionOnScreenOnly: u32 = 1 << 0;
pub const kCGWindowListExcludeDesktopElements: u32 = 1 << 4;
pub const kCGNullWindowID: u32 = 0;

// CGImage
pub const kCGImageAlphaPremultipliedFirst: u32 = 2;
pub const kCGBitmapByteOrder32Little: u32 = 2 << 12;
pub const kCGRenderingIntentDefault: i32 = 0;

// IOKit
pub const kIOReturnSuccess: IOReturn = 0;
pub const kIOReturnNotPermitted: IOReturn = 0xE000_02E2_u32 as i32;
pub const kIOHIDOptionsTypeNone: u32 = 0;
pub const kIOHIDRequestTypeListenEvent: u32 = 1;
pub const kIOHIDAccessTypeGranted: u32 = 0;
pub const kIOHIDAccessTypeDenied: u32 = 1;

// AXValueType
pub const kAXValueCGPointType: u32 = 1;
pub const kAXValueCGSizeType: u32 = 2;
pub const kAXErrorSuccess: AXError = 0;

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    pub static kCFAllocatorDefault: CFAllocatorRef;
    pub static kCFRunLoopDefaultMode: CFStringRef;
    pub static kCFRunLoopCommonModes: CFStringRef;
    pub static kCFBooleanTrue: CFBooleanRef;
    pub static kCFBooleanFalse: CFBooleanRef;
    pub static kCFTypeDictionaryKeyCallBacks: c_void;
    pub static kCFTypeDictionaryValueCallBacks: c_void;
    pub static kCFTypeArrayCallBacks: c_void;

    pub fn CFRetain(cf: CFTypeRef) -> CFTypeRef;
    pub fn CFRelease(cf: CFTypeRef);
    pub fn CFGetTypeID(cf: CFTypeRef) -> CFTypeID;
    pub fn CFStringGetTypeID() -> CFTypeID;
    pub fn CFNumberGetTypeID() -> CFTypeID;
    pub fn CFBooleanGetTypeID() -> CFTypeID;
    pub fn CFDictionaryGetTypeID() -> CFTypeID;
    pub fn CFBooleanGetValue(b: CFBooleanRef) -> Boolean;

    pub fn CFStringCreateWithCString(
        alloc: CFAllocatorRef,
        s: *const c_char,
        enc: u32,
    ) -> CFStringRef;
    pub fn CFStringCreateWithBytes(
        alloc: CFAllocatorRef,
        bytes: *const u8,
        len: CFIndex,
        enc: u32,
        external: Boolean,
    ) -> CFStringRef;
    pub fn CFStringGetLength(s: CFStringRef) -> CFIndex;
    pub fn CFStringGetMaximumSizeForEncoding(len: CFIndex, enc: u32) -> CFIndex;
    pub fn CFStringGetCString(s: CFStringRef, buf: *mut c_char, size: CFIndex, enc: u32)
        -> Boolean;

    pub fn CFNumberCreate(
        alloc: CFAllocatorRef,
        kind: CFIndex,
        value: *const c_void,
    ) -> CFNumberRef;
    pub fn CFNumberGetValue(n: CFNumberRef, kind: CFIndex, value: *mut c_void) -> Boolean;

    pub fn CFDictionaryCreateMutable(
        alloc: CFAllocatorRef,
        capacity: CFIndex,
        key_cb: *const c_void,
        value_cb: *const c_void,
    ) -> CFMutableDictionaryRef;
    pub fn CFDictionarySetValue(
        d: CFMutableDictionaryRef,
        key: *const c_void,
        value: *const c_void,
    );
    pub fn CFDictionaryGetValue(d: CFDictionaryRef, key: *const c_void) -> *const c_void;

    pub fn CFArrayCreateMutable(
        alloc: CFAllocatorRef,
        capacity: CFIndex,
        cb: *const c_void,
    ) -> CFMutableArrayRef;
    pub fn CFArrayAppendValue(a: CFMutableArrayRef, v: *const c_void);
    pub fn CFArrayGetCount(a: CFArrayRef) -> CFIndex;
    pub fn CFArrayGetValueAtIndex(a: CFArrayRef, i: CFIndex) -> *const c_void;

    pub fn CFSetGetCount(s: CFSetRef) -> CFIndex;
    pub fn CFSetGetValues(s: CFSetRef, values: *mut *const c_void);

    pub fn CFDataCreate(alloc: CFAllocatorRef, bytes: *const u8, len: CFIndex) -> CFDataRef;
    pub fn CFDataGetBytePtr(d: CFDataRef) -> *const u8;
    pub fn CFDataGetLength(d: CFDataRef) -> CFIndex;

    pub fn CFRunLoopGetCurrent() -> CFRunLoopRef;
    pub fn CFRunLoopGetMain() -> CFRunLoopRef;
    pub fn CFRunLoopRun();
    pub fn CFRunLoopRunInMode(mode: CFStringRef, seconds: f64, return_after_source: Boolean)
        -> i32;
    pub fn CFRunLoopStop(rl: CFRunLoopRef);
    pub fn CFRunLoopWakeUp(rl: CFRunLoopRef);
    pub fn CFRunLoopAddSource(rl: CFRunLoopRef, source: CFRunLoopSourceRef, mode: CFStringRef);
    pub fn CFRunLoopRemoveSource(rl: CFRunLoopRef, source: CFRunLoopSourceRef, mode: CFStringRef);
    pub fn CFRunLoopAddTimer(rl: CFRunLoopRef, timer: CFRunLoopTimerRef, mode: CFStringRef);
    pub fn CFRunLoopTimerInvalidate(timer: CFRunLoopTimerRef);
    pub fn CFRunLoopTimerCreate(
        alloc: CFAllocatorRef,
        fire_date: f64,
        interval: f64,
        flags: u64,
        order: CFIndex,
        callout: CFRunLoopTimerCallBack,
        context: *mut CFRunLoopTimerContext,
    ) -> CFRunLoopTimerRef;
    pub fn CFAbsoluteTimeGetCurrent() -> f64;
    pub fn CFMachPortCreateRunLoopSource(
        alloc: CFAllocatorRef,
        port: CFMachPortRef,
        order: CFIndex,
    ) -> CFRunLoopSourceRef;
    pub fn CFMachPortInvalidate(port: CFMachPortRef);
}

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    pub fn CGWindowLevelForKey(key: i32) -> i32;
    pub fn CGEventSourceButtonState(state: i32, button: u32) -> bool;
    /// Seconds since the last hardware event of `event_type` (`u32::MAX` = any input) in `state`.
    pub fn CGEventSourceSecondsSinceLastEventType(state: i32, event_type: u32) -> f64;
    pub fn CGEventTapCreate(
        tap: u32,
        place: u32,
        options: u32,
        events_of_interest: u64,
        callback: CGEventTapCallBack,
        user: *mut c_void,
    ) -> CFMachPortRef;
    pub fn CGEventTapEnable(tap: CFMachPortRef, enable: bool);
    pub fn CGEventTapIsEnabled(tap: CFMachPortRef) -> bool;

    pub fn CGEventCreate(source: CGEventSourceRef) -> CGEventRef;
    pub fn CGEventCreateCopy(event: CGEventRef) -> CGEventRef;
    pub fn CGEventCreateMouseEvent(
        source: CGEventSourceRef,
        kind: u32,
        at: CGPoint,
        button: u32,
    ) -> CGEventRef;
    pub fn CGEventCreateKeyboardEvent(
        source: CGEventSourceRef,
        keycode: u16,
        down: bool,
    ) -> CGEventRef;
    pub fn CGEventCreateScrollWheelEvent2(
        source: CGEventSourceRef,
        units: u32,
        wheel_count: u32,
        wheel1: i32,
        wheel2: i32,
        wheel3: i32,
    ) -> CGEventRef;
    pub fn CGEventKeyboardSetUnicodeString(event: CGEventRef, len: usize, chars: *const u16);
    pub fn CGEventGetType(event: CGEventRef) -> u32;
    pub fn CGEventSetType(event: CGEventRef, kind: u32);
    pub fn CGEventGetLocation(event: CGEventRef) -> CGPoint;
    pub fn CGEventSetLocation(event: CGEventRef, at: CGPoint);
    pub fn CGEventGetFlags(event: CGEventRef) -> u64;
    pub fn CGEventSetFlags(event: CGEventRef, flags: u64);
    pub fn CGEventGetIntegerValueField(event: CGEventRef, field: u32) -> i64;
    pub fn CGEventSetIntegerValueField(event: CGEventRef, field: u32, value: i64);
    pub fn CGEventGetDoubleValueField(event: CGEventRef, field: u32) -> f64;
    pub fn CGEventPost(tap: u32, event: CGEventRef);
    pub fn CGEventPostToPid(pid: i32, event: CGEventRef);
    pub fn CGEventSourceCreate(state: i32) -> CGEventSourceRef;
    pub fn CGEventSourceSetUserData(source: CGEventSourceRef, data: i64);
    pub fn CGEventSourceFlagsState(state: i32) -> u64;

    pub fn CGWarpMouseCursorPosition(at: CGPoint) -> CGError;
    pub fn CGAssociateMouseAndMouseCursorPosition(connected: bool) -> CGError;
    pub fn CGDisplayHideCursor(display: CGDirectDisplayID) -> CGError;
    pub fn CGDisplayShowCursor(display: CGDirectDisplayID) -> CGError;
    pub fn CGMainDisplayID() -> CGDirectDisplayID;
    pub fn CGGetActiveDisplayList(
        max: u32,
        displays: *mut CGDirectDisplayID,
        count: *mut u32,
    ) -> CGError;
    pub fn CGDisplayBounds(display: CGDirectDisplayID) -> CGRect;
    pub fn CGDisplayPixelsWide(display: CGDirectDisplayID) -> usize;
    pub fn CGDisplayCreateImage(display: CGDirectDisplayID) -> CGImageRef;

    pub fn CGImageGetWidth(image: CGImageRef) -> usize;
    pub fn CGImageGetHeight(image: CGImageRef) -> usize;
    pub fn CGImageGetBytesPerRow(image: CGImageRef) -> usize;
    pub fn CGImageGetBitsPerPixel(image: CGImageRef) -> usize;
    pub fn CGImageGetBitmapInfo(image: CGImageRef) -> u32;
    pub fn CGImageGetDataProvider(image: CGImageRef) -> CGDataProviderRef;
    pub fn CGDataProviderCopyData(provider: CGDataProviderRef) -> CFDataRef;
    pub fn CGDataProviderCreateWithCFData(data: CFDataRef) -> CGDataProviderRef;
    pub fn CGColorSpaceCreateDeviceRGB() -> CGColorSpaceRef;
    pub fn CGImageCreate(
        width: usize,
        height: usize,
        bits_per_component: usize,
        bits_per_pixel: usize,
        bytes_per_row: usize,
        space: CGColorSpaceRef,
        bitmap_info: u32,
        provider: CGDataProviderRef,
        decode: *const f64,
        should_interpolate: bool,
        intent: i32,
    ) -> CGImageRef;
    pub fn CGImageRelease(image: CGImageRef);
    pub fn CGColorSpaceRelease(space: CGColorSpaceRef);
    pub fn CGDataProviderRelease(provider: CGDataProviderRef);

    pub fn CGWindowListCopyWindowInfo(option: u32, relative_to: CGWindowID) -> CFArrayRef;
    pub fn CGRectMakeWithDictionaryRepresentation(dict: CFDictionaryRef, rect: *mut CGRect)
        -> bool;
    pub fn CGPreflightScreenCaptureAccess() -> bool;
    pub fn CGRequestScreenCaptureAccess() -> bool;
    pub fn CGPreflightListenEventAccess() -> bool;
    pub fn CGRequestListenEventAccess() -> bool;
    pub fn CGPreflightPostEventAccess() -> bool;
    pub fn CGRequestPostEventAccess() -> bool;
    pub fn CGSessionCopyCurrentDictionary() -> CFDictionaryRef;
}

#[link(name = "IOKit", kind = "framework")]
extern "C" {
    pub fn IOHIDManagerCreate(alloc: CFAllocatorRef, options: u32) -> IOHIDManagerRef;
    pub fn IOHIDManagerSetDeviceMatchingMultiple(manager: IOHIDManagerRef, multiple: CFArrayRef);
    pub fn IOHIDManagerRegisterDeviceMatchingCallback(
        manager: IOHIDManagerRef,
        callback: IOHIDDeviceCallback,
        ctx: *mut c_void,
    );
    pub fn IOHIDManagerRegisterDeviceRemovalCallback(
        manager: IOHIDManagerRef,
        callback: IOHIDDeviceCallback,
        ctx: *mut c_void,
    );
    pub fn IOHIDManagerRegisterInputValueCallback(
        manager: IOHIDManagerRef,
        callback: IOHIDValueCallback,
        ctx: *mut c_void,
    );
    pub fn IOHIDManagerScheduleWithRunLoop(
        manager: IOHIDManagerRef,
        rl: CFRunLoopRef,
        mode: CFStringRef,
    );
    pub fn IOHIDManagerUnscheduleFromRunLoop(
        manager: IOHIDManagerRef,
        rl: CFRunLoopRef,
        mode: CFStringRef,
    );
    pub fn IOHIDManagerOpen(manager: IOHIDManagerRef, options: u32) -> IOReturn;
    pub fn IOHIDManagerClose(manager: IOHIDManagerRef, options: u32) -> IOReturn;
    pub fn IOHIDManagerCopyDevices(manager: IOHIDManagerRef) -> CFSetRef;

    pub fn IOHIDDeviceGetProperty(device: IOHIDDeviceRef, key: CFStringRef) -> CFTypeRef;
    pub fn IOHIDDeviceGetService(device: IOHIDDeviceRef) -> IoService;
    pub fn IOHIDDeviceOpen(device: IOHIDDeviceRef, options: u32) -> IOReturn;
    pub fn IOHIDDeviceClose(device: IOHIDDeviceRef, options: u32) -> IOReturn;
    pub fn IORegistryEntryGetRegistryEntryID(entry: IoService, id: *mut u64) -> IOReturn;

    pub fn IOHIDValueGetElement(value: IOHIDValueRef) -> IOHIDElementRef;
    pub fn IOHIDValueGetIntegerValue(value: IOHIDValueRef) -> CFIndex;
    pub fn IOHIDValueGetTimeStamp(value: IOHIDValueRef) -> u64;
    pub fn IOHIDElementGetUsagePage(element: IOHIDElementRef) -> u32;
    pub fn IOHIDElementGetUsage(element: IOHIDElementRef) -> u32;
    pub fn IOHIDElementGetDevice(element: IOHIDElementRef) -> IOHIDDeviceRef;
    pub fn IOHIDElementIsRelative(element: IOHIDElementRef) -> Boolean;

    pub fn IOHIDCheckAccess(request: u32) -> u32;
    pub fn IOHIDRequestAccess(request: u32) -> bool;
}

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    pub static kAXTrustedCheckOptionPrompt: CFStringRef;
    pub fn AXIsProcessTrusted() -> bool;
    pub fn AXIsProcessTrustedWithOptions(options: CFDictionaryRef) -> bool;
    pub fn AXUIElementCreateApplication(pid: i32) -> AXUIElementRef;
    pub fn AXUIElementCreateSystemWide() -> AXUIElementRef;
    pub fn AXUIElementCopyAttributeValue(
        el: AXUIElementRef,
        attr: CFStringRef,
        value: *mut CFTypeRef,
    ) -> AXError;
    pub fn AXUIElementSetAttributeValue(
        el: AXUIElementRef,
        attr: CFStringRef,
        value: CFTypeRef,
    ) -> AXError;
    pub fn AXUIElementPerformAction(el: AXUIElementRef, action: CFStringRef) -> AXError;
    pub fn AXUIElementCopyElementAtPosition(
        app: AXUIElementRef,
        x: f32,
        y: f32,
        el: *mut AXUIElementRef,
    ) -> AXError;
    pub fn AXUIElementGetPid(el: AXUIElementRef, pid: *mut i32) -> AXError;
    pub fn AXUIElementSetMessagingTimeout(el: AXUIElementRef, seconds: f32) -> AXError;
    pub fn AXValueCreate(kind: u32, value: *const c_void) -> AXValueRef;
    pub fn AXValueGetValue(value: AXValueRef, kind: u32, out: *mut c_void) -> Boolean;
}

extern "C" {
    // libSystem (always linked)
    pub fn proc_name(pid: i32, buffer: *mut c_void, size: u32) -> i32;
    pub fn proc_pidpath(pid: i32, buffer: *mut c_void, size: u32) -> i32;
    pub fn getpid() -> i32;
    pub fn kill(pid: i32, sig: i32) -> i32;
    pub fn flock(fd: i32, op: i32) -> i32;
    pub fn mach_absolute_time() -> u64;
    pub fn mach_timebase_info(info: *mut MachTimebase) -> i32;
}

#[repr(C)]
#[derive(Default)]
pub struct MachTimebase {
    pub numer: u32,
    pub denom: u32,
}

pub const LOCK_EX: i32 = 2;
pub const LOCK_NB: i32 = 4;

// ---------------------------------------------------------------------------------------------------------------
// Small safe helpers

/// Owned CF object, released on drop.
pub struct Cf(pub CFTypeRef);

impl Cf {
    /// Takes ownership of a `Create`/`Copy` result (None when null).
    pub fn new(p: CFTypeRef) -> Option<Cf> {
        (!p.is_null()).then_some(Cf(p))
    }
    pub fn ptr(&self) -> CFTypeRef {
        self.0
    }
}

impl Drop for Cf {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: we own one reference to a valid CF object.
            unsafe { CFRelease(self.0) };
        }
    }
}

// SAFETY: CF objects used here (strings, numbers, dictionaries, arrays) are immutable after creation and CF
// reference counting is thread-safe.
unsafe impl Send for Cf {}
unsafe impl Sync for Cf {}

/// New CFString (owned).
pub fn cfstr(s: &str) -> Cf {
    // SAFETY: bytes/len describe a valid UTF-8 buffer for the duration of the call.
    let p = unsafe {
        CFStringCreateWithBytes(
            kCFAllocatorDefault,
            s.as_ptr(),
            s.len() as CFIndex,
            kCFStringEncodingUTF8,
            0,
        )
    };
    Cf(p)
}

/// Reads a CFString (borrowed); None when `p` is null or not a string.
pub fn string_of(p: CFTypeRef) -> Option<String> {
    if p.is_null() {
        return None;
    }
    // SAFETY: p is a valid CF object (checked non-null; callers pass CF values); type checked before use.
    unsafe {
        if CFGetTypeID(p) != CFStringGetTypeID() {
            return None;
        }
        let len = CFStringGetLength(p);
        let max = CFStringGetMaximumSizeForEncoding(len, kCFStringEncodingUTF8) + 1;
        let mut buf = vec![0u8; max.max(1) as usize];
        if CFStringGetCString(p, buf.as_mut_ptr().cast(), max, kCFStringEncodingUTF8) == 0 {
            return None;
        }
        let n = buf.iter().position(|b| *b == 0).unwrap_or(buf.len());
        buf.truncate(n);
        String::from_utf8(buf).ok()
    }
}

/// Reads a CFNumber (borrowed) as i64.
pub fn i64_of(p: CFTypeRef) -> Option<i64> {
    if p.is_null() {
        return None;
    }
    // SAFETY: type checked; value points at a live i64.
    unsafe {
        if CFGetTypeID(p) != CFNumberGetTypeID() {
            return None;
        }
        let mut v: i64 = 0;
        (CFNumberGetValue(p, kCFNumberSInt64Type, (&mut v as *mut i64).cast()) != 0).then_some(v)
    }
}

/// Reads a CFNumber (borrowed) as f64.
pub fn f64_of(p: CFTypeRef) -> Option<f64> {
    if p.is_null() {
        return None;
    }
    // SAFETY: type checked; value points at a live f64.
    unsafe {
        if CFGetTypeID(p) != CFNumberGetTypeID() {
            return None;
        }
        let mut v: f64 = 0.0;
        (CFNumberGetValue(p, kCFNumberFloat64Type, (&mut v as *mut f64).cast()) != 0).then_some(v)
    }
}

/// Reads a CFBoolean (borrowed).
pub fn bool_of(p: CFTypeRef) -> Option<bool> {
    if p.is_null() {
        return None;
    }
    // SAFETY: type checked before reading.
    unsafe {
        if CFGetTypeID(p) == CFBooleanGetTypeID() {
            Some(CFBooleanGetValue(p) != 0)
        } else {
            i64_of(p).map(|v| v != 0)
        }
    }
}

pub fn cfnum(v: i64) -> Cf {
    // SAFETY: value points at a live i64 for the call.
    Cf(unsafe {
        CFNumberCreate(
            kCFAllocatorDefault,
            kCFNumberSInt64Type,
            (&v as *const i64).cast(),
        )
    })
}

/// Value for `key` in a borrowed dictionary (borrowed result).
pub fn dict_get(d: CFDictionaryRef, key: &str) -> CFTypeRef {
    if d.is_null() {
        return std::ptr::null();
    }
    let k = cfstr(key);
    // SAFETY: d is a valid dictionary, k a valid key for the call.
    unsafe { CFDictionaryGetValue(d, k.ptr()) }
}

/// New mutable CF dictionary with CF-type callbacks (owned).
pub fn new_dict() -> Cf {
    // SAFETY: the callback tables are framework statics.
    Cf(unsafe {
        CFDictionaryCreateMutable(
            kCFAllocatorDefault,
            0,
            (&raw const kCFTypeDictionaryKeyCallBacks).cast(),
            (&raw const kCFTypeDictionaryValueCallBacks).cast(),
        )
    })
}

pub fn dict_set(d: &Cf, key: &str, value: CFTypeRef) {
    let k = cfstr(key);
    // SAFETY: d is our mutable dictionary; CF retains key and value.
    unsafe { CFDictionarySetValue(d.ptr() as CFMutableDictionaryRef, k.ptr(), value) };
}

/// Borrowed items of a borrowed CFArray.
pub fn array_items(a: CFArrayRef) -> Vec<CFTypeRef> {
    if a.is_null() {
        return Vec::new();
    }
    // SAFETY: a is a valid array; indices are in range.
    unsafe {
        (0..CFArrayGetCount(a))
            .map(|i| CFArrayGetValueAtIndex(a, i))
            .collect()
    }
}
