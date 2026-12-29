//! Wire format between the KeyMate app and its `KeyMate.exe --automation-host` worker process (one JSON object per line, UTF-8).
//! Field names are PascalCase, matching the 0.2.0 C# worker, and are read case-insensitively via aliases.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Action {
    #[serde(alias = "inspect")]
    Inspect,
    #[serde(alias = "invoke")]
    Invoke,
    #[serde(alias = "toggle")]
    Toggle,
    #[serde(alias = "select")]
    Select,
    #[serde(alias = "scrollUp", alias = "scrollup")]
    ScrollUp,
    #[serde(alias = "scrollDown", alias = "scrolldown")]
    ScrollDown,
    #[serde(alias = "setValue", alias = "setvalue")]
    SetValue,
    #[serde(alias = "setRangeValue", alias = "setrangevalue")]
    SetRangeValue,
}

impl Action {
    pub fn name(self) -> &'static str {
        match self {
            Action::Inspect => "Inspect",
            Action::Invoke => "Invoke",
            Action::Toggle => "Toggle",
            Action::Select => "Select",
            Action::ScrollUp => "ScrollUp",
            Action::ScrollDown => "ScrollDown",
            Action::SetValue => "SetValue",
            Action::SetRangeValue => "SetRangeValue",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkerRequest {
    #[serde(rename = "X", alias = "x")]
    pub x: i32,
    #[serde(rename = "Y", alias = "y")]
    pub y: i32,
    #[serde(rename = "Action", alias = "action")]
    pub action: Action,
    #[serde(
        rename = "Value",
        alias = "value",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub value: Option<String>,
    #[serde(
        rename = "ExpectedTargetId",
        alias = "expectedTargetId",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub expected_target_id: Option<String>,
}

/// What the worker found at a point. `Name` is cleared before the response leaves the worker.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Target {
    /// `"<pid>:<runtime id joined by '.'>"`, used to verify the target did not change between inspect and act.
    #[serde(alias = "id")]
    pub id: String,
    #[serde(alias = "name", default)]
    pub name: String,
    /// UIA programmatic name, e.g. `ControlType.Button`.
    #[serde(alias = "controlType", default)]
    pub control_type: String,
    #[serde(alias = "canInvoke", default)]
    pub can_invoke: bool,
    #[serde(alias = "canToggle", default)]
    pub can_toggle: bool,
    #[serde(alias = "canSelect", default)]
    pub can_select: bool,
    #[serde(alias = "canScroll", default)]
    pub can_scroll: bool,
    #[serde(alias = "canSetValue", default)]
    pub can_set_value: bool,
    #[serde(alias = "isPassword", default)]
    pub is_password: bool,
    #[serde(alias = "processId", default)]
    pub process_id: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct WorkerResponse {
    #[serde(alias = "success")]
    pub success: bool,
    #[serde(alias = "message")]
    pub message: String,
    #[serde(alias = "target", default, skip_serializing_if = "Option::is_none")]
    pub target: Option<Target>,
}

impl WorkerResponse {
    pub fn fail(message: impl Into<String>) -> Self {
        WorkerResponse {
            success: false,
            message: message.into(),
            target: None,
        }
    }
    pub fn ok(message: impl Into<String>, target: Option<Target>) -> Self {
        WorkerResponse {
            success: true,
            message: message.into(),
            target,
        }
    }
}

/// Parses one request line; `None` for anything malformed or oversized.
pub fn parse_request(line: &str) -> Option<WorkerRequest> {
    if line.chars().count() > crate::MAX_REQUEST_CHARS {
        return None;
    }
    serde_json::from_str(line.trim()).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_roundtrip_and_legacy_shapes() {
        let r = WorkerRequest {
            x: 10,
            y: -5,
            action: Action::SetValue,
            value: Some("héllo".into()),
            expected_target_id: Some("12:42.7".into()),
        };
        let s = serde_json::to_string(&r).unwrap();
        assert!(
            s.contains("\"X\":10")
                && s.contains("\"Action\":\"SetValue\"")
                && s.contains("ExpectedTargetId")
        );
        assert_eq!(parse_request(&s), Some(r));
        // camelCase as produced by System.Text.Json web defaults is accepted too.
        let camel = parse_request(r#"{"x":1,"y":2,"action":"scrollDown"}"#).unwrap();
        assert_eq!(camel.action, Action::ScrollDown);
        assert_eq!(camel.value, None);
    }

    #[test]
    fn invalid_requests_rejected() {
        assert!(parse_request("").is_none());
        assert!(parse_request("{\"X\":1}").is_none());
        assert!(
            parse_request(r#"{"X":1,"Y":2,"Action":"Focus"}"#).is_none(),
            "no SetFocus-like actions"
        );
        let huge = format!(
            r#"{{"X":1,"Y":2,"Action":"SetValue","Value":"{}"}}"#,
            "a".repeat(crate::MAX_REQUEST_CHARS)
        );
        assert!(parse_request(&huge).is_none());
    }

    #[test]
    fn response_shape() {
        let r = WorkerResponse::ok(
            "Invoked the target control.",
            Some(Target {
                id: "1:2".into(),
                ..Default::default()
            }),
        );
        let s = serde_json::to_string(&r).unwrap();
        assert!(s.contains("\"Success\":true") && s.contains("\"Target\":{\"Id\":\"1:2\""));
        let back: WorkerResponse = serde_json::from_str(&s).unwrap();
        assert_eq!(back, r);
        assert!(!serde_json::to_string(&WorkerResponse::fail("x"))
            .unwrap()
            .contains("Target"));
    }
}
