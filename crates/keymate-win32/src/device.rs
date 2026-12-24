//! Raw Input device enumeration and metadata (SetupAPI). Stable ids are identical to the C# implementation:
//! uppercase hex SHA-256 of UTF-8(uppercase(device path)), so saved device assignments keep matching.

use sha2::{Digest, Sha256};
use std::sync::Arc;
use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
    SetupDiCreateDeviceInfoList, SetupDiDestroyDeviceInfoList, SetupDiGetDeviceInterfaceDetailW,
    SetupDiGetDeviceRegistryPropertyW, SetupDiOpenDeviceInterfaceW, HDEVINFO, SPDRP_DEVICEDESC,
    SPDRP_ENUMERATOR_NAME, SPDRP_FRIENDLYNAME, SPDRP_HARDWAREID, SPDRP_MFG,
    SP_DEVICE_INTERFACE_DATA, SP_DEVINFO_DATA,
};
use windows_sys::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::UI::Input::{
    GetRawInputDeviceInfoW, GetRawInputDeviceList, RAWINPUTDEVICELIST, RIDI_DEVICEINFO,
    RIDI_DEVICENAME, RID_DEVICE_INFO, RIM_TYPEKEYBOARD, RIM_TYPEMOUSE,
};

use crate::util::{from_wide, wide};

/// Stable id of the pseudo-device for pointer input that Windows reports without a device handle
/// (typically a precision touchpad on some drivers). All such input is treated as one assignable device.
pub const UNATTRIBUTED_POINTER_ID: &str = "BUILTIN-HANDLELESS-POINTER";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DeviceKind {
    Mouse,
    Keyboard,
    Touchpad,
    Touchscreen,
    Stylus,
    Digitizer,
    Consumer,
    Hid,
}

impl DeviceKind {
    /// Display name, identical to the C# kind strings.
    pub fn as_str(self) -> &'static str {
        match self {
            DeviceKind::Mouse => "Mouse",
            DeviceKind::Keyboard => "Keyboard",
            DeviceKind::Touchpad => "Touchpad",
            DeviceKind::Touchscreen => "Touchscreen",
            DeviceKind::Stylus => "Stylus",
            DeviceKind::Digitizer => "Digitizer",
            DeviceKind::Consumer => "Consumer / media HID",
            DeviceKind::Hid => "HID",
        }
    }
    /// Devices that Raw Input attributes per packet (mouse and keyboard).
    pub fn attributable(self) -> bool {
        matches!(self, DeviceKind::Mouse | DeviceKind::Keyboard)
    }
}

#[derive(Clone, Debug)]
pub struct InputDevice {
    pub id: Arc<str>,
    pub name: String,
    pub kind: DeviceKind,
    pub connection: String,
    pub manufacturer: String,
    pub hardware_id: String,
    pub device_path: String,
    pub connected: bool,
    /// GetTickCount64 of the last packet from this device (0 = none yet).
    pub last_activity_ms: u64,
    pub capabilities: String,
}

/// Uppercase hex SHA-256 of UTF-8(uppercase(path)); `ToUpperInvariant` and `to_uppercase` agree on device paths (ASCII).
pub fn device_id(path: &str) -> String {
    let digest = Sha256::digest(path.to_uppercase().as_bytes());
    let mut s = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(s, "{b:02X}");
    }
    s
}

pub(crate) fn handleless_device() -> InputDevice {
    InputDevice {
        id: Arc::from(UNATTRIBUTED_POINTER_ID),
        name: "Built-in touchpad / handle-less pointer".into(),
        kind: DeviceKind::Mouse,
        connection: "Internal".into(),
        manufacturer: String::new(),
        hardware_id: String::new(),
        device_path: String::new(),
        connected: true,
        last_activity_ms: 0,
        capabilities: "Windows reports this pointer without a device handle; all handle-less pointer input that is not \
                       injected is treated as this one device"
            .into(),
    }
}

/// One entry of the current Raw Input device list.
pub(crate) struct ListedDevice {
    pub handle: HANDLE,
    pub device: InputDevice,
}

/// Enumerates Raw Input devices with metadata. Allocates; called on hot-plug only.
pub(crate) fn enumerate() -> Option<Vec<ListedDevice>> {
    let mut count = 0u32;
    let entry = std::mem::size_of::<RAWINPUTDEVICELIST>() as u32;
    // SAFETY: null buffer queries the count.
    if unsafe { GetRawInputDeviceList(std::ptr::null_mut(), &mut count, entry) } == u32::MAX {
        return None;
    }
    if count > 4096 {
        return None;
    }
    // Devices can arrive between the two calls: allow a little slack.
    count += 8;
    // SAFETY: RAWINPUTDEVICELIST is plain data; zeroed is a valid value.
    let mut list: Vec<RAWINPUTDEVICELIST> = vec![unsafe { std::mem::zeroed() }; count as usize];
    // SAFETY: buffer of `count` entries.
    let n = unsafe { GetRawInputDeviceList(list.as_mut_ptr(), &mut count, entry) };
    if n == u32::MAX {
        return None;
    }
    let mut out = Vec::with_capacity(n as usize);
    for item in list.iter().take(n as usize) {
        let Some(path) = device_path(item.hDevice) else {
            continue;
        };
        if path.is_empty() {
            continue;
        }
        let id = device_id(&path);
        let meta = metadata(&path);
        let kind = match item.dwType {
            RIM_TYPEMOUSE => DeviceKind::Mouse,
            RIM_TYPEKEYBOARD => DeviceKind::Keyboard,
            _ => hid_kind(item.hDevice),
        };
        let upath = path.to_uppercase();
        let connection = if meta.enumerator.to_uppercase().contains("BTH") || upath.contains("BTH")
        {
            "Bluetooth".to_string()
        } else if meta.enumerator.eq_ignore_ascii_case("USB") || upath.contains("VID_") {
            "USB / HID (transport unverified)".to_string()
        } else if !meta.enumerator.is_empty() {
            meta.enumerator.clone()
        } else {
            "Unknown".to_string()
        };
        let name = if meta.name.is_empty() {
            format!("{} · {}", kind.as_str(), &id[..8])
        } else {
            meta.name
        };
        let capabilities = if kind.attributable() {
            "Attributable Raw Input; nonexclusive; identity scoped to Windows device path"
        } else {
            "HID discovery only; report parser required"
        };
        out.push(ListedDevice {
            handle: item.hDevice,
            device: InputDevice {
                id: Arc::from(id),
                name,
                kind,
                connection,
                manufacturer: meta.manufacturer,
                hardware_id: meta.hardware,
                device_path: path,
                connected: true,
                last_activity_ms: 0,
                capabilities: capabilities.into(),
            },
        });
    }
    Some(out)
}

fn device_path(handle: HANDLE) -> Option<String> {
    let mut size = 0u32;
    // SAFETY: null buffer queries the size (in characters).
    unsafe { GetRawInputDeviceInfoW(handle, RIDI_DEVICENAME, std::ptr::null_mut(), &mut size) };
    if size == 0 || size > 4096 {
        return None;
    }
    let mut buf = vec![0u16; size as usize + 1];
    // SAFETY: buffer of `size` characters.
    let r = unsafe {
        GetRawInputDeviceInfoW(handle, RIDI_DEVICENAME, buf.as_mut_ptr().cast(), &mut size)
    };
    if r == u32::MAX {
        return None;
    }
    Some(from_wide(&buf))
}

fn hid_kind(handle: HANDLE) -> DeviceKind {
    // SAFETY: RID_DEVICE_INFO is plain data.
    let mut info: RID_DEVICE_INFO = unsafe { std::mem::zeroed() };
    info.cbSize = std::mem::size_of::<RID_DEVICE_INFO>() as u32;
    let mut size = info.cbSize;
    // SAFETY: buffer is a RID_DEVICE_INFO with cbSize set.
    let r = unsafe {
        GetRawInputDeviceInfoW(
            handle,
            RIDI_DEVICEINFO,
            (&mut info as *mut RID_DEVICE_INFO).cast(),
            &mut size,
        )
    };
    if r == u32::MAX || r == 0 {
        return DeviceKind::Hid;
    }
    // SAFETY: dwType is not mouse/keyboard here, so the hid member is the active one.
    let hid = unsafe { info.Anonymous.hid };
    match (hid.usUsagePage, hid.usUsage) {
        (0x0D, 2) => DeviceKind::Stylus,
        (0x0D, 4) => DeviceKind::Touchscreen,
        (0x0D, 5) => DeviceKind::Touchpad,
        (0x0D, _) => DeviceKind::Digitizer,
        (0x0C, _) => DeviceKind::Consumer,
        _ => DeviceKind::Hid,
    }
}

#[derive(Default)]
struct Meta {
    name: String,
    manufacturer: String,
    hardware: String,
    enumerator: String,
}

fn metadata(path: &str) -> Meta {
    let mut meta = Meta::default();
    // SAFETY: creating an empty device info set; destroyed below.
    let set: HDEVINFO =
        unsafe { SetupDiCreateDeviceInfoList(std::ptr::null(), std::ptr::null_mut()) };
    if set == INVALID_HANDLE_VALUE as HDEVINFO {
        return meta;
    }
    let wpath = wide(path);
    // SAFETY: plain data structs with cbSize set.
    let mut iface: SP_DEVICE_INTERFACE_DATA = unsafe { std::mem::zeroed() };
    iface.cbSize = std::mem::size_of::<SP_DEVICE_INTERFACE_DATA>() as u32;
    // SAFETY: as above.
    let mut dev: SP_DEVINFO_DATA = unsafe { std::mem::zeroed() };
    dev.cbSize = std::mem::size_of::<SP_DEVINFO_DATA>() as u32;
    // SAFETY: valid set, NUL-terminated path, out struct with cbSize.
    let opened = unsafe { SetupDiOpenDeviceInterfaceW(set, wpath.as_ptr(), 0, &mut iface) } != 0;
    if opened {
        let mut required = 0u32;
        // SAFETY: no detail buffer requested; only the SP_DEVINFO_DATA is filled (fails with INSUFFICIENT_BUFFER but fills it).
        unsafe {
            SetupDiGetDeviceInterfaceDetailW(
                set,
                &iface,
                std::ptr::null_mut(),
                0,
                &mut required,
                &mut dev,
            )
        };
        let prop = |p: u32| -> String {
            let mut buf = [0u16; 512];
            let mut kind = 0u32;
            let mut req = 0u32;
            // SAFETY: buffer size in bytes matches the buffer.
            let ok = unsafe {
                SetupDiGetDeviceRegistryPropertyW(
                    set,
                    &dev,
                    p,
                    &mut kind,
                    buf.as_mut_ptr().cast(),
                    (buf.len() * 2) as u32,
                    &mut req,
                )
            };
            if ok == 0 {
                String::new()
            } else {
                from_wide(&buf) // REG_MULTI_SZ: the first string, like the C# reader
            }
        };
        meta.name = prop(SPDRP_FRIENDLYNAME);
        if meta.name.is_empty() {
            meta.name = prop(SPDRP_DEVICEDESC);
        }
        meta.manufacturer = prop(SPDRP_MFG);
        meta.hardware = prop(SPDRP_HARDWAREID);
        meta.enumerator = prop(SPDRP_ENUMERATOR_NAME);
    }
    // SAFETY: destroying the set created above exactly once.
    unsafe { SetupDiDestroyDeviceInfoList(set) };
    meta
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn id_matches_csharp_algorithm() {
        // C#: Convert.ToHexString(SHA256.HashData(Encoding.UTF8.GetBytes(path.ToUpperInvariant())))
        // SHA-256("ABC") = B5D4045C3F466FA91FE2CC6ABE79232A1A57CDF104F7A26E716E0A1E2789DF78
        assert_eq!(
            device_id("abc"),
            "B5D4045C3F466FA91FE2CC6ABE79232A1A57CDF104F7A26E716E0A1E2789DF78"
        );
        assert_eq!(
            device_id(r"\\?\hid#vid_046d"),
            device_id(r"\\?\HID#VID_046D")
        );
    }

    #[test]
    fn enumerates_without_crashing() {
        let list = enumerate().expect("device list");
        for d in &list {
            assert_eq!(d.device.id.len(), 64);
        }
    }
}
