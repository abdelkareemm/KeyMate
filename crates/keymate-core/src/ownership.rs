//! Optional window ownership (port of `WindowOwnershipManager`). A logical policy only; it does not create an OS
//! security boundary.
use crate::error::{Error, Result};
use crate::model::is_blank;
use std::collections::{HashMap, HashSet};

/// A window identity that survives HWND reuse: handle + process id + process start time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct WindowIdentity {
    pub handle: isize,
    pub process_id: i32,
    pub process_start_ticks: i64,
}

impl WindowIdentity {
    pub const fn new(handle: isize, process_id: i32, process_start_ticks: i64) -> Self {
        WindowIdentity {
            handle,
            process_id,
            process_start_ticks,
        }
    }
}

/// Ownership flags of one window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowOwnership {
    pub owner_id: Option<String>,
    pub shared: bool,
    pub restricted: bool,
    pub locked: bool,
}

impl Default for WindowOwnership {
    fn default() -> Self {
        WindowOwnership {
            owner_id: None,
            shared: true,
            restricted: false,
            locked: false,
        }
    }
}

impl WindowOwnership {
    /// Owned by `owner` (`new WindowOwnership(owner, shared)`).
    pub fn owned(owner: impl Into<String>, shared: bool) -> Self {
        WindowOwnership {
            owner_id: Some(owner.into()),
            shared,
            ..Default::default()
        }
    }
    pub fn locked(mut self, locked: bool) -> Self {
        self.locked = locked;
        self
    }
    pub fn restricted(mut self, restricted: bool) -> Self {
        self.restricted = restricted;
        self
    }
}

#[derive(Debug, Clone, Default)]
pub struct WindowOwnershipManager {
    ownership: HashMap<WindowIdentity, WindowOwnership>,
    pub enabled: bool,
}

impl WindowOwnershipManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn get(&self, window: &WindowIdentity) -> WindowOwnership {
        self.ownership.get(window).cloned().unwrap_or_default()
    }

    pub fn can_interact(&self, window: &WindowIdentity, user: &str) -> bool {
        if !self.enabled {
            return true;
        }
        match self.ownership.get(window) {
            None => true,
            Some(v) => {
                !v.restricted && (v.shared || v.owner_id.as_deref().is_none_or(|o| o == user))
            }
        }
    }

    pub fn claim(&mut self, window: WindowIdentity, user: &str) -> Result<bool> {
        if is_blank(user) {
            return Err(Error::argument(
                "The value cannot be an empty string or composed entirely of whitespace.",
            ));
        }
        let mut current = self.get(&window);
        if current.owner_id.as_deref().is_some_and(|o| o != user) {
            return Ok(false);
        }
        current.owner_id = Some(user.to_string());
        current.shared = false;
        self.ownership.insert(window, current);
        Ok(true)
    }

    pub fn update(
        &mut self,
        window: WindowIdentity,
        requesting_user: &str,
        value: WindowOwnership,
    ) -> bool {
        let current = self.get(&window);
        if current.locked
            || current
                .owner_id
                .as_deref()
                .is_some_and(|o| o != requesting_user)
        {
            return false;
        }
        self.ownership.insert(window, value);
        true
    }

    pub fn unlock(&mut self, window: WindowIdentity, user: &str) -> bool {
        let mut current = self.get(&window);
        if current.owner_id.as_deref() != Some(user) {
            return false;
        }
        current.locked = false;
        self.ownership.insert(window, current);
        true
    }

    pub fn release(&mut self, window: &WindowIdentity, user: &str) -> bool {
        let current = self.get(window);
        !current.locked
            && current.owner_id.as_deref() == Some(user)
            && self.ownership.remove(window).is_some()
    }

    /// Forgets windows that no longer exist (prevents HWND reuse from inheriting an owner).
    pub fn prune(&mut self, live: impl IntoIterator<Item = WindowIdentity>) {
        let live: HashSet<WindowIdentity> = live.into_iter().collect();
        self.ownership.retain(|w, _| live.contains(w));
    }

    pub fn reset(&mut self) {
        self.ownership.clear();
    }

    pub fn len(&self) -> usize {
        self.ownership.len()
    }

    pub fn is_empty(&self) -> bool {
        self.ownership.is_empty()
    }
}
