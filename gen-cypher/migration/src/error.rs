use thiserror::Error;

/// Errors returned by the native Gen Cypher implementation.
#[derive(Debug, Error)]
pub enum Error {
    #[error("Authentication failed")]
    Authentication,

    #[error("invalid argument: {0}")]
    InvalidArgument(&'static str),

    #[error("limit exceeded: {0}")]
    Limit(&'static str),

    #[error("invalid format: {0}")]
    InvalidFormat(&'static str),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("cryptographic operation failed: {0}")]
    Crypto(&'static str),
}

pub type Result<T> = std::result::Result<T, Error>;
