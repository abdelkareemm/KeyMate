//! Opt-in per-target detours: only a process with a router-created mapping is patched.
//! Setup runs from a message hook, outside DllMain/loader lock. Detours only read atomics.
use keymate_ipc::virtual_input::{VirtualInput, VirtualInputReader, CURSOR, FOCUS, MODIFIERS};
use minhook::MinHook;
use std::{
    ffi::c_void,
    sync::{
        atomic::{
            AtomicBool, AtomicUsize,
            Ordering::{Acquire, Release},
        },
        OnceLock,
    },
};
use windows_sys::Win32::{
    Foundation::{HWND, POINT},
    System::{
        LibraryLoader::*,
        SystemInformation::GetTickCount,
        Threading::{GetCurrentProcessId, GetCurrentThreadId},
    },
};

static READER: OnceLock<VirtualInputReader> = OnceLock::new();
static INSTALLING: AtomicBool = AtomicBool::new(false);
static INSTALLED: AtomicBool = AtomicBool::new(false);
static FAULTED: AtomicBool = AtomicBool::new(false);
static CURSOR_ORIG: AtomicUsize = AtomicUsize::new(0);
static PHYSICAL_ORIG: AtomicUsize = AtomicUsize::new(0);
static FOREGROUND_ORIG: AtomicUsize = AtomicUsize::new(0);
static ACTIVE_ORIG: AtomicUsize = AtomicUsize::new(0);
static FOCUS_ORIG: AtomicUsize = AtomicUsize::new(0);
static ASYNC_ORIG: AtomicUsize = AtomicUsize::new(0);
static KEY_ORIG: AtomicUsize = AtomicUsize::new(0);

struct ReadContext {
    flag: u32,
    state: Option<VirtualInput>,
}
extern "C" {
    fn KmGuardVirtualRead(
        read: unsafe extern "C" fn(*mut c_void) -> i32,
        context: *mut c_void,
    ) -> i32;
}
unsafe extern "C" fn read_state(context: *mut c_void) -> i32 {
    let context = unsafe { &mut *context.cast::<ReadContext>() };
    match std::panic::catch_unwind(|| {
        let s = READER
            .get()?
            .read(unsafe { GetCurrentThreadId() }, unsafe { GetTickCount() })?;
        (s.flags & context.flag != 0).then_some(s)
    }) {
        Ok(state) => {
            context.state = state;
            1
        }
        Err(_) => 0,
    }
}
fn state(flag: u32) -> Option<VirtualInput> {
    if FAULTED.load(Acquire) {
        return None;
    }
    let mut context = ReadContext { flag, state: None };
    if unsafe { KmGuardVirtualRead(read_state, (&mut context as *mut ReadContext).cast()) } == 0 {
        FAULTED.store(true, Release);
        return None;
    }
    context.state
}
type CursorFn = unsafe extern "system" fn(*mut POINT) -> i32;
type WindowFn = unsafe extern "system" fn() -> HWND;
type KeyFn = unsafe extern "system" fn(i32) -> i16;
unsafe fn cursor(out: *mut POINT, original: &AtomicUsize) -> i32 {
    let f: CursorFn = unsafe { std::mem::transmute(original.load(Acquire)) };
    // Preserve the OS validation/error behavior; override only after a successful OS write.
    let ok = unsafe { f(out) };
    if ok != 0 {
        if let Some(s) = state(CURSOR) {
            unsafe {
                *out = POINT { x: s.x, y: s.y };
            }
        }
    }
    ok
}
unsafe extern "system" fn get_cursor(p: *mut POINT) -> i32 {
    unsafe { cursor(p, &CURSOR_ORIG) }
}
unsafe extern "system" fn get_physical(p: *mut POINT) -> i32 {
    unsafe { cursor(p, &PHYSICAL_ORIG) }
}
unsafe fn window(original: &AtomicUsize, top: bool) -> HWND {
    if let Some(s) = state(FOCUS) {
        return (if top { s.top } else { s.window }) as usize as HWND;
    }
    let f: WindowFn = unsafe { std::mem::transmute(original.load(Acquire)) };
    unsafe { f() }
}
unsafe extern "system" fn foreground() -> HWND {
    unsafe { window(&FOREGROUND_ORIG, true) }
}
unsafe extern "system" fn active() -> HWND {
    unsafe { window(&ACTIVE_ORIG, true) }
}
unsafe extern "system" fn focus() -> HWND {
    unsafe { window(&FOCUS_ORIG, false) }
}
unsafe fn key(vk: i32, original: &AtomicUsize) -> i16 {
    // Only modifier state is virtualized. Preserve toggle / async pressed-since-query bits
    // for non-modifier keys; async low bit is intentionally never fabricated.
    if matches!(vk, 0x10..=0x12 | 0x5B..=0x5C | 0xA0..=0xA5) {
        if let Some(s) = state(MODIFIERS) {
            return if s.keys[vk as usize / 32] & (1 << (vk % 32)) != 0 {
                i16::MIN
            } else {
                0
            };
        }
    }
    let f: KeyFn = unsafe { std::mem::transmute(original.load(Acquire)) };
    unsafe { f(vk) }
}
unsafe extern "system" fn async_key(vk: i32) -> i16 {
    unsafe { key(vk, &ASYNC_ORIG) }
}
unsafe extern "system" fn sync_key(vk: i32) -> i16 {
    unsafe { key(vk, &KEY_ORIG) }
}

/// Export also lets the verification target prepare hooks without installing global hooks.
#[no_mangle]
pub extern "system" fn KmEnableVirtualApis() -> i32 {
    prepare();
    i32::from(INSTALLED.load(Acquire))
}

pub fn prepare() {
    if INSTALLED.load(Acquire) || FAULTED.load(Acquire) || INSTALLING.swap(true, Acquire) {
        return;
    }
    let result = std::panic::catch_unwind(|| unsafe {
        if READER.get().is_none() {
            let Some(reader) = VirtualInputReader::open(GetCurrentProcessId()) else {
                return false;
            };
            let _ = READER.set(reader);
        }
        // Detours may still execute after global WH_* hooks are removed. Pin the module;
        // heartbeat expiry restores original behavior without racing in-flight trampolines.
        let mut module = std::ptr::null_mut();
        if GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_PIN,
            KmEnableVirtualApis as *const u16,
            &mut module,
        ) == 0
        {
            return false;
        }
        let user32 = GetModuleHandleW("user32.dll\0".encode_utf16().collect::<Vec<_>>().as_ptr());
        let specs: [(&[u8], *mut c_void, &AtomicUsize); 7] = [
            (b"GetCursorPos\0", get_cursor as *mut c_void, &CURSOR_ORIG),
            (
                b"GetPhysicalCursorPos\0",
                get_physical as *mut c_void,
                &PHYSICAL_ORIG,
            ),
            (
                b"GetForegroundWindow\0",
                foreground as *mut c_void,
                &FOREGROUND_ORIG,
            ),
            (b"GetActiveWindow\0", active as *mut c_void, &ACTIVE_ORIG),
            (b"GetFocus\0", focus as *mut c_void, &FOCUS_ORIG),
            (b"GetAsyncKeyState\0", async_key as *mut c_void, &ASYNC_ORIG),
            (b"GetKeyState\0", sync_key as *mut c_void, &KEY_ORIG),
        ];
        let mut created: Vec<(*mut c_void, *mut c_void)> = Vec::new();
        let ok = (|| {
            for (name, detour, slot) in specs {
                let target = GetProcAddress(user32, name.as_ptr())? as *mut c_void;
                // Some Windows versions export GetPhysicalCursorPos as an alias of
                // GetCursorPos. Patch the shared entry point once and reuse its trampoline.
                if let Some((_, trampoline)) =
                    created.iter().find(|(address, _)| *address == target)
                {
                    slot.store(*trampoline as usize, Release);
                    continue;
                }
                let trampoline = MinHook::create_hook(target, detour)
                    .map_err(|_e| {
                        #[cfg(debug_assertions)]
                        eprintln!(
                            "KeyMate virtual API setup {:?}: {_e:?}",
                            std::str::from_utf8(name)
                        );
                    })
                    .ok()?;
                slot.store(trampoline as usize, Release);
                created.push((target, trampoline));
            }
            for &(target, _) in &created {
                MinHook::enable_hook(target).ok()?;
            }
            Some(())
        })()
        .is_some();
        if !ok {
            // Keep trampolines allocated for any call already in flight.
            FAULTED.store(true, Release);
            for &(target, _) in &created {
                let _ = MinHook::disable_hook(target);
            }
        }
        ok
    });
    match result {
        Ok(ok) => {
            INSTALLED.store(ok, Release);
        }
        Err(_) => {
            FAULTED.store(true, Release);
        }
    }
    INSTALLING.store(false, Release);
}
