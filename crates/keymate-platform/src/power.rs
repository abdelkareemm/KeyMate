//! Portable sleep / lock events every backend reports.

/// A system power or session change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SystemEvent {
    /// About to sleep (delivered before the system suspends, where the OS allows).
    Suspend,
    Resume,
    /// The session was locked, switched away from or disconnected.
    Lock,
    Unlock,
}

/// Callback for [`SystemEvent`]s; runs on a backend thread.
pub type SystemCallback = Box<dyn Fn(SystemEvent) + Send + 'static>;
