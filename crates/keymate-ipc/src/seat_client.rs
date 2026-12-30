//! Client end of the seat pipe, used by `KeyMate.exe --mcp`, remote-seat bridges and tests.
use crate::pipe::{self, ConnectError, Pipe};
use crate::seat::{
    read_seat_frame, seat_frame_bytes, seat_pipe_name_for_session, SeatButton, SeatInfo, SeatKind,
    SeatRect, SeatReply, SeatRequest, SeatStatus, SeatWindow,
};
use std::time::Duration;

/// A registered seat connection.
pub struct SeatClient {
    pipe: Pipe,
    next_id: u64,
    info: Option<SeatInfo>,
    /// Longest wait for a reply (approval waits use `approval_timeout`).
    pub reply_timeout: Duration,
}

/// Why connecting or a request failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SeatError {
    /// KeyMate is not running, or AI agents / remote seats are turned off.
    Unavailable,
    /// A pipe with that name exists but belongs to another user.
    Untrusted,
    /// The connection broke.
    Disconnected,
    /// KeyMate refused the request; the message says why.
    Refused(String),
}

impl std::fmt::Display for SeatError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SeatError::Unavailable => f.write_str(
                "KeyMate is not running or \"Allow AI agents and remote seats\" is off in Settings",
            ),
            SeatError::Untrusted => f.write_str("the KeyMate pipe belongs to another user"),
            SeatError::Disconnected => f.write_str("the connection to KeyMate ended"),
            SeatError::Refused(e) => f.write_str(e),
        }
    }
}

impl std::error::Error for SeatError {}

impl SeatClient {
    /// Connects to the current session's KeyMate.
    pub fn connect(timeout: Duration) -> Result<SeatClient, SeatError> {
        Self::connect_to(
            &seat_pipe_name_for_session(pipe::current_session_id()),
            timeout,
        )
    }

    pub fn connect_to(pipe_name: &str, timeout: Duration) -> Result<SeatClient, SeatError> {
        // the server re-creates its listening instance after each accept, so "not found" can be momentary
        let deadline = std::time::Instant::now() + timeout;
        let pipe = loop {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            match pipe::connect(pipe_name, left) {
                Ok(p) => break p,
                Err(ConnectError::Untrusted) => return Err(SeatError::Untrusted),
                Err(_) if left > Duration::from_millis(60) => {
                    std::thread::sleep(Duration::from_millis(50))
                }
                Err(_) => return Err(SeatError::Unavailable),
            }
        };
        Ok(SeatClient {
            pipe,
            next_id: 1,
            info: None,
            reply_timeout: Duration::from_secs(15),
        })
    }

    /// The seat once registered.
    pub fn info(&self) -> Option<&SeatInfo> {
        self.info.as_ref()
    }

    fn call(&mut self, req: SeatRequest, timeout: Duration) -> Result<SeatReply, SeatError> {
        let id = self.next_id;
        self.next_id += 1;
        let bytes = seat_frame_bytes(&req.to_json(id)).map_err(|_| SeatError::Disconnected)?;
        self.pipe
            .write_all(&bytes, Some(Duration::from_secs(10)))
            .map_err(|_| SeatError::Disconnected)?;
        // A reply to an earlier request that timed out may still arrive first: skip it, so replies never shift
        // onto the wrong request.
        let deadline = std::time::Instant::now() + timeout;
        loop {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            if left.is_zero() {
                return Err(SeatError::Disconnected);
            }
            let v = read_seat_frame(&mut self.pipe.reader(Some(left)))
                .map_err(|_| SeatError::Disconnected)?
                .ok_or(SeatError::Disconnected)?;
            match v.get("id").and_then(serde_json::Value::as_u64) {
                Some(got) if got < id => continue,
                _ => return SeatReply::from_json(req.op(), &v).map_err(SeatError::Refused),
            }
        }
    }

    fn done(&mut self, req: SeatRequest) -> Result<(), SeatError> {
        let t = self.reply_timeout;
        self.call(req, t).map(|_| ())
    }

    /// Asks to become a seat; blocks until the person at the PC approves (or `approval_timeout`).
    pub fn register(
        &mut self,
        name: &str,
        kind: SeatKind,
        approval_timeout: Duration,
    ) -> Result<SeatInfo, SeatError> {
        match self.call(
            SeatRequest::Register {
                name: name.to_string(),
                kind,
            },
            approval_timeout,
        )? {
            SeatReply::Registered(i) => {
                self.info = Some(i.clone());
                Ok(i)
            }
            _ => Err(SeatError::Refused("unexpected reply".into())),
        }
    }

    pub fn move_to(&mut self, x: i32, y: i32) -> Result<(), SeatError> {
        self.done(SeatRequest::Move { x, y })
    }
    pub fn button(&mut self, button: SeatButton, down: bool) -> Result<(), SeatError> {
        self.done(SeatRequest::Button { button, down })
    }
    pub fn click(&mut self, button: SeatButton, count: u32) -> Result<(), SeatError> {
        self.done(SeatRequest::Click { button, count })
    }
    pub fn wheel(&mut self, delta: i32, horizontal: bool) -> Result<(), SeatError> {
        self.done(SeatRequest::Wheel { delta, horizontal })
    }
    pub fn key(&mut self, vk: u16, down: bool) -> Result<(), SeatError> {
        self.done(SeatRequest::Key { vk, down })
    }
    pub fn type_text(&mut self, text: &str) -> Result<(), SeatError> {
        self.done(SeatRequest::Type {
            text: text.to_string(),
        })
    }
    pub fn claim(&mut self, hwnd: i64) -> Result<(), SeatError> {
        self.done(SeatRequest::Claim { hwnd })
    }

    pub fn list_windows(&mut self) -> Result<Vec<SeatWindow>, SeatError> {
        let t = self.reply_timeout;
        match self.call(SeatRequest::ListWindows, t)? {
            SeatReply::Windows(w) => Ok(w),
            _ => Err(SeatError::Refused("unexpected reply".into())),
        }
    }

    /// PNG bytes, captured rect, image width and height.
    pub fn screenshot(
        &mut self,
        rect: Option<SeatRect>,
        max_width: Option<u32>,
    ) -> Result<(Vec<u8>, SeatRect, u32, u32), SeatError> {
        let t = self.reply_timeout;
        match self.call(SeatRequest::Screenshot { rect, max_width }, t)? {
            SeatReply::Screenshot {
                png,
                rect,
                width,
                height,
            } => Ok((png, rect, width, height)),
            _ => Err(SeatError::Refused("unexpected reply".into())),
        }
    }

    /// Accessibility-tree request (`args.op` = `snapshot` or `act`); returns the backend's result object.
    pub fn ui(&mut self, args: serde_json::Value) -> Result<serde_json::Value, SeatError> {
        let t = self.reply_timeout;
        match self.call(SeatRequest::Ui { args }, t)? {
            SeatReply::Ui(v) => Ok(v),
            _ => Err(SeatError::Refused("unexpected reply".into())),
        }
    }

    /// Window and app management (`args.op` = `activate`, `minimize`, `restore`, `open_url`, `launch`).
    pub fn window(&mut self, args: serde_json::Value) -> Result<serde_json::Value, SeatError> {
        let t = self.reply_timeout;
        match self.call(SeatRequest::Window { args }, t)? {
            SeatReply::Window(v) => Ok(v),
            _ => Err(SeatError::Refused("unexpected reply".into())),
        }
    }

    pub fn status(&mut self) -> Result<SeatStatus, SeatError> {
        let t = self.reply_timeout;
        match self.call(SeatRequest::Status, t)? {
            SeatReply::Status(s) => Ok(s),
            _ => Err(SeatError::Refused("unexpected reply".into())),
        }
    }

    /// Removes the seat (dropping the client does the same).
    pub fn unregister(mut self) -> Result<(), SeatError> {
        self.done(SeatRequest::Unregister)
    }
}
