use std::borrow::Cow;
use std::fmt;

/// Errors returned by `keymate-core`. Mirrors the C# exception classes the original code used:
/// `InvalidData` ↔ `InvalidDataException`/`JsonException`, `Argument` ↔ `ArgumentException`, `Io` ↔ `IOException`.
#[derive(Debug)]
pub enum Error {
    /// Data (configuration, profile file, message) is malformed or fails validation.
    InvalidData(Cow<'static, str>),
    /// A caller-supplied argument is out of range or refers to something unknown.
    Argument(Cow<'static, str>),
    /// A file-system operation failed.
    Io(std::io::Error),
}

pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    pub(crate) fn invalid(message: impl Into<Cow<'static, str>>) -> Self {
        Error::InvalidData(message.into())
    }
    pub(crate) fn argument(message: impl Into<Cow<'static, str>>) -> Self {
        Error::Argument(message.into())
    }
    /// The human-readable message (no input content is ever included).
    pub fn message(&self) -> String {
        match self {
            Error::InvalidData(m) | Error::Argument(m) => m.to_string(),
            Error::Io(e) => e.to_string(),
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::InvalidData(m) => write!(f, "invalid data: {m}"),
            Error::Argument(m) => write!(f, "invalid argument: {m}"),
            Error::Io(e) => write!(f, "i/o error: {e}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io(e)
    }
}

impl From<serde_json::Error> for Error {
    fn from(e: serde_json::Error) -> Self {
        if e.is_io() {
            Error::Io(std::io::Error::other(e.to_string()))
        } else {
            Error::InvalidData(Cow::Owned(e.to_string()))
        }
    }
}
