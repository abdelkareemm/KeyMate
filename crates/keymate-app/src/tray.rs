//! Notification-area / menu-bar icon. The menu is built here from the latest state the UI published
//! (identical on every OS); each backend only renders it. Picks are sent back over a channel. Emergency
//! restore runs right on the icon's thread so it works even when the UI thread is busy.

use crate::config::{Label, OperatingMode, WorkspacePreset};
use crate::host::Host;
pub use keymate_platform::tray::MenuEntry;
use std::sync::mpsc::Sender;

#[derive(Clone, Debug, PartialEq)]
pub enum TrayCmd {
    Open,
    Start,
    Stop,
    Mode(OperatingMode),
    Preset(WorkspacePreset),
    ToggleUser(String),
    ClearInk,
    /// Pulse every pointer so people can find theirs.
    LocateAll,
    /// Pause or resume AI agent and remote seats.
    PauseSeats(bool),
    Emergency,
    /// Show the update dialog.
    UpdateOpen,
    Exit,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TrayState {
    pub sharing: bool,
    pub can_start: bool,
    pub mode: OperatingMode,
    /// (id, name, input enabled)
    pub users: Vec<(String, String, bool)>,
    /// Seats allowed: Some(paused) shows the pause item.
    pub seats: Option<bool>,
    /// Label of an available update, shown as a menu item.
    pub update: Option<String>,
}

impl Default for TrayState {
    fn default() -> Self {
        TrayState {
            sharing: false,
            can_start: false,
            mode: OperatingMode::SharedDesktop,
            users: Vec::new(),
            seats: None,
            update: None,
        }
    }
}

pub(crate) const ID_OPEN: usize = 1;
pub(crate) const ID_START: usize = 2;
pub(crate) const ID_STOP: usize = 3;
pub(crate) const ID_CLEAR: usize = 4;
pub(crate) const ID_EMERGENCY: usize = 5;
pub(crate) const ID_EXIT: usize = 6;
pub(crate) const ID_SEATS: usize = 7;
pub(crate) const ID_LOCATE: usize = 8;
pub(crate) const ID_UPDATE: usize = 9;
pub(crate) const ID_MODE: usize = 100;
pub(crate) const ID_PRESET: usize = 200;
pub(crate) const ID_USER: usize = 300;

fn item(id: usize, label: &str, checked: bool, enabled: bool) -> MenuEntry {
    MenuEntry::Item {
        id,
        label: label.to_string(),
        checked,
        enabled,
    }
}

/// The tray menu for a state (the same on Windows and macOS).
pub fn menu(s: &TrayState) -> Vec<MenuEntry> {
    let mut m = vec![item(ID_OPEN, "Open KeyMate", false, true)];
    if s.sharing {
        m.push(item(ID_STOP, "Pause sharing", false, true));
    } else {
        m.push(item(
            ID_START,
            if s.can_start {
                "Start shared desktop"
            } else {
                "Start shared desktop (assign devices first)"
            },
            false,
            s.can_start,
        ));
    }
    m.push(MenuEntry::Separator);
    m.push(MenuEntry::Submenu {
        label: "Operating mode".into(),
        items: OperatingMode::ALL
            .iter()
            .enumerate()
            .map(|(i, md)| item(ID_MODE + i, md.label(), *md == s.mode, true))
            .collect(),
    });
    m.push(MenuEntry::Submenu {
        label: "Workspace layout".into(),
        items: WorkspacePreset::ALL
            .iter()
            .enumerate()
            .filter(|(_, p)| **p != WorkspacePreset::Custom)
            .map(|(i, p)| item(ID_PRESET + i, p.label(), false, true))
            .collect(),
    });
    m.push(MenuEntry::Submenu {
        label: "People with input".into(),
        items: s
            .users
            .iter()
            .enumerate()
            .take(64)
            .map(|(i, (_, name, on))| item(ID_USER + i, name, *on, true))
            .collect(),
    });
    if s.sharing {
        m.push(item(ID_LOCATE, "Show everyone's pointer", false, true));
    }
    m.push(item(ID_CLEAR, "Clear annotations", false, true));
    if let Some(paused) = s.seats {
        m.push(item(
            ID_SEATS,
            if paused {
                "Resume agents"
            } else {
                "Pause agents"
            },
            false,
            true,
        ));
    }
    if let Some(label) = &s.update {
        m.push(item(ID_UPDATE, label, false, true));
    }
    m.push(MenuEntry::Separator);
    m.push(item(
        ID_EMERGENCY,
        crate::platform::EMERGENCY_MENU_LABEL,
        false,
        true,
    ));
    m.push(item(
        ID_EXIT,
        if cfg!(target_os = "macos") {
            "Quit KeyMate"
        } else {
            "Exit KeyMate"
        },
        false,
        true,
    ));
    m
}

/// The command a picked menu id stands for (None for dismissal or a stale id).
pub fn command_for(id: usize, s: &TrayState) -> Option<TrayCmd> {
    Some(match id {
        0 => return None,
        ID_OPEN => TrayCmd::Open,
        ID_START => TrayCmd::Start,
        ID_STOP => TrayCmd::Stop,
        ID_CLEAR => TrayCmd::ClearInk,
        ID_LOCATE => TrayCmd::LocateAll,
        ID_EMERGENCY => TrayCmd::Emergency,
        ID_SEATS => TrayCmd::PauseSeats(!s.seats.unwrap_or(true)),
        ID_UPDATE => TrayCmd::UpdateOpen,
        ID_EXIT => TrayCmd::Exit,
        n if (ID_MODE..ID_PRESET).contains(&n) => {
            TrayCmd::Mode(*OperatingMode::ALL.get(n - ID_MODE)?)
        }
        n if (ID_PRESET..ID_USER).contains(&n) => {
            TrayCmd::Preset(*WorkspacePreset::ALL.get(n - ID_PRESET)?)
        }
        n => TrayCmd::ToggleUser(s.users.get(n - ID_USER)?.0.clone()),
    })
}

fn tip_text(s: &TrayState) -> String {
    if s.sharing {
        format!("KeyMate (sharing · {})", s.mode.label())
    } else {
        "KeyMate (stopped)".to_string()
    }
}

fn dispatch(host: &Host, tx: &Sender<TrayCmd>, wake: &(dyn Fn() + Send), cmd: TrayCmd) {
    if cmd == TrayCmd::Emergency {
        host.emergency(crate::platform::EMERGENCY_TRAY_REASON);
    }
    if matches!(cmd, TrayCmd::Open | TrayCmd::UpdateOpen | TrayCmd::Exit) {
        if let Some(w) = crate::platform::own_main_window() {
            crate::platform::bring_to_front(w);
        }
    }
    let _ = tx.send(cmd);
    wake();
}

#[cfg(windows)]
#[path = "tray_win.rs"]
mod win;
#[cfg(windows)]
pub use win::Tray;

#[cfg(not(windows))]
pub use other::Tray;

/// Menu-bar icon through the OS backend's status item.
#[cfg(not(windows))]
mod other {
    use super::{dispatch, menu, tip_text, TrayCmd, TrayState};
    use crate::host::Host;
    use crate::os::tray::{StatusItem, TrayEvent};
    use std::sync::mpsc::Sender;
    use std::sync::{Arc, Mutex};

    pub struct Tray {
        state: Arc<Mutex<TrayState>>,
        item: StatusItem,
    }

    impl Tray {
        pub fn start(
            host: Host,
            tx: Sender<TrayCmd>,
            wake: impl Fn() + Send + 'static,
        ) -> Result<Tray, String> {
            let state = Arc::new(Mutex::new(TrayState::default()));
            let st = state.clone();
            let on_event = move |ev: TrayEvent| {
                let s = st.lock().unwrap_or_else(|p| p.into_inner()).clone();
                let cmd = match ev {
                    TrayEvent::Activate => Some(TrayCmd::Open),
                    TrayEvent::Pick(id) => super::command_for(id, &s),
                };
                if let Some(cmd) = cmd {
                    dispatch(&host, &tx, &wake, cmd);
                }
            };
            let initial = TrayState::default();
            let item = StatusItem::start(
                &tip_text(&initial),
                crate::icon::template_rgba(36),
                36,
                Box::new(on_event),
            )
            .map_err(|e| e.to_string())?;
            item.set_menu(menu(&initial));
            Ok(Tray { state, item })
        }

        /// Publishes new menu/tooltip state (cheap; only updates when something changed).
        pub fn update(&self, s: TrayState) {
            let mut g = self.state.lock().unwrap_or_else(|p| p.into_inner());
            if *g == s {
                return;
            }
            self.item.set_tooltip(&tip_text(&s));
            self.item.set_menu(menu(&s));
            *g = s;
        }
    }
}
