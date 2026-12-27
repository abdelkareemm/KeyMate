//! Portable tray / menu-bar menu model. The app builds the menu; each backend renders it natively
//! (Shell_NotifyIcon popup menu on Windows, NSStatusItem menu on macOS).

/// One entry of the tray menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MenuEntry {
    /// A clickable item; `id` comes back in [`TrayEvent::Pick`].
    Item {
        id: usize,
        label: String,
        checked: bool,
        enabled: bool,
    },
    Separator,
    Submenu {
        label: String,
        items: Vec<MenuEntry>,
    },
}

/// What happened on the status item.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayEvent {
    /// The icon itself was clicked (Windows: left click; macOS: never, the menu opens instead).
    Activate,
    /// A menu item was picked.
    Pick(usize),
}

/// Callback for status-item events; runs on the backend's UI/tray thread.
pub type TrayCallback = Box<dyn Fn(TrayEvent) + Send + 'static>;
