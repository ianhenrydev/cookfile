//! Domain logic shared by the MCP tools, web pages, and CLI.

pub mod aggregate;
pub mod cooklang;
pub mod dates;
pub mod history;
pub mod household;
pub mod ingredients;
pub mod plan;
pub mod recipes;
pub mod rules;
pub mod scaling;
pub mod slug;

/// Errors from core operations.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The caller can fix this; the message says how. MCP tools return these as
    /// `isError: true` results rather than protocol errors.
    #[error("{0}")]
    Fixable(String),
    /// A server fault.
    #[error(transparent)]
    Internal(#[from] anyhow::Error),
}

impl From<sqlx::Error> for Error {
    fn from(error: sqlx::Error) -> Self {
        Error::Internal(error.into())
    }
}

pub type Result<T, E = Error> = std::result::Result<T, E>;
