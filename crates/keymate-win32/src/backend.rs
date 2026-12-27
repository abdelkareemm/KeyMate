//! Portable routing adapter. UI Automation runs in the killable worker; call this adapter
//! from a routing worker, never the low-level input hook. No method activates a window.
use super::{desktop, util};
use keymate_core::backend::*;
use keymate_uia::{Action, WorkerRequest};
#[derive(Clone)]
pub struct SemanticControl {
    pub point: Point,
    pub id: String,
    pub pid: u32,
}
#[derive(Default)]
pub struct TargetRouter;
impl DeviceCaptureBackend for super::RawInputService {
    type Error = String;
    fn enumerate(&self) -> Result<Vec<CaptureDevice>, String> {
        Ok(self
            .devices()
            .into_iter()
            .map(|d| {
                let kind = match d.kind {
                    super::DeviceKind::Keyboard => keymate_core::DeviceKind::Keyboard,
                    super::DeviceKind::Mouse => keymate_core::DeviceKind::Mouse,
                    super::DeviceKind::Touchpad => keymate_core::DeviceKind::Touchpad,
                    _ => keymate_core::DeviceKind::Other,
                };
                let isolation = if matches!(
                    d.kind,
                    super::DeviceKind::Mouse | super::DeviceKind::Keyboard
                ) {
                    Isolation::SharedSuppression
                } else {
                    Isolation::PrimaryOnly
                };
                CaptureDevice {
                    persistent_id: d.id.to_string(),
                    kind,
                    isolation,
                }
            })
            .collect())
    }
    fn isolate(&mut self, persistent_ids: &[String]) -> Result<(), String> {
        if persistent_ids.is_empty() {
            Ok(())
        } else {
            Err("Raw Input attributes devices; exclusive per-device capture is unavailable without a driver. Use assigned shared-desktop routing with its fail-open suppression hooks.".into())
        }
    }
    fn release_all(&mut self) -> Result<(), String> {
        self.set_suppress_local(false);
        Ok(())
    }
    fn keyboard_paused(&self) -> bool {
        false
    }
}
impl TargetRouterBackend for TargetRouter {
    type Error = String;
    type Control = SemanticControl;
    fn hit_test(&mut self, at: Point) -> Result<Option<WindowTarget>, String> {
        let window = desktop::window_at(at.x, at.y);
        Ok((window != 0).then(|| WindowTarget {
            window: window as u64,
            pid: util::window_pid(window),
        }))
    }
    fn control_at(&mut self, at: Point) -> Result<Option<(SemanticControl, ControlKind)>, String> {
        let response = keymate_uia::client::run(&WorkerRequest {
            x: at.x,
            y: at.y,
            action: Action::Inspect,
            value: None,
            expected_target_id: None,
        });
        if !response.success {
            return Err(response.message);
        }
        Ok(response.target.map(|t| {
            let kind = match t.control_type.as_str() {
                "ControlType.Button" | "ControlType.CheckBox" | "ControlType.RadioButton" => {
                    ControlKind::Button
                }
                "ControlType.Edit" => ControlKind::TextInput,
                "ControlType.Slider" | "ControlType.ScrollBar" => ControlKind::Slider,
                "ControlType.Custom" | "ControlType.Document" => ControlKind::Canvas,
                _ => ControlKind::Unknown,
            };
            (
                SemanticControl {
                    point: at,
                    id: t.id,
                    pid: t.process_id as u32,
                },
                kind,
            )
        }))
    }
    fn dispatch_background(
        &mut self,
        target: WindowTarget,
        control: Option<&SemanticControl>,
        action: TargetAction<'_>,
    ) -> Result<Delivery, String> {
        let Some(control) = control else {
            return Ok(Delivery::Unsupported);
        };
        if control.pid != target.pid {
            return Err("The original process target changed.".into());
        }
        let (action, value) = match action {
            TargetAction::Invoke => (Action::Invoke, None),
            TargetAction::SetRangeValue(v) if v.is_finite() => {
                (Action::SetRangeValue, Some(v.to_string()))
            }
            TargetAction::SetTextValue(v) => (Action::SetValue, Some(v.into())),
            _ => return Ok(Delivery::Unsupported),
        };
        let response = keymate_uia::client::run(&WorkerRequest {
            x: control.point.x,
            y: control.point.y,
            action,
            value,
            expected_target_id: Some(control.id.clone()),
        });
        Ok(if response.success {
            Delivery::Semantic
        } else {
            Delivery::Unsupported
        })
    }
}
