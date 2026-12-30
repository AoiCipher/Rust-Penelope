//! Typed error definitions shared by the library and CLI.

use std::fmt;

/// Crate-wide error type.
#[derive(Debug)]
pub enum Error {
    /// Standard I/O failure.
    Io(std::io::Error),
    /// Invalid command line arguments.
    Args(String),
    /// Invalid configuration or rc file contents.
    Config(String),
    /// Network operation failure.
    Net(String),
    /// Session operation failure.
    Session(String),
    /// Wire protocol failure.
    Protocol(String),
    /// HTTP client or server failure.
    Http(String),
    /// MCP server failure.
    Mcp(String),
    /// File transfer failure.
    Transfer(String),
    /// Module execution failure.
    Module(String),
    /// Feature not supported on this platform or configuration.
    Unsupported(String),
    /// Generic failure with message.
    Other(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(e) => write!(f, "{}", e),
            Error::Args(s) => write!(f, "{}", s),
            Error::Config(s) => write!(f, "{}", s),
            Error::Net(s) => write!(f, "{}", s),
            Error::Session(s) => write!(f, "{}", s),
            Error::Protocol(s) => write!(f, "{}", s),
            Error::Http(s) => write!(f, "{}", s),
            Error::Mcp(s) => write!(f, "{}", s),
            Error::Transfer(s) => write!(f, "{}", s),
            Error::Module(s) => write!(f, "{}", s),
            Error::Unsupported(s) => write!(f, "{}", s),
            Error::Other(s) => write!(f, "{}", s),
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

/// Result alias used across the crate.
pub type Result<T> = std::result::Result<T, Error>;
