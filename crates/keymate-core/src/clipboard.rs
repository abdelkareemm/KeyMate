//! Clipboard policy (ports of `LogicalClipboard` and `ClipboardBroker`). Logical contents are memory-only and never
//! written to disk or logged.
use crate::error::{Error, Result};
use crate::model::{is_blank, utf16_len, ClipboardMode};
use std::collections::HashMap;

/// Maximum logical clipboard entry, in UTF-16 code units.
pub const MAX_CLIPBOARD_CHARS: usize = 1_000_000;

/// Per-user in-memory clipboard (`LogicalClipboard`). Sharing between users is off by default.
#[derive(Clone, Default)]
pub struct LogicalClipboard {
    contents: HashMap<String, String>,
    pub sharing_enabled: bool,
}

impl std::fmt::Debug for LogicalClipboard {
    // Never print clipboard content.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LogicalClipboard")
            .field("entries", &self.contents.len())
            .field("sharing_enabled", &self.sharing_enabled)
            .finish()
    }
}

impl LogicalClipboard {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set(&mut self, user: &str, text: &str) -> Result<()> {
        if is_blank(user) {
            return Err(Error::argument(
                "The value cannot be an empty string or composed entirely of whitespace.",
            ));
        }
        if utf16_len(text) > MAX_CLIPBOARD_CHARS {
            return Err(Error::argument("Clipboard entry exceeds limit."));
        }
        self.contents.insert(user.to_string(), text.to_string());
        Ok(())
    }

    pub fn get(&self, user: &str) -> Option<&str> {
        self.contents.get(user).map(String::as_str)
    }

    /// Copies `from`'s entry to `to` when sharing is enabled and the transfer was approved.
    pub fn transfer(&mut self, from: &str, to: &str, approved: bool) -> bool {
        if !self.sharing_enabled || !approved {
            return false;
        }
        let Some(text) = self.contents.get(from).cloned() else {
            return false;
        };
        self.set(to, &text).is_ok()
    }

    pub fn clear(&mut self) {
        self.contents.clear();
    }
}

/// A pending clipboard transfer awaiting the receiver's approval.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipboardTransferRequest {
    pub id: i32,
    pub from_user_id: String,
    pub to_user_id: String,
}

/// Where an ordinary copy goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipboardTarget {
    /// Let Windows handle it natively.
    SystemClipboard,
    LogicalClipboard,
    Rejected,
}

/// Clipboard policy per mode (`ClipboardBroker`).
#[derive(Debug, Clone)]
pub struct ClipboardBroker {
    store: LogicalClipboard,
    pending: Vec<ClipboardTransferRequest>,
    next_id: i32,
    pub mode: ClipboardMode,
}

impl Default for ClipboardBroker {
    fn default() -> Self {
        Self::new(ClipboardMode::SharedSystem)
    }
}

impl ClipboardBroker {
    pub fn new(mode: ClipboardMode) -> Self {
        ClipboardBroker {
            store: LogicalClipboard {
                contents: HashMap::new(),
                sharing_enabled: true,
            },
            pending: Vec::new(),
            next_id: 1,
            mode,
        }
    }

    pub fn pending_transfers(&self) -> &[ClipboardTransferRequest] {
        &self.pending
    }

    /// Decides where a user's ordinary copy goes.
    pub fn copy(&mut self, user: &str, text: &str) -> Result<ClipboardTarget> {
        match self.mode {
            ClipboardMode::SharedSystem => Ok(ClipboardTarget::SystemClipboard),
            ClipboardMode::PerUserLogical => {
                self.store.set(user, text)?;
                Ok(ClipboardTarget::LogicalClipboard)
            }
            _ => Ok(ClipboardTarget::Rejected),
        }
    }

    /// Explicit "copy to my KeyMate clipboard" (PerUserLogical and ExplicitCommands modes).
    pub fn copy_explicit(&mut self, user: &str, text: &str) -> Result<bool> {
        if !matches!(
            self.mode,
            ClipboardMode::PerUserLogical | ClipboardMode::ExplicitCommands
        ) {
            return Ok(false);
        }
        self.store.set(user, text)?;
        Ok(true)
    }

    /// The user's logical contents, or `None` meaning "use the system clipboard / nothing".
    pub fn paste(&self, user: &str) -> Option<&str> {
        if matches!(
            self.mode,
            ClipboardMode::PerUserLogical | ClipboardMode::ExplicitCommands
        ) {
            self.store.get(user)
        } else {
            None
        }
    }

    pub fn request_transfer(&mut self, from: &str, to: &str) -> Option<ClipboardTransferRequest> {
        if matches!(
            self.mode,
            ClipboardMode::SharedSystem | ClipboardMode::Disabled
        ) || from == to
            || self.store.get(from).is_none()
        {
            return None;
        }
        let r = ClipboardTransferRequest {
            id: self.next_id,
            from_user_id: from.into(),
            to_user_id: to.into(),
        };
        self.next_id = self.next_id.wrapping_add(1);
        self.pending.push(r.clone());
        Some(r)
    }

    /// Only the receiving user may approve a transfer.
    pub fn approve(&mut self, request_id: i32, approver: &str) -> bool {
        let Some(i) = self.pending.iter().position(|r| r.id == request_id) else {
            return false;
        };
        if self.pending[i].to_user_id != approver {
            return false;
        }
        let r = self.pending.remove(i);
        self.store.transfer(&r.from_user_id, &r.to_user_id, true)
    }

    pub fn deny(&mut self, request_id: i32) -> bool {
        let before = self.pending.len();
        self.pending.retain(|r| r.id != request_id);
        self.pending.len() != before
    }

    pub fn clear(&mut self) {
        self.store.clear();
        self.pending.clear();
    }
}
