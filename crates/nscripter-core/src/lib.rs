//! Shared error/result shim for the nscripter-rs engine crates.
//!
//! Kept deliberately tiny — the architectural contract is that the crate
//! layering (formats <- vm <- runtime <- ffi) is the dependency discipline,
//! not a heavy shared runtime.

use thiserror::Error;

#[derive(Debug, Error)]
pub enum NscripterError {
    #[error("parse error: {0}")]
    Parse(String),

    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    #[error("format error: {0}")]
    Format(String),

    #[error("engine error: {0}")]
    Engine(String),
}

pub type Result<T> = std::result::Result<T, NscripterError>;

impl NscripterError {
    pub fn parse(msg: impl Into<String>) -> Self {
        NscripterError::Parse(msg.into())
    }

    pub fn format(msg: impl Into<String>) -> Self {
        NscripterError::Format(msg.into())
    }

    pub fn engine(msg: impl Into<String>) -> Self {
        NscripterError::Engine(msg.into())
    }
}
