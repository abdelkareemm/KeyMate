//! "Accessibility actions at a pointer": inspect the control under a person's KeyMate pointer and run a
//! UI Automation action on it through RELEASE's out-of-process worker (`keymate-uia`). Each request runs on
//! a short-lived background thread so the UI never waits; the worker enforces its own 4 s timeout.

use keymate_uia::{Action, Target, WorkerRequest, WorkerResponse};
use std::sync::mpsc::{channel, Receiver};

/// Actions offered after an inspection (Inspect itself is the separate button).
pub const ACTIONS: [Action; 5] = [
    Action::Invoke,
    Action::Toggle,
    Action::Select,
    Action::ScrollUp,
    Action::ScrollDown,
];

pub fn action_label(a: Action) -> &'static str {
    match a {
        Action::Inspect => "Inspect",
        Action::Invoke => "Invoke",
        Action::Toggle => "Toggle",
        Action::Select => "Select",
        Action::ScrollUp => "Scroll up",
        Action::ScrollDown => "Scroll down",
        Action::SetValue => "Set value",
        Action::SetRangeValue => "Set slider value",
    }
}

struct Pending {
    user: String,
    x: i32,
    y: i32,
    inspect: bool,
    rx: Receiver<WorkerResponse>,
}

/// What the card shows and remembers between frames.
pub struct Automation {
    pub action: Action,
    pub result: String,
    /// Person, position and target of the last successful inspection.
    pub inspected: Option<(String, i32, i32, Target)>,
    pending: Option<Pending>,
}

impl Default for Automation {
    fn default() -> Self {
        Automation {
            action: Action::Invoke,
            result: "No control inspected.".into(),
            inspected: None,
            pending: None,
        }
    }
}

/// One-line description of an inspected control (never includes its name or value).
pub fn describe(t: &Target) -> String {
    let yes = |b: bool| if b { "yes" } else { "no" };
    let kind = if t.control_type.is_empty() {
        "Control"
    } else {
        t.control_type.as_str()
    };
    format!(
        "{kind}. Invoke {}, toggle {}, select {}, scroll {}. Password field: {}.",
        yes(t.can_invoke),
        yes(t.can_toggle),
        yes(t.can_select),
        yes(t.can_scroll),
        yes(t.is_password)
    )
}

impl Automation {
    pub fn busy(&self) -> bool {
        self.pending.is_some()
    }

    fn spawn(
        &mut self,
        user: &str,
        x: i32,
        y: i32,
        req: WorkerRequest,
        wake: impl Fn() + Send + 'static,
    ) {
        let inspect = req.action == Action::Inspect;
        let (tx, rx) = channel();
        let started = std::thread::Builder::new()
            .name("keymate-uia".into())
            .spawn(move || {
                let _ = tx.send(keymate_uia::client::run(&req));
                wake();
            });
        match started {
            Ok(_) => {
                self.pending = Some(Pending {
                    user: user.to_string(),
                    x,
                    y,
                    inspect,
                    rx,
                })
            }
            Err(e) => self.result = format!("Could not start the automation worker: {e}"),
        }
    }

    /// Inspects the control at (x, y), the person's pointer position.
    pub fn inspect(&mut self, user: &str, x: i32, y: i32, wake: impl Fn() + Send + 'static) {
        if self.busy() {
            return;
        }
        self.result = "Inspecting…".into();
        self.spawn(
            user,
            x,
            y,
            WorkerRequest {
                x,
                y,
                action: Action::Inspect,
                value: None,
                expected_target_id: None,
            },
            wake,
        );
    }

    /// Runs the chosen action on the control inspected for `user`.
    pub fn run(&mut self, user: &str, wake: impl Fn() + Send + 'static) {
        if self.busy() {
            return;
        }
        let Some((who, x, y, target)) = self.inspected.clone().filter(|(u, ..)| u == user) else {
            self.result = "Inspect a control for this person first.".into();
            return;
        };
        if target.is_password {
            self.result = "Password fields are always excluded.".into();
            return;
        }
        self.result = format!("{}…", action_label(self.action));
        let req = WorkerRequest {
            x,
            y,
            action: self.action,
            value: None,
            expected_target_id: Some(target.id.clone()),
        };
        self.spawn(&who, x, y, req, wake);
    }

    /// Collects a finished request; returns true when the text changed.
    pub fn poll(&mut self) -> bool {
        let Some(pending) = &self.pending else {
            return false;
        };
        let resp = match pending.rx.try_recv() {
            Ok(r) => r,
            Err(std::sync::mpsc::TryRecvError::Empty) => return false,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.pending = None;
                self.result = "The automation worker stopped unexpectedly.".into();
                return true;
            }
        };
        let Pending {
            user,
            x,
            y,
            inspect,
            ..
        } = self.pending.take().expect("checked above");
        if inspect {
            self.result = match &resp.target {
                Some(t) => describe(t),
                None => resp.message.clone(),
            };
            self.inspected = resp.target.clone().map(|t| (user, x, y, t));
        } else {
            self.result = if resp.message.is_empty() {
                if resp.success {
                    "Done.".into()
                } else {
                    "The application refused the action.".into()
                }
            } else {
                resp.message.clone()
            };
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(password: bool) -> Target {
        Target {
            id: "t1".into(),
            name: String::new(),
            control_type: "Button".into(),
            can_invoke: true,
            can_toggle: false,
            can_select: false,
            can_scroll: false,
            can_set_value: false,
            is_password: password,
            process_id: 1,
        }
    }

    #[test]
    fn describe_never_mentions_names() {
        let d = describe(&target(false));
        assert_eq!(
            d,
            "Button. Invoke yes, toggle no, select no, scroll no. Password field: no."
        );
    }

    #[test]
    fn run_requires_inspection_for_the_same_person_and_never_touches_passwords() {
        let mut a = Automation::default();
        a.run("alice", || {});
        assert_eq!(a.result, "Inspect a control for this person first.");
        a.inspected = Some(("bob".into(), 1, 2, target(false)));
        a.run("alice", || {});
        assert_eq!(a.result, "Inspect a control for this person first.");
        a.inspected = Some(("alice".into(), 1, 2, target(true)));
        a.run("alice", || {});
        assert_eq!(a.result, "Password fields are always excluded.");
        assert!(!a.busy());
    }
}
