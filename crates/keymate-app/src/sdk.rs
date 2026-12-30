//! Hosts CORE's `keymate-ipc` SDK server so KeyMate-aware apps can receive per-person input.
//!
//! Off by default (Settings → "Allow KeyMate-aware apps to receive per-user input"). Local only: the
//! server's pipe DACL admits the current user and rejects remote clients. The input thread publishes
//! packets and pointers here; the router asks [`is_claimed`] so it leaves windows of claiming apps alone.

#[cfg(feature = "sdk")]
mod imp {
    use keymate_ipc::{
        InputPacket, PointerUpdate, SdkServer, SdkServerOptions, SdkUser, ServerEvent,
    };
    use std::sync::{Arc, Mutex, RwLock};

    struct State {
        server: Option<Arc<SdkServer>>,
        users: Vec<SdkUser>,
        routing: bool,
        status: String,
    }

    static STATE: RwLock<State> = RwLock::new(State {
        server: None,
        users: Vec::new(),
        routing: false,
        status: String::new(),
    });
    static LAST_STATUS: Mutex<String> = Mutex::new(String::new());

    fn read() -> std::sync::RwLockReadGuard<'static, State> {
        STATE.read().unwrap_or_else(|p| p.into_inner())
    }
    fn write() -> std::sync::RwLockWriteGuard<'static, State> {
        STATE.write().unwrap_or_else(|p| p.into_inner())
    }

    pub fn set_enabled(on: bool) {
        let mut st = write();
        if !on {
            if let Some(s) = st.server.take() {
                s.stop();
            }
            st.status.clear();
            return;
        }
        if st.server.is_some() {
            return;
        }
        let options = SdkServerOptions {
            on_event: Some(Box::new(|e: &ServerEvent| {
                if let ServerEvent::Status(s) = e {
                    *LAST_STATUS.lock().unwrap_or_else(|p| p.into_inner()) = s.clone();
                }
            })),
            ..SdkServerOptions::default()
        };
        match SdkServer::new(options) {
            Ok(server) => {
                server.start();
                server.set_users(&st.users);
                server.set_routing(st.routing);
                st.server = Some(Arc::new(server));
                st.status.clear();
            }
            Err(e) => st.status = format!("The SDK server could not start: {e}"),
        }
    }

    pub fn set_users(users: &[(String, String, String)]) {
        let users: Vec<SdkUser> = users
            .iter()
            .map(|(id, name, color)| SdkUser::new(id, name, color))
            .collect();
        let mut st = write();
        if st.users == users {
            return;
        }
        if let Some(s) = &st.server {
            s.set_users(&users);
        }
        st.users = users;
    }

    pub fn set_routing(active: bool) {
        let mut st = write();
        st.routing = active;
        if let Some(s) = &st.server {
            s.set_routing(active);
        }
    }

    pub fn is_claimed(window: isize) -> bool {
        read().server.as_ref().is_some_and(|s| s.is_claimed(window))
    }

    pub fn active() -> bool {
        read().server.is_some()
    }

    pub fn publish_pointers(pointers: &[(String, f64, f64, isize)]) {
        let st = read();
        let Some(s) = &st.server else { return };
        if s.clients().is_empty() {
            return;
        }
        let list: Vec<PointerUpdate> = pointers
            .iter()
            .map(|(u, x, y, t)| PointerUpdate::new(u.clone(), *x, *y, *t))
            .collect();
        s.publish_pointers(&list);
    }

    /// `Mouse(device, button_flags, wheel)` or `Key(device, vk, scan, up, e0)`.
    pub enum Packet<'a> {
        Mouse(&'a str, u16, i16),
        Key(&'a str, u16, u16, bool, bool),
    }

    pub fn publish_packets(packets: &[Packet<'_>], owner_of: impl Fn(&str) -> Option<String>) {
        let st = read();
        let Some(s) = &st.server else { return };
        if s.clients().is_empty() {
            return;
        }
        let list: Vec<InputPacket> = packets
            .iter()
            .map(|p| match *p {
                Packet::Mouse(d, flags, wheel) => InputPacket::mouse(d, flags, wheel),
                Packet::Key(d, vk, sc, up, e0) => InputPacket::key(d, vk, sc, up, e0),
            })
            .collect();
        s.publish_packets(&list, owner_of);
    }

    pub fn status(enabled: bool) -> String {
        let st = read();
        if !enabled {
            return "Off. No app can connect to KeyMate.".into();
        }
        if !st.status.is_empty() {
            return st.status.clone();
        }
        let Some(s) = &st.server else {
            return "Starting…".into();
        };
        let clients = s.clients();
        let last = LAST_STATUS
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        let mut text = match clients.len() {
            0 => format!(
                "On. Waiting for KeyMate-aware apps on {}; none are connected.",
                crate::platform_text::computer()
            ),
            _ => {
                let names: Vec<String> = clients
                    .iter()
                    .map(|c| {
                        if c.app_name.is_empty() {
                            c.process_name.clone()
                        } else {
                            c.app_name.clone()
                        }
                    })
                    .collect();
                format!("On. Connected: {}.", names.join(", "))
            }
        };
        if !last.is_empty() {
            text.push_str(&format!(" Last event: {last}"));
        }
        text
    }
}

#[cfg(not(feature = "sdk"))]
mod imp {
    use std::sync::RwLock;

    static ENABLED: RwLock<bool> = RwLock::new(false);

    pub fn set_enabled(on: bool) {
        *ENABLED.write().unwrap_or_else(|p| p.into_inner()) = on;
    }
    pub fn set_users(_users: &[(String, String, String)]) {}
    pub fn set_routing(_active: bool) {}
    pub fn is_claimed(_window: isize) -> bool {
        false
    }
    pub fn active() -> bool {
        false
    }
    pub fn publish_pointers(_pointers: &[(String, f64, f64, isize)]) {}
    pub enum Packet<'a> {
        Mouse(&'a str, u16, i16),
        Key(&'a str, u16, u16, bool, bool),
    }
    pub fn publish_packets(_packets: &[Packet<'_>], _owner_of: impl Fn(&str) -> Option<String>) {}
    pub fn status(enabled: bool) -> String {
        if enabled {
            "On, but this build was made without the SDK server, so no app can connect.".into()
        } else {
            "Off. No app can connect to KeyMate.".into()
        }
    }
}

pub use imp::*;

#[cfg(all(test, feature = "sdk"))]
mod tests {
    use super::*;

    #[test]
    fn server_starts_publishes_and_stops() {
        assert!(status(false).starts_with("Off"));
        set_users(&[("alice".into(), "Alice".into(), "#168BFF".into())]);
        set_enabled(true);
        assert!(
            active() || status(true).contains("could not start"),
            "{}",
            status(true)
        );
        if active() {
            assert!(status(true).starts_with("On."), "{}", status(true));
            // A real client on the same pipe sees the people and the routing state.
            use keymate_ipc::{KeyMateClient, KeyMateClientOptions};
            let (client, events) = KeyMateClient::with_channel(KeyMateClientOptions {
                app_name: "AppTest".into(),
                claim_input: false,
                ..Default::default()
            })
            .expect("client");
            client.start();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
            while std::time::Instant::now() < deadline && client.find_user("alice").is_none() {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            let seen: Vec<String> = events.try_iter().map(|e| format!("{e:?}")).collect();
            assert!(
                client.is_connected(),
                "client did not connect; status: {}; events: {seen:?}",
                status(true)
            );
            assert_eq!(
                client.find_user("alice").map(|u| u.name),
                Some("Alice".to_string())
            );
            assert!(status(true).contains("AppTest"), "{}", status(true));
            client.close();
            set_routing(true);
            publish_pointers(&[("alice".into(), 10.0, 20.0, 0)]);
            publish_packets(&[Packet::Key("DEV", 0x41, 0x1E, false, false)], |_| {
                Some("alice".into())
            });
            assert!(!is_claimed(0));
        }
        set_enabled(false);
        assert!(!active());
    }
}
