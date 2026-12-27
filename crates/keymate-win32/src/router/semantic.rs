//! Bounded background-click worker. No provider runs on the input thread. Inspecting an
//! unsupported canvas falls back to posted input; once Invoke is attempted, never replay
//! the click (a timed-out provider may already have acted).
use keymate_uia::{Action, WorkerRequest};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Mutex, Weak,
    },
    thread,
    time::Duration,
};
#[derive(Clone)]
pub(super) struct Click {
    pub user: Arc<str>,
    pub target: isize,
    pub pid: u32,
    pub x: i32,
    pub y: i32,
    pub epoch: u64,
    pub at_ms: u64,
    pub cancel: Arc<AtomicBool>,
}
pub(super) struct Completed {
    pub click: Click,
    pub attempted: bool,
}
pub(super) struct Worker {
    send: mpsc::SyncSender<Click>,
    pub completed: mpsc::Receiver<Completed>,
    cancellations: Mutex<Vec<Weak<AtomicBool>>>,
    available: bool,
}
impl Worker {
    pub fn start() -> Self {
        let (send, receive) = mpsc::sync_channel::<Click>(16);
        let (done, completed) = mpsc::sync_channel(16);
        let _ = thread::Builder::new()
            .name("KeyMate semantic click".into())
            .spawn(move || {
                while let Ok(click) = receive.recv() {
                    let cancelled = &click.cancel;
                    let attempted = std::panic::catch_unwind(|| {
                        if cancelled.load(Ordering::Acquire) {
                            return true;
                        }
                        if crate::util::window_pid(click.target) != click.pid {
                            return false;
                        }
                        let mut request = WorkerRequest {
                            x: click.x,
                            y: click.y,
                            action: Action::Inspect,
                            value: None,
                            expected_target_id: None,
                        };
                        let path = keymate_uia::client::default_worker_path();
                        let inspected = keymate_uia::client::run_with(
                            &request,
                            &path,
                            Duration::from_millis(250),
                            Some(cancelled),
                        );
                        let Some(control) = inspected.target.filter(|t| {
                            inspected.success && t.process_id as u32 == click.pid && !t.is_password
                        }) else {
                            return false;
                        };
                        request.action = if control.can_invoke {
                            Action::Invoke
                        } else if control.can_toggle {
                            Action::Toggle
                        } else if control.can_select {
                            Action::Select
                        } else {
                            return false;
                        };
                        request.expected_target_id = Some(control.id);
                        if cancelled.load(Ordering::Acquire) {
                            return true;
                        }
                        let _ = keymate_uia::client::run_with(
                            &request,
                            &path,
                            Duration::from_millis(500),
                            Some(cancelled),
                        );
                        true
                    })
                    .unwrap_or(true); // Ambiguous failure must never duplicate an action.
                    if done.send(Completed { click, attempted }).is_err() {
                        break;
                    }
                }
            });
        Self {
            send,
            completed,
            cancellations: Mutex::new(Vec::new()),
            available: keymate_uia::client::default_worker_path().is_file(),
        }
    }
    pub fn submit(&self, click: Click) -> Result<(), Click> {
        let mut cancellations = self.cancellations.lock().unwrap_or_else(|e| e.into_inner());
        cancellations.retain(|w| w.strong_count() != 0);
        cancellations.push(Arc::downgrade(&click.cancel));
        self.send.try_send(click).map_err(|e| match e {
            mpsc::TrySendError::Full(click) | mpsc::TrySendError::Disconnected(click) => click,
        })
    }
    pub fn available(&self) -> bool {
        self.available
    }
    pub fn cancel(&self) {
        for weak in self
            .cancellations
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain(..)
        {
            if let Some(cancel) = weak.upgrade() {
                cancel.store(true, Ordering::Release);
            }
        }
    }
}
