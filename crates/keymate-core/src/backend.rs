//! Driverless platform boundary. Capabilities describe actual OS support, never a guarantee
//! that an arbitrary application accepts background input. Coordinates are desktop pixels.
use crate::DeviceKind;

pub type Pid = u32;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WindowTarget {
    pub window: u64,
    pub pid: Pid,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Point {
    pub x: i32,
    pub y: i32,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Isolation {
    Exclusive,
    SharedSuppression,
    PrimaryOnly,
    Unsupported,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CaptureDevice {
    pub persistent_id: String,
    pub kind: DeviceKind,
    pub isolation: Isolation,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ControlKind {
    Button,
    TextInput,
    Slider,
    Canvas,
    Unknown,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Delivery {
    Semantic,
    Background,
    FocusLease,
    Unsupported,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modifiers {
    pub control: bool,
    pub alt: bool,
    pub shift: bool,
    pub command: bool,
}
pub enum TargetAction<'a> {
    Invoke,
    Click {
        at: Point,
        button: u8,
        down: bool,
    },
    Drag {
        at: Point,
        button: u8,
    },
    Text(&'a str),
    /// Explicit whole-field replacement; distinct from insertion at a private caret.
    SetTextValue(&'a str),
    Shortcut {
        key: u16,
        down: bool,
        modifiers: Modifiers,
    },
    SetRangeValue(f64),
}

/// Implementors must release interception on stop, disconnect, heartbeat expiry and drop.
/// PrimaryOnly devices must never be seized. Failed capture must leave native input working.
pub trait DeviceCaptureBackend {
    type Error;
    fn enumerate(&self) -> Result<Vec<CaptureDevice>, Self::Error>;
    fn isolate(&mut self, persistent_ids: &[String]) -> Result<(), Self::Error>;
    fn release_all(&mut self) -> Result<(), Self::Error>;
    fn keyboard_paused(&self) -> bool;
}

pub trait TargetRouterBackend {
    type Error;
    /// An owned semantic element, retained on the backend's owning thread.
    type Control;
    fn hit_test(&mut self, at: Point) -> Result<Option<WindowTarget>, Self::Error>;
    fn control_at(
        &mut self,
        at: Point,
    ) -> Result<Option<(Self::Control, ControlKind)>, Self::Error>;
    /// Never activates a window. Unsupported must be reported instead of silently stealing focus.
    fn dispatch_background(
        &mut self,
        target: WindowTarget,
        control: Option<&Self::Control>,
        action: TargetAction<'_>,
    ) -> Result<Delivery, Self::Error>;
}

#[derive(Clone, Debug)]
pub struct OverlayPointer {
    pub user: String,
    pub at: Point,
    pub color: [u8; 4],
    pub label: String,
    pub pressed: bool,
}
pub trait OverlayBackend {
    type Error;
    fn present(&mut self, pointers: &[OverlayPointer]) -> Result<(), Self::Error>;
    fn hide(&mut self) -> Result<(), Self::Error>;
}
