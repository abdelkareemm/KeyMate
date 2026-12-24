//! Conflict arbitration (ports of `ConflictManager` from `InputEngine.cs` and `ConflictArbiter` from
//! `Collaboration.cs`).
//!
//! Times are milliseconds on any monotonic or wall clock chosen by the caller ([`Millis`]); the arbiter only
//! compares them. Not thread-safe by design: owned by the router/UI input thread.
use crate::error::{Error, Result};
use crate::model::{is_blank, ConflictPolicy};
use crate::net_enum;
use std::collections::HashMap;
use std::time::Duration;

/// A point in time in milliseconds (caller-defined epoch).
pub type Millis = i64;

fn ms(d: Duration) -> i64 {
    i64::try_from(d.as_millis()).unwrap_or(i64::MAX)
}

net_enum! {
    /// How dangerous/global an action is (`ActionScope`).
    pub enum ActionScope { Local = 0, SharedApplication = 1, GlobalSystem = 2, Destructive = 3 }
}

fn require(value: &str) -> Result<()> {
    if is_blank(value) {
        Err(Error::argument(
            "The value cannot be an empty string or composed entirely of whitespace.",
        ))
    } else {
        Ok(())
    }
}

/// Simple per-object leases (`ConflictManager`): a second user is blocked only on the same object and only until
/// the lease expires.
#[derive(Debug, Clone, Default)]
pub struct ConflictManager {
    leases: HashMap<String, (String, Millis)>,
}

impl ConflictManager {
    pub fn new() -> Self {
        Self::default()
    }

    /// Acquires or renews `resource` for `user`. `timeout` must be in (0, 1 minute].
    pub fn try_acquire(
        &mut self,
        resource: &str,
        user: &str,
        now: Millis,
        timeout: Duration,
    ) -> Result<bool> {
        require(resource)?;
        require(user)?;
        if timeout.is_zero() || timeout > Duration::from_secs(60) {
            return Err(Error::argument(
                "Specified argument was out of the range of valid values. (Parameter 'timeout')",
            ));
        }
        if let Some((holder, expires)) = self.leases.get(resource) {
            if holder != user && *expires > now {
                return Ok(false);
            }
        }
        self.leases.insert(
            resource.to_string(),
            (user.to_string(), now.saturating_add(ms(timeout))),
        );
        Ok(true)
    }

    pub fn owner(&self, resource: &str, now: Millis) -> Option<&str> {
        self.leases
            .get(resource)
            .filter(|(_, e)| *e > now)
            .map(|(u, _)| u.as_str())
    }

    pub fn release(&mut self, resource: &str, user: &str) {
        if self.leases.get(resource).is_some_and(|(u, _)| u == user) {
            self.leases.remove(resource);
        }
    }

    pub fn release_user(&mut self, user: &str) {
        self.leases.retain(|_, (u, _)| u != user);
    }

    pub fn clear(&mut self) {
        self.leases.clear();
    }
}

/// A pending request for control of a held resource (`ControlRequest`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControlRequest {
    pub resource: String,
    pub requester_id: String,
    pub holder_id: String,
    pub requested_at: Millis,
}

/// Result of [`ConflictArbiter::request`] (`ArbitrationDecision`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArbitrationDecision {
    pub granted: bool,
    pub holder_id: Option<String>,
    pub requires_confirmation: bool,
    pub reason: &'static str,
}

/// Arbitrates only genuinely conflicting interaction (same control, same drag/selection, OS-global action).
/// Non-conflicting interaction is never routed through here.
#[derive(Debug, Clone)]
pub struct ConflictArbiter {
    leases: HashMap<String, (String, Millis)>,
    requests: Vec<ControlRequest>,
    notifications: Vec<ControlRequest>,
    pub policy: ConflictPolicy,
    timeout: Duration,
}

impl Default for ConflictArbiter {
    fn default() -> Self {
        ConflictArbiter {
            leases: HashMap::new(),
            requests: Vec::new(),
            notifications: Vec::new(),
            policy: ConflictPolicy::FirstInteraction,
            timeout: Duration::from_millis(1500),
        }
    }
}

impl ConflictArbiter {
    /// Creates an arbiter; `timeout` defaults to 1500 ms and must be positive.
    pub fn new(policy: ConflictPolicy, timeout: Option<Duration>) -> Result<Self> {
        let timeout = timeout.unwrap_or(Duration::from_millis(1500));
        if timeout.is_zero() {
            return Err(Error::argument(
                "Specified argument was out of the range of valid values. (Parameter 'timeout')",
            ));
        }
        Ok(ConflictArbiter {
            policy,
            timeout,
            ..Default::default()
        })
    }

    pub fn timeout(&self) -> Duration {
        self.timeout
    }

    pub fn set_timeout(&mut self, timeout: Duration) -> Result<()> {
        if timeout.is_zero() {
            return Err(Error::argument(
                "Specified argument was out of the range of valid values. (Parameter 'timeout')",
            ));
        }
        self.timeout = timeout;
        Ok(())
    }

    /// Outstanding control requests.
    pub fn pending_requests(&self) -> &[ControlRequest] {
        &self.requests
    }

    /// Requests raised since the last call (the C# `ControlRequested` event), oldest first.
    pub fn drain_control_requested(&mut self) -> Vec<ControlRequest> {
        std::mem::take(&mut self.notifications)
    }

    /// Current holder. Explicit-handoff leases never expire by time.
    pub fn holder(&self, resource: &str, now: Millis) -> Option<&str> {
        self.leases
            .get(resource)
            .filter(|(_, e)| self.policy == ConflictPolicy::ExplicitHandoff || *e > now)
            .map(|(u, _)| u.as_str())
    }

    /// Requests interaction with `resource`. `owner_id` is the owner of the resource (window/app/workspace) when
    /// ownership is enabled.
    pub fn request(
        &mut self,
        resource: &str,
        user: &str,
        now: Millis,
        scope: ActionScope,
        owner_id: Option<&str>,
    ) -> Result<ArbitrationDecision> {
        require(resource)?;
        require(user)?;
        let confirm = scope == ActionScope::Destructive;
        if self.policy == ConflictPolicy::Shared
            && matches!(scope, ActionScope::Local | ActionScope::SharedApplication)
        {
            return Ok(ArbitrationDecision {
                granted: true,
                holder_id: None,
                requires_confirmation: false,
                reason: "Shared resource.",
            });
        }
        let holder = self.holder(resource, now).map(str::to_string);
        match holder.as_deref() {
            None => return Ok(self.grant(resource, user, now, confirm, "Available.")),
            Some(h) if h == user => {
                return Ok(self.grant(resource, user, now, confirm, "Lease renewed."))
            }
            _ => {}
        }
        if self.policy == ConflictPolicy::OwnerPriority
            && owner_id == Some(user)
            && scope != ActionScope::Destructive
        {
            return Ok(self.grant(resource, user, now, confirm, "Owner priority."));
        }
        let holder = holder.unwrap_or_default();
        if !self
            .requests
            .iter()
            .any(|r| r.resource == resource && r.requester_id == user)
        {
            let r = ControlRequest {
                resource: resource.into(),
                requester_id: user.into(),
                holder_id: holder.clone(),
                requested_at: now,
            };
            self.requests.push(r.clone());
            self.notifications.push(r);
        }
        Ok(ArbitrationDecision {
            granted: false,
            holder_id: Some(holder),
            requires_confirmation: confirm,
            reason: "Held by another user; control requested.",
        })
    }

    /// The holder (or anyone when unheld) hands control to another user; satisfies that user's pending request.
    pub fn handoff(&mut self, resource: &str, from_user: &str, to_user: &str, now: Millis) -> bool {
        if self.holder(resource, now).is_some_and(|h| h != from_user) {
            return false;
        }
        self.grant(resource, to_user, now, false, "Handoff.");
        true
    }

    pub fn release(&mut self, resource: &str, user: &str) {
        if self.leases.get(resource).is_some_and(|(u, _)| u == user) {
            self.leases.remove(resource);
        }
        self.requests
            .retain(|r| !(r.resource == resource && r.requester_id == user));
    }

    pub fn release_user(&mut self, user: &str) {
        self.leases.retain(|_, (u, _)| u != user);
        self.requests
            .retain(|r| r.requester_id != user && r.holder_id != user);
    }

    pub fn clear(&mut self) {
        self.leases.clear();
        self.requests.clear();
    }

    fn grant(
        &mut self,
        resource: &str,
        user: &str,
        now: Millis,
        confirm: bool,
        reason: &'static str,
    ) -> ArbitrationDecision {
        self.leases.insert(
            resource.to_string(),
            (user.to_string(), now.saturating_add(ms(self.timeout))),
        );
        self.requests
            .retain(|r| !(r.resource == resource && r.requester_id == user));
        ArbitrationDecision {
            granted: true,
            holder_id: Some(user.to_string()),
            requires_confirmation: confirm,
            reason,
        }
    }
}
