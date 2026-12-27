//! Per-person clipboard bookkeeping the UI may show (never clipboard contents).

use std::sync::Arc;

/// What the UI may show about a user's clipboard (never its contents).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClipboardSlotInfo {
    pub user_id: Arc<str>,
    pub formats: usize,
    pub bytes: usize,
    pub age_ms: u64,
    /// This user's copy is the one on the system clipboard now.
    pub on_system_clipboard: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ClipboardStats {
    pub copies_attributed: u64,
    pub copies_unowned: u64,
    pub swaps: u64,
    pub swap_failures: u64,
    pub skipped_private: u64,
}
