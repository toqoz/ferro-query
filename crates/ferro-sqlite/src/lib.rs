//! File-backed SQLite snapshots and conservative, commit-scoped table tracking.
#![forbid(unsafe_code)]
mod database;
mod tracking;
pub use database::{Cancellation, Checkpoint, Config, Database, Metrics};
pub use rusqlite;
pub use tracking::{Access, Session};

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug)]
pub enum Error {
    Sqlite(rusqlite::Error),
    Invalid(&'static str),
    Undeclared {
        operation: &'static str,
        table: String,
    },
    Cancelled,
}
impl From<rusqlite::Error> for Error {
    fn from(value: rusqlite::Error) -> Self {
        Self::Sqlite(value)
    }
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Sqlite(e) => e.fmt(f),
            Self::Invalid(msg) => f.write_str(msg),
            Self::Undeclared { operation, table } => {
                write!(f, "undeclared {operation} on table {table}")
            }
            Self::Cancelled => f.write_str("read cancelled"),
        }
    }
}
impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        if let Self::Sqlite(e) = self {
            Some(e)
        } else {
            None
        }
    }
}
