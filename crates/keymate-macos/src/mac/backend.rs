//! Accessibility-first implementation of the platform-neutral router boundary.
use super::{ax, desktop, ffi, hid, inject, util, Error};
use keymate_core::backend::*;

pub struct SemanticControl(ffi::Cf);
#[derive(Default)]
pub struct TargetRouter;
impl TargetRouterBackend for TargetRouter {
    type Error = Error;
    type Control = SemanticControl;
    fn hit_test(&mut self, at: Point) -> super::Result<Option<WindowTarget>> {
        let window = desktop::window_at(at.x, at.y);
        let pid = ax::element_at(at.x as f64, at.y as f64)
            .map(|e| ax::pid_of(e.ptr()))
            .unwrap_or_else(|| util::window_pid(window));
        Ok((pid != 0).then_some(WindowTarget {
            window: window as u64,
            pid,
        }))
    }
    fn control_at(&mut self, at: Point) -> super::Result<Option<(SemanticControl, ControlKind)>> {
        Ok(ax::element_at(at.x as f64, at.y as f64).map(|e| {
            let kind = match ax::role(e.ptr()).as_str() {
                "AXButton" | "AXCheckBox" | "AXRadioButton" => ControlKind::Button,
                "AXTextField" | "AXTextArea" => ControlKind::TextInput,
                "AXSlider" | "AXScrollBar" => ControlKind::Slider,
                "AXWebArea" | "AXLayoutArea" => ControlKind::Canvas,
                _ => ControlKind::Unknown,
            };
            (SemanticControl(e), kind)
        }))
    }
    fn dispatch_background(
        &mut self,
        target: WindowTarget,
        control: Option<&SemanticControl>,
        action: TargetAction<'_>,
    ) -> super::Result<Delivery> {
        if target.pid == 0 {
            return Ok(Delivery::Unsupported);
        }
        if control.is_some_and(|c| ax::pid_of(c.0.ptr()) != target.pid) {
            return Err(Error::Missing("original accessibility target"));
        }
        let delivered = match action {
            TargetAction::Invoke => {
                return Ok(
                    if control.is_some_and(|c| ax::perform(c.0.ptr(), "AXPress")) {
                        Delivery::Semantic
                    } else {
                        Delivery::Unsupported
                    },
                )
            }
            TargetAction::SetTextValue(text) => {
                return Ok(
                    if !hid::secure_input()
                        && control.is_some_and(|c| ax::set_text_value(c.0.ptr(), text))
                    {
                        Delivery::Semantic
                    } else {
                        Delivery::Unsupported
                    },
                )
            }
            TargetAction::Click { at, button, down } => {
                // The paired press/release lifecycle belongs to the router. A one-shot semantic
                // invocation is offered separately by its existing AXPress gesture path.
                inject::mouse(
                    target.pid,
                    target.window as isize,
                    at.x as f64,
                    at.y as f64,
                    Some((button, down)),
                    0,
                )
            }
            TargetAction::Drag { at, button } => inject::motion(
                target.pid,
                target.window as isize,
                at.x as f64,
                at.y as f64,
                1u32.checked_shl(button as u32).unwrap_or(0),
                0,
            ),
            TargetAction::Text(text) => {
                if hid::secure_input() {
                    return Ok(Delivery::Unsupported);
                }
                if let Some(c) = control {
                    if ax::role(c.0.ptr()) == "AXSecureTextField" {
                        return Ok(Delivery::Unsupported);
                    }
                    if ax::insert_text(c.0.ptr(), text) {
                        return Ok(Delivery::Semantic);
                    }
                }
                inject::text(target.pid, text)
            }
            TargetAction::Shortcut {
                key,
                down,
                modifiers,
            } => {
                if hid::secure_input() {
                    return Ok(Delivery::Unsupported);
                }
                let flags = if modifiers.control { 1 << 18 } else { 0 }
                    | if modifiers.alt { 1 << 19 } else { 0 }
                    | if modifiers.shift { 1 << 17 } else { 0 }
                    | if modifiers.command { 1 << 20 } else { 0 };
                u8::try_from(key)
                    .ok()
                    .is_some_and(|vk| inject::key(target.pid, vk, down, flags))
            }
            TargetAction::SetRangeValue(value) => {
                return Ok(
                    if control.is_some_and(|c| ax::set_range_value(c.0.ptr(), value)) {
                        Delivery::Semantic
                    } else {
                        Delivery::Unsupported
                    },
                );
            }
        };
        Ok(if delivered {
            Delivery::Background
        } else {
            Delivery::Unsupported
        })
    }
}

pub fn capture_inventory(devices: Vec<super::InputDevice>) -> Vec<CaptureDevice> {
    devices
        .into_iter()
        .map(|d| {
            let kind = match d.kind {
                super::DeviceKind::Keyboard => keymate_core::DeviceKind::Keyboard,
                super::DeviceKind::Mouse => keymate_core::DeviceKind::Mouse,
                super::DeviceKind::Touchpad => keymate_core::DeviceKind::Touchpad,
                _ => keymate_core::DeviceKind::Other,
            };
            let isolation = if matches!(d.connection.as_str(), "USB" | "Bluetooth")
                && matches!(
                    d.kind,
                    super::DeviceKind::Keyboard | super::DeviceKind::Mouse
                ) {
                Isolation::Exclusive
            } else {
                Isolation::PrimaryOnly
            };
            CaptureDevice {
                persistent_id: d.id.to_string(),
                kind,
                isolation,
            }
        })
        .collect()
}
