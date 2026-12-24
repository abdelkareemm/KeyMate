//! The sample's KeyMate connection (keymate-ipc client with `client_options`) against a real named-pipe server.

use keymate_ipc::{ClientEvent, KeyMateClient};
use keymate_sample_whiteboard::{client_options, APP_NAME, PIPE_ENV};
use std::sync::mpsc::{channel, Receiver};
use std::time::Duration;
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
use windows_sys::Win32::Storage::FileSystem::{ReadFile, WriteFile, PIPE_ACCESS_DUPLEX};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS,
    PIPE_TYPE_BYTE, PIPE_WAIT,
};

struct Server(HANDLE);

impl Server {
    fn create(name: &str) -> Server {
        let path: Vec<u16> = format!(r"\\.\pipe\{name}")
            .encode_utf16()
            .chain(Some(0))
            .collect();
        // Explicit owner = this user: an elevated administrator's default owner is BUILTIN\\Administrators, which
        // the client rejects as "not owned by the current user".
        let me = keymate_ipc::pipe::current_user_sid().expect("current user SID");
        let sddl: Vec<u16> = format!("O:{me}D:P(A;;GA;;;{me})")
            .encode_utf16()
            .chain(Some(0))
            .collect();
        let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        // SAFETY: valid NUL-terminated SDDL; `sd` receives a LocalAlloc'ed descriptor (leaked: test process only).
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut sd,
                std::ptr::null_mut(),
            )
        };
        assert_ne!(ok, 0, "SDDL");
        let sa = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd,
            bInheritHandle: 0,
        };
        // SAFETY: NUL-terminated name; `sa` outlives the call.
        let h = unsafe {
            CreateNamedPipeW(
                path.as_ptr(),
                PIPE_ACCESS_DUPLEX,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                1,
                65_540,
                65_540,
                0,
                &sa,
            )
        };
        assert_ne!(h, INVALID_HANDLE_VALUE);
        Server(h)
    }
    fn accept(&self) {
        // SAFETY: valid server handle; synchronous connect (already-connected is reported as an error and fine).
        unsafe { ConnectNamedPipe(self.0, std::ptr::null_mut()) };
    }
    fn read_exact(&self, n: usize) -> Option<Vec<u8>> {
        let mut buf = vec![0u8; n];
        let mut at = 0;
        while at < n {
            let mut got = 0u32;
            // SAFETY: buffer valid for the remaining length.
            let ok = unsafe {
                ReadFile(
                    self.0,
                    buf[at..].as_mut_ptr(),
                    (n - at) as u32,
                    &mut got,
                    std::ptr::null_mut(),
                )
            };
            if ok == 0 || got == 0 {
                return None;
            }
            at += got as usize;
        }
        Some(buf)
    }
    fn read_frame(&self) -> Option<String> {
        let len = u32::from_le_bytes(self.read_exact(4)?.try_into().ok()?) as usize;
        String::from_utf8(self.read_exact(len)?).ok()
    }
    fn send(&self, json: &str) {
        let f = keymate_ipc::protocol::frame(json.as_bytes()).expect("frame");
        let mut done = 0u32;
        // SAFETY: buffer valid for its length.
        let ok = unsafe {
            WriteFile(
                self.0,
                f.as_ptr(),
                f.len() as u32,
                &mut done,
                std::ptr::null_mut(),
            )
        };
        assert!(ok != 0 && done as usize == f.len());
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        // SAFETY: handle created above, closed once.
        unsafe { CloseHandle(self.0) };
    }
}

fn next(rx: &Receiver<ClientEvent>) -> ClientEvent {
    loop {
        let e = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("event within 5 s");
        if !matches!(e, ClientEvent::Message(_)) {
            return e;
        }
    }
}

fn client_on(name: &str) -> (KeyMateClient, Receiver<ClientEvent>) {
    // Only this test reads PIPE_ENV, so setting it briefly in-process is race-free.
    std::env::set_var(PIPE_ENV, name);
    let options = client_options();
    std::env::remove_var(PIPE_ENV);
    assert_eq!(options.pipe_name, name);
    assert_eq!(options.app_name, APP_NAME);
    assert!(options.claim_input);
    let (tx, rx) = channel();
    let tx = std::sync::Mutex::new(tx);
    let client = KeyMateClient::new(options, move |e| {
        let _ = tx.lock().unwrap().send(e.clone());
    })
    .expect("client");
    client.start();
    (client, rx)
}

#[test]
fn client_handshakes_dispatches_events_and_says_bye() {
    let name = format!("KeyMate.Sdk.test-{}", std::process::id());
    let server = Server::create(&name);
    let (client, rx) = client_on(&name);
    server.accept();
    let hello = server.read_frame().expect("hello frame");
    assert!(hello.starts_with("{\"t\":\"hello\""), "{hello}");
    let v: serde_json::Value = serde_json::from_str(&hello).unwrap();
    assert_eq!(v["protocol"], 1);
    assert_eq!(v["app"], APP_NAME);
    assert_eq!(v["pid"], std::process::id());
    assert_eq!(v["claim"], true);

    server.send(r#"{"t":"welcome","protocol":1,"serverPid":1,"session":1,"routing":true,"clientId":1,"clientPid":2}"#);
    server.send(r##"{"t":"users","users":[{"id":"u1","name":"Ann","color":"#FF0000"}]}"##);
    server.send(r#"{"t":"pointer","user":"u1","x":5,"y":6,"buttons":0,"inside":true}"#);
    server.send(r#"{"t":"key","user":"u1","vk":72,"scan":35,"down":true,"repeat":false,"extended":false,"mods":0,"text":"h"}"#);
    assert_eq!(next(&rx), ClientEvent::ConnectionChanged(true));
    assert_eq!(next(&rx), ClientEvent::RoutingChanged(true));
    assert!(
        matches!(next(&rx), ClientEvent::UsersChanged(u) if u.len() == 1 && u[0].name == "Ann")
    );
    assert!(
        matches!(next(&rx), ClientEvent::PointerMoved(p) if p.x == 5.0 && p.y == 6.0 && p.inside)
    );
    assert!(
        matches!(next(&rx), ClientEvent::Key(k) if k.vk == 72 && k.text.as_deref() == Some("h"))
    );

    // What the sample does on WM_DESTROY: bounded goodbye.
    let t0 = std::time::Instant::now();
    client.close();
    assert!(t0.elapsed() < Duration::from_secs(3), "close is bounded");
    assert_eq!(server.read_frame().as_deref(), Some("{\"t\":\"bye\"}"));
}
