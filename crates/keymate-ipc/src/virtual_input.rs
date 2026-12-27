//! Read-only target-process view of virtual input. The hot read is bounded, allocation-free
//! and lock-free; mapping creation/opening belongs to setup, never an API detour.
//! All fields are 32-bit atomics so the layout is identical in the x86 and x64 DLLs.
use std::sync::atomic::{AtomicU32, Ordering::SeqCst};
use windows_sys::Win32::{
    Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE},
    System::{Memory::*, SystemInformation::GetTickCount},
};

pub const CURSOR: u32 = 1;
pub const FOCUS: u32 = 2;
pub const MODIFIERS: u32 = 4;
const SLOT_COUNT: usize = 32;
const WORDS: usize = 15;
#[repr(C)]
struct Slot {
    seq: AtomicU32,
    words: [AtomicU32; WORDS],
}
#[repr(C)]
struct Page {
    slots: [Slot; SLOT_COUNT],
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VirtualInput {
    pub thread: u32,
    pub window: u64,
    pub top: u64,
    pub x: i32,
    pub y: i32,
    pub flags: u32,
    /// 256 logical keys (high bit only); no global modifier state is changed.
    pub keys: [u32; 8],
}
impl Slot {
    fn read(&self, thread: u32, now: u32) -> Option<VirtualInput> {
        let seq = self.seq.load(SeqCst);
        if seq & 1 != 0 {
            return None;
        }
        let w: [u32; WORDS] = std::array::from_fn(|i| self.words[i].load(SeqCst));
        if self.seq.load(SeqCst) != seq || w[0] != thread || now.wrapping_sub(w[1]) > 100 {
            return None;
        }
        // HWNDs are 32-bit sign-extended handles even in x64 processes (cross-bitness Win32 contract).
        Some(VirtualInput {
            thread,
            window: w[2] as i32 as i64 as u64,
            top: w[3] as i32 as i64 as u64,
            x: w[4] as i32,
            y: w[5] as i32,
            flags: w[6],
            keys: std::array::from_fn(|i| w[i + 7]),
        })
    }
    fn write(&self, s: VirtualInput, now: u32) {
        self.seq.fetch_add(1, SeqCst);
        let w = [
            s.thread,
            now,
            s.window as u32,
            s.top as u32,
            s.x as u32,
            s.y as u32,
            s.flags,
            s.keys[0],
            s.keys[1],
            s.keys[2],
            s.keys[3],
            s.keys[4],
            s.keys[5],
            s.keys[6],
            s.keys[7],
        ];
        for (dst, v) in self.words.iter().zip(w) {
            dst.store(v, SeqCst);
        }
        self.seq.fetch_add(1, SeqCst);
    }
}
fn name(pid: u32) -> Vec<u16> {
    format!("Local\\KeyMate.VirtualInput.v1.{pid}\0")
        .encode_utf16()
        .collect()
}
struct Mapping {
    handle: HANDLE,
    view: MEMORY_MAPPED_VIEW_ADDRESS,
}
// SAFETY: mapped storage contains only atomics; the mapping remains alive while borrowed.
unsafe impl Send for Mapping {}
unsafe impl Sync for Mapping {}
impl Mapping {
    fn page(&self) -> &Page {
        unsafe { &*self.view.Value.cast::<Page>() }
    }
    fn map(handle: HANDLE, access: u32) -> Option<Self> {
        if handle.is_null() {
            return None;
        }
        let view = unsafe { MapViewOfFile(handle, access, 0, 0, std::mem::size_of::<Page>()) };
        if view.Value.is_null() {
            unsafe {
                CloseHandle(handle);
            }
            return None;
        }
        Some(Self { handle, view })
    }
}
impl Drop for Mapping {
    fn drop(&mut self) {
        unsafe {
            UnmapViewOfFile(self.view);
            CloseHandle(self.handle);
        }
    }
}
pub struct VirtualInputWriter(Mapping);
impl VirtualInputWriter {
    /// Single writer (the router thread), OS default current-user DACL; target opens read-only.
    pub fn create(pid: u32) -> Option<Self> {
        let handle = unsafe {
            CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                std::ptr::null(),
                PAGE_READWRITE,
                0,
                std::mem::size_of::<Page>() as u32,
                name(pid).as_ptr(),
            )
        };
        Mapping::map(handle, FILE_MAP_WRITE | FILE_MAP_READ).map(Self)
    }
    pub fn publish(&mut self, state: VirtualInput) -> bool {
        if state.thread == 0 {
            return false;
        }
        let now = unsafe { GetTickCount() };
        let slots = &self.0.page().slots;
        let slot = slots
            .iter()
            .find(|s| s.words[0].load(SeqCst) == state.thread)
            .or_else(|| {
                slots.iter().find(|s| {
                    s.words[0].load(SeqCst) == 0 || now.wrapping_sub(s.words[1].load(SeqCst)) > 100
                })
            });
        if let Some(slot) = slot {
            slot.write(state, now);
            true
        } else {
            false
        }
    }
    pub fn clear(&mut self) {
        for slot in &self.0.page().slots {
            slot.write(VirtualInput::default(), 0);
        }
    }
}
impl Drop for VirtualInputWriter {
    fn drop(&mut self) {
        self.clear();
    }
}
pub struct VirtualInputReader(Mapping);
impl VirtualInputReader {
    pub fn open(pid: u32) -> Option<Self> {
        let handle = unsafe { OpenFileMappingW(FILE_MAP_READ, 0, name(pid).as_ptr()) };
        Mapping::map(handle, FILE_MAP_READ).map(Self)
    }
    pub fn read(&self, thread: u32, now: u32) -> Option<VirtualInput> {
        self.0.page().slots.iter().find_map(|s| s.read(thread, now))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn snapshot_expires_and_rejects_other_threads_or_partial_writes() {
        let slot = Slot {
            seq: AtomicU32::new(0),
            words: std::array::from_fn(|_| AtomicU32::new(0)),
        };
        let state = VirtualInput {
            thread: 42,
            x: -900,
            flags: CURSOR,
            ..Default::default()
        };
        slot.write(state, u32::MAX - 50);
        assert_eq!(slot.read(42, 49), Some(state));
        assert_eq!(slot.read(42, 50), None);
        assert_eq!(slot.read(43, 0), None);
        slot.seq.store(3, SeqCst);
        assert_eq!(slot.read(42, 0), None);
    }
}
