#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]
mod database;
mod tracking;
pub use database::{
    Cancellation, Checkpoint, Config, ConnectionRole, Database, Metrics, Migration,
};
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
    ForeignKeyViolation {
        table: String,
        rowid: Option<i64>,
        parent: String,
        constraint: i64,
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
            Self::ForeignKeyViolation {
                table,
                rowid,
                parent,
                constraint,
            } => {
                write!(
                    f,
                    "migration violated foreign key {constraint} from {table} to {parent}"
                )?;
                if let Some(rowid) = rowid {
                    write!(f, " at row {rowid}")?;
                }
                Ok(())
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
