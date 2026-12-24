//! Per-user input state machines (port of `KeyMate.Core/InputEngine.cs`).
//!
//! Every device is attributed to exactly one user through `KeyMateConfig::assignments`. Keys and buttons are
//! reference-counted per device, so a user holding Shift on two keyboards keeps Shift until both release it, and a
//! disconnected device never leaves a stuck key or button behind.
//!
//! Hot path: [`InputEngine::process`] takes a [`DeviceHandle`] (interned once with [`InputEngine::device`]), does no
//! allocation, no hashing and no string comparison. Key and button state are fixed-size bitsets.
use crate::error::{Error, Result};
use crate::maps::StrMap;
use crate::model::{
    clamp_f, DeviceHandle, InputEvent, InputKind, KeyMateConfig, MouseButton, RectD, UserProfile,
};

/// Maximum simultaneous touch contacts per user (`InputEngine` rejects the 129th).
pub const MAX_TOUCH_CONTACTS: usize = 128;

/// A set of virtual-key codes 0..=255.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub struct KeySet([u64; 4]);

impl KeySet {
    pub const EMPTY: KeySet = KeySet([0; 4]);

    #[inline]
    pub fn contains(&self, vk: u8) -> bool {
        self.0[(vk >> 6) as usize] & (1u64 << (vk & 63)) != 0
    }
    /// Returns `true` if the key was not already present.
    #[inline]
    pub fn insert(&mut self, vk: u8) -> bool {
        let (w, b) = ((vk >> 6) as usize, 1u64 << (vk & 63));
        let added = self.0[w] & b == 0;
        self.0[w] |= b;
        added
    }
    /// Returns `true` if the key was present.
    #[inline]
    pub fn remove(&mut self, vk: u8) -> bool {
        let (w, b) = ((vk >> 6) as usize, 1u64 << (vk & 63));
        let had = self.0[w] & b != 0;
        self.0[w] &= !b;
        had
    }
    #[inline]
    pub fn len(&self) -> usize {
        self.0.iter().map(|w| w.count_ones() as usize).sum()
    }
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.0 == [0; 4]
    }
    pub fn clear(&mut self) {
        self.0 = [0; 4];
    }
    #[inline]
    pub fn union(&self, other: &KeySet) -> KeySet {
        KeySet([
            self.0[0] | other.0[0],
            self.0[1] | other.0[1],
            self.0[2] | other.0[2],
            self.0[3] | other.0[3],
        ])
    }
    #[inline]
    pub fn difference(&self, other: &KeySet) -> KeySet {
        KeySet([
            self.0[0] & !other.0[0],
            self.0[1] & !other.0[1],
            self.0[2] & !other.0[2],
            self.0[3] & !other.0[3],
        ])
    }
    /// Keys in ascending virtual-key order.
    pub fn iter(&self) -> impl Iterator<Item = u8> + '_ {
        (0u16..256)
            .map(|v| v as u8)
            .filter(move |&v| self.contains(v))
    }
}

/// A set of mouse buttons (bit `n` = `MouseButton` value `n`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub struct ButtonSet(u8);

impl ButtonSet {
    pub const EMPTY: ButtonSet = ButtonSet(0);
    #[inline]
    pub fn contains(&self, b: MouseButton) -> bool {
        self.0 & (1 << b as u8) != 0
    }
    #[inline]
    pub fn insert(&mut self, b: MouseButton) -> bool {
        let added = !self.contains(b);
        self.0 |= 1 << b as u8;
        added
    }
    #[inline]
    pub fn remove(&mut self, b: MouseButton) -> bool {
        let had = self.contains(b);
        self.0 &= !(1 << b as u8);
        had
    }
    #[inline]
    pub fn len(&self) -> usize {
        self.0.count_ones() as usize
    }
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.0 == 0
    }
    pub fn clear(&mut self) {
        self.0 = 0;
    }
    /// Raw bits (bit `n` = button value `n`).
    pub fn bits(&self) -> u8 {
        self.0
    }
    pub fn iter(&self) -> impl Iterator<Item = MouseButton> + '_ {
        MouseButton::ALL
            .iter()
            .copied()
            .filter(move |b| self.contains(*b))
    }
}

#[inline]
fn button_from_code(code: i32) -> Option<MouseButton> {
    match code {
        1 => Some(MouseButton::Left),
        2 => Some(MouseButton::Right),
        3 => Some(MouseButton::Middle),
        4 => Some(MouseButton::X1),
        5 => Some(MouseButton::X2),
        _ => None,
    }
}

/// One active touch contact.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TouchContact {
    pub device: DeviceHandle,
    pub contact_id: i32,
    pub x: f64,
    pub y: f64,
}

/// Everything KeyMate knows about one person's input (`UserInputState`).
#[derive(Debug, Clone, PartialEq)]
pub struct UserInputState {
    user_id: String,
    pub x: f64,
    pub y: f64,
    pub keys: KeySet,
    pub buttons: ButtonSet,
    pub touches: Vec<TouchContact>,
    pub hover_target: Option<String>,
    pub keyboard_target: Option<String>,
    pub scroll_target: Option<String>,
    pub drag_target: Option<String>,
    pub last_sequence: u64,
    pub last_activity_timestamp: i64,
    pub vertical_scroll: f64,
    pub horizontal_scroll: f64,
    pub click_count: i32,
    pub last_click_timestamp: i64,
    last_click_x: f64,
    last_click_y: f64,
    last_click_button: Option<MouseButton>,
}

impl UserInputState {
    fn new(user_id: &str) -> Self {
        UserInputState {
            user_id: user_id.to_string(),
            x: 0.0,
            y: 0.0,
            keys: KeySet::EMPTY,
            buttons: ButtonSet::EMPTY,
            touches: Vec::with_capacity(4),
            hover_target: None,
            keyboard_target: None,
            scroll_target: None,
            drag_target: None,
            last_sequence: 0,
            last_activity_timestamp: 0,
            vertical_scroll: 0.0,
            horizontal_scroll: 0.0,
            click_count: 0,
            last_click_timestamp: 0,
            last_click_x: 0.0,
            last_click_y: 0.0,
            last_click_button: None,
        }
    }
    pub fn user_id(&self) -> &str {
        &self.user_id
    }
    pub fn shift(&self) -> bool {
        self.keys.contains(16) || self.keys.contains(160) || self.keys.contains(161)
    }
    pub fn control(&self) -> bool {
        self.keys.contains(17) || self.keys.contains(162) || self.keys.contains(163)
    }
    pub fn alt(&self) -> bool {
        self.keys.contains(18) || self.keys.contains(164) || self.keys.contains(165)
    }
    pub fn windows(&self) -> bool {
        self.keys.contains(91) || self.keys.contains(92)
    }
    pub fn dragging(&self) -> bool {
        self.buttons.contains(MouseButton::Left)
    }
    fn touch_index(&self, device: DeviceHandle, contact: i32) -> Option<usize> {
        self.touches
            .iter()
            .position(|t| t.device == device && t.contact_id == contact)
    }
}

#[derive(Debug, Clone)]
struct DeviceSlot {
    id: String,
    /// Index into `InputEngine::users`, resolved from the configuration's assignments.
    user: Option<u32>,
    keys: KeySet,
    buttons: ButtonSet,
}

/// What a disconnect or reassignment released for the previous owner: keys and buttons that are no longer held by
/// any of that user's devices. Routers use this to inject the matching key-up/button-up events (fail-open).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Released {
    pub keys: KeySet,
    pub buttons: ButtonSet,
    pub touches: usize,
}

/// The per-user input engine (`InputEngine`).
#[derive(Debug, Clone)]
pub struct InputEngine {
    config: KeyMateConfig,
    devices: Vec<DeviceSlot>,
    index: StrMap<u32>,
    users: Vec<UserInputState>,
    /// `users[i]` uses `config.profiles[profile_of[i]]`.
    profile_of: Vec<u32>,
    dirty: bool,
    pub desktop_bounds: Option<RectD>,
    sequence: u64,
    processed: u64,
    ignored: u64,
}

impl InputEngine {
    /// Validates `config` and creates one state per profile.
    pub fn new(config: KeyMateConfig) -> Result<Self> {
        config.validate()?;
        let mut e = InputEngine {
            config,
            devices: Vec::new(),
            index: StrMap::new_ignore_case(),
            users: Vec::new(),
            profile_of: Vec::new(),
            dirty: true,
            desktop_bounds: None,
            sequence: 0,
            processed: 0,
            ignored: 0,
        };
        e.synchronize_profiles();
        Ok(e)
    }

    pub fn config(&self) -> &KeyMateConfig {
        &self.config
    }

    /// Mutable access to the live configuration (profiles, assignments). The engine re-resolves users and
    /// assignments before the next event, like the C# engine which reads the shared config object.
    pub fn config_mut(&mut self) -> &mut KeyMateConfig {
        self.dirty = true;
        &mut self.config
    }

    /// Replaces the configuration (validated), keeping state of users that still exist.
    pub fn set_config(&mut self, config: KeyMateConfig) -> Result<()> {
        config.validate()?;
        self.config = config;
        self.synchronize_profiles();
        Ok(())
    }

    pub fn into_config(self) -> KeyMateConfig {
        self.config
    }

    /// Adds states for new profiles, removes states of deleted ones and re-resolves device owners.
    pub fn synchronize_profiles(&mut self) {
        let config = &self.config;
        self.users
            .retain(|u| config.profiles.iter().any(|p| p.id == u.user_id));
        for p in &config.profiles {
            if !self.users.iter().any(|u| u.user_id == p.id) {
                self.users.push(UserInputState::new(&p.id));
            }
        }
        self.profile_of.clear();
        for u in &self.users {
            let i = config
                .profiles
                .iter()
                .position(|p| p.id == u.user_id)
                .unwrap_or(0);
            self.profile_of.push(i as u32);
        }
        for slot in &mut self.devices {
            slot.user = Self::resolve(config, &self.users, &slot.id);
        }
        self.dirty = false;
    }

    fn resolve(config: &KeyMateConfig, users: &[UserInputState], device: &str) -> Option<u32> {
        let owner = config.assignments.get(device)?;
        users
            .iter()
            .position(|u| &u.user_id == owner)
            .map(|i| i as u32)
    }

    #[inline]
    fn sync(&mut self) {
        if self.dirty {
            self.synchronize_profiles();
        }
    }

    /// Interns a device id (case-insensitive) and returns its handle. Allocates only the first time a device is seen.
    pub fn device(&mut self, device_id: &str) -> DeviceHandle {
        if let Some(&i) = self.index.get(device_id) {
            return DeviceHandle(i);
        }
        self.sync();
        let i = self.devices.len() as u32;
        let user = Self::resolve(&self.config, &self.users, device_id);
        self.devices.push(DeviceSlot {
            id: device_id.to_string(),
            user,
            keys: KeySet::EMPTY,
            buttons: ButtonSet::EMPTY,
        });
        self.index.insert(device_id, i);
        DeviceHandle(i)
    }

    /// Handle of an already interned device.
    pub fn handle(&self, device_id: &str) -> Option<DeviceHandle> {
        self.index.get(device_id).map(|&i| DeviceHandle(i))
    }

    /// Device id of a handle.
    pub fn device_id(&self, handle: DeviceHandle) -> Option<&str> {
        self.devices.get(handle.0 as usize).map(|d| d.id.as_str())
    }

    /// Owner of a device handle.
    pub fn owner_of(&self, handle: DeviceHandle) -> Option<&str> {
        let slot = self.devices.get(handle.0 as usize)?;
        if self.dirty {
            return self.config.assignments.get(&slot.id).map(String::as_str);
        }
        slot.user.map(|u| self.users[u as usize].user_id.as_str())
    }

    /// State of one user.
    pub fn state(&self, user_id: &str) -> Option<&UserInputState> {
        self.users.iter().find(|u| u.user_id == user_id)
    }
    pub fn state_mut(&mut self, user_id: &str) -> Option<&mut UserInputState> {
        self.users.iter_mut().find(|u| u.user_id == user_id)
    }
    /// All user states, in profile order of creation.
    pub fn states(&self) -> impl Iterator<Item = &UserInputState> + '_ {
        self.users.iter()
    }

    pub fn sequence(&self) -> u64 {
        self.sequence
    }
    pub fn processed_events(&self) -> u64 {
        self.processed
    }
    pub fn ignored_events(&self) -> u64 {
        self.ignored
    }

    /// Assigns a device to a user, first releasing everything it held for its previous owner.
    pub fn assign(&mut self, device_id: &str, user_id: &str) -> Result<Released> {
        if crate::model::is_blank(device_id) {
            return Err(Error::argument(
                "The value cannot be an empty string or composed entirely of whitespace.",
            ));
        }
        if !self.config.profiles.iter().any(|p| p.id == user_id) {
            return Err(Error::argument("Unknown user."));
        }
        let released = self.disconnect(device_id);
        self.config
            .assignments
            .insert(device_id, user_id.to_string());
        self.synchronize_profiles();
        Ok(released)
    }

    /// Removes a device's assignment (after releasing its state).
    pub fn unassign(&mut self, device_id: &str) -> Released {
        let released = self.disconnect(device_id);
        self.config.assignments.remove(device_id);
        self.synchronize_profiles();
        released
    }

    /// Moves a user's pointer, clamped to their workspace (when restricted) or the desktop bounds.
    pub fn set_position(&mut self, user_id: &str, x: f64, y: f64) -> Result<()> {
        if !x.is_finite() || !y.is_finite() {
            return Err(Error::argument("Cursor coordinates must be finite."));
        }
        self.sync();
        let u = self
            .users
            .iter()
            .position(|u| u.user_id == user_id)
            .ok_or_else(|| Error::argument("Unknown user."))?;
        let profile = &self.config.profiles[self.profile_of[u] as usize];
        let (x, y) = Self::clamp_for(profile, self.desktop_bounds, x, y);
        let s = &mut self.users[u];
        s.x = x;
        s.y = y;
        Ok(())
    }

    #[inline]
    fn clamp_for(profile: &UserProfile, desktop: Option<RectD>, x: f64, y: f64) -> (f64, f64) {
        match (profile.restrict_to_workspace, profile.workspace, desktop) {
            (true, Some(w), _) => w.clamp(x, y),
            (_, _, Some(d)) => d.clamp(x, y),
            _ => (x, y),
        }
    }

    #[inline]
    fn any_device_holding(
        devices: &[DeviceSlot],
        user: u32,
        key: Option<u8>,
        button: Option<MouseButton>,
    ) -> bool {
        devices.iter().any(|d| {
            d.user == Some(user)
                && match (key, button) {
                    (Some(k), _) => d.keys.contains(k),
                    (_, Some(b)) => d.buttons.contains(b),
                    _ => false,
                }
        })
    }

    /// Processes one event. Returns `false` (and counts it as ignored) for synthetic, unattributed, disabled,
    /// malformed or overflowing input; a rejected event never changes any state.
    #[inline]
    pub fn process(&mut self, input: &InputEvent) -> bool {
        self.sync();
        let accepted = self.apply(input);
        if accepted {
            self.processed += 1;
        } else {
            self.ignored += 1;
        }
        accepted
    }

    /// Interns `device_id` and processes `input` as coming from it (convenience for non-hot paths and tests).
    /// Unknown, unassigned device ids are rejected without being interned, so a stream of random ids cannot grow
    /// the device table.
    pub fn process_from(&mut self, device_id: &str, mut input: InputEvent) -> bool {
        input.device = match self.handle(device_id) {
            Some(h) => h,
            None if self.config.assignments.contains_key(device_id) => self.device(device_id),
            None => {
                self.ignored += 1;
                return false;
            }
        };
        self.process(&input)
    }

    #[inline]
    fn apply(&mut self, input: &InputEvent) -> bool {
        if input.synthetic
            || !input.x.is_finite()
            || !input.y.is_finite()
            || !input.value.is_finite()
        {
            return false;
        }
        let d = input.device.0 as usize;
        let Some(slot) = self.devices.get(d) else {
            return false;
        };
        let Some(u) = slot.user else { return false };
        let profile = &self.config.profiles[self.profile_of[u as usize] as usize];
        if !profile.allow_input {
            return false;
        }
        let state = &self.users[u as usize];
        let kind = input.kind;
        let key = match kind {
            InputKind::KeyDown | InputKind::KeyUp => match u8::try_from(input.code) {
                Ok(k) => Some(k),
                Err(_) => return false,
            },
            _ => None,
        };
        let button = match kind {
            InputKind::ButtonDown | InputKind::ButtonUp => match button_from_code(input.code) {
                Some(b) => Some(b),
                None => return false,
            },
            _ => None,
        };
        let touch = match kind {
            InputKind::TouchDown | InputKind::TouchMove | InputKind::TouchUp => {
                state.touch_index(input.device, input.contact_id)
            }
            _ => None,
        };
        if (kind == InputKind::TouchDown
            && touch.is_none()
            && state.touches.len() >= MAX_TOUCH_CONTACTS)
            || (kind == InputKind::TouchMove && touch.is_none())
        {
            return false;
        }
        let (sens, scroll) = (profile.sensitivity, profile.scroll_speed);
        let overflow = match kind {
            InputKind::Move => {
                !(state.x + input.x * sens).is_finite() || !(state.y + input.y * sens).is_finite()
            }
            InputKind::Scroll => !(state.vertical_scroll + input.value * scroll).is_finite(),
            InputKind::HorizontalScroll => {
                !(state.horizontal_scroll + input.value * scroll).is_finite()
            }
            _ => false,
        };
        if overflow {
            return false;
        }
        let double_click_ms = profile.double_click_milliseconds as f64;
        let clamp = match (
            profile.restrict_to_workspace,
            profile.workspace,
            self.desktop_bounds,
        ) {
            (true, Some(w), _) => Some(w),
            (_, _, Some(b)) => Some(b),
            _ => None,
        };

        match kind {
            InputKind::KeyDown => {
                let k = key.unwrap_or(0);
                self.devices[d].keys.insert(k);
                self.users[u as usize].keys.insert(k);
            }
            InputKind::KeyUp => {
                let k = key.unwrap_or(0);
                self.devices[d].keys.remove(k);
                if !Self::any_device_holding(&self.devices, u, Some(k), None) {
                    self.users[u as usize].keys.remove(k);
                }
            }
            InputKind::ButtonDown => {
                let b = button.unwrap_or(MouseButton::Left);
                let first = self.devices[d].buttons.insert(b);
                let s = &mut self.users[u as usize];
                if first {
                    let elapsed_ms =
                        (input.timestamp_us.wrapping_sub(s.last_click_timestamp)) as f64 / 1000.0;
                    s.click_count = if s.last_click_button == Some(b)
                        && elapsed_ms >= 0.0
                        && elapsed_ms <= double_click_ms
                        && (s.x - s.last_click_x).abs() <= 4.0
                        && (s.y - s.last_click_y).abs() <= 4.0
                    {
                        s.click_count % 2 + 1
                    } else {
                        1
                    };
                    s.last_click_timestamp = input.timestamp_us;
                    s.last_click_button = Some(b);
                    s.last_click_x = s.x;
                    s.last_click_y = s.y;
                }
                s.buttons.insert(b);
            }
            InputKind::ButtonUp => {
                let b = button.unwrap_or(MouseButton::Left);
                self.devices[d].buttons.remove(b);
                let held = Self::any_device_holding(&self.devices, u, None, Some(b));
                let s = &mut self.users[u as usize];
                if !held {
                    s.buttons.remove(b);
                }
                if !s.dragging() {
                    s.drag_target = None;
                }
            }
            _ => {
                let s = &mut self.users[u as usize];
                match kind {
                    InputKind::Move => {
                        s.x += input.x * sens;
                        s.y += input.y * sens;
                    }
                    InputKind::AbsoluteMove => {
                        s.x = input.x;
                        s.y = input.y;
                    }
                    InputKind::Scroll => s.vertical_scroll += input.value * scroll,
                    InputKind::HorizontalScroll => s.horizontal_scroll += input.value * scroll,
                    InputKind::TouchDown | InputKind::TouchMove => match touch {
                        Some(i) => {
                            s.touches[i].x = input.x;
                            s.touches[i].y = input.y;
                        }
                        None => s.touches.push(TouchContact {
                            device: input.device,
                            contact_id: input.contact_id,
                            x: input.x,
                            y: input.y,
                        }),
                    },
                    InputKind::TouchUp => {
                        if let Some(i) = touch {
                            s.touches.remove(i);
                        }
                    }
                    _ => {}
                }
            }
        }
        self.sequence += 1;
        let s = &mut self.users[u as usize];
        if let Some(r) = clamp {
            let (cx, cy) = (
                clamp_f(s.x, r.x, r.x + (r.width - 1.0).max(0.0)),
                clamp_f(s.y, r.y, r.y + (r.height - 1.0).max(0.0)),
            );
            s.x = cx;
            s.y = cy;
        }
        s.last_sequence = self.sequence;
        s.last_activity_timestamp = input.timestamp_us;
        true
    }

    /// Forgets a device's held keys, buttons and touch contacts; the user's state keeps whatever their other
    /// devices still hold. The assignment itself is kept.
    pub fn disconnect(&mut self, device_id: &str) -> Released {
        match self.handle(device_id) {
            Some(h) => self.disconnect_handle(h),
            None => Released::default(),
        }
    }

    /// [`InputEngine::disconnect`] by handle.
    pub fn disconnect_handle(&mut self, handle: DeviceHandle) -> Released {
        self.sync();
        let d = handle.0 as usize;
        let Some(slot) = self.devices.get_mut(d) else {
            return Released::default();
        };
        slot.keys.clear();
        slot.buttons.clear();
        let Some(u) = slot.user else {
            return Released::default();
        };
        let mut still_keys = KeySet::EMPTY;
        let mut still_buttons = ButtonSet::EMPTY;
        for other in self.devices.iter().filter(|o| o.user == Some(u)) {
            still_keys = still_keys.union(&other.keys);
            still_buttons.0 |= other.buttons.0;
        }
        let s = &mut self.users[u as usize];
        let released_keys = s.keys.difference(&still_keys);
        let released_buttons = ButtonSet(s.buttons.0 & !still_buttons.0);
        s.keys = KeySet(std::array::from_fn(|i| s.keys.0[i] & still_keys.0[i]));
        s.buttons = ButtonSet(s.buttons.0 & still_buttons.0);
        let before = s.touches.len();
        s.touches.retain(|t| t.device != handle);
        if !s.dragging() {
            s.drag_target = None;
        }
        Released {
            keys: released_keys,
            buttons: released_buttons,
            touches: before - s.touches.len(),
        }
    }

    /// Releases a user's state on every device they own (emergency release for one person).
    pub fn release_user(&mut self, user_id: &str) -> Released {
        self.sync();
        let Some(u) = self.users.iter().position(|s| s.user_id == user_id) else {
            return Released::default();
        };
        for slot in self.devices.iter_mut().filter(|d| d.user == Some(u as u32)) {
            slot.keys.clear();
            slot.buttons.clear();
        }
        let s = &mut self.users[u];
        let r = Released {
            keys: s.keys,
            buttons: s.buttons,
            touches: s.touches.len(),
        };
        s.keys.clear();
        s.buttons.clear();
        s.touches.clear();
        s.drag_target = None;
        r
    }

    /// Clears every device and user state (positions are kept).
    pub fn reset(&mut self) {
        for slot in &mut self.devices {
            slot.keys.clear();
            slot.buttons.clear();
        }
        for s in &mut self.users {
            s.keys.clear();
            s.buttons.clear();
            s.touches.clear();
            s.drag_target = None;
            s.keyboard_target = None;
            s.hover_target = None;
            s.scroll_target = None;
            s.vertical_scroll = 0.0;
            s.horizontal_scroll = 0.0;
            s.click_count = 0;
            s.last_click_timestamp = 0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyset_ops() {
        let mut k = KeySet::EMPTY;
        assert!(k.insert(0) && k.insert(255) && k.insert(64) && !k.insert(64));
        assert_eq!(k.len(), 3);
        assert_eq!(k.iter().collect::<Vec<_>>(), vec![0, 64, 255]);
        assert!(k.remove(64) && !k.remove(64));
        let mut b = ButtonSet::EMPTY;
        assert!(b.insert(MouseButton::X2) && b.contains(MouseButton::X2) && b.len() == 1);
    }
}
