#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]
mod database;
#[cfg(feature = "tracing")]
mod diagnostics;
mod tracking;
pub use database::{
    Cancellation, Checkpoint, Config, ConnectionRole, Database, Metrics, Migration,
};
pub use rusqlite;
pub use tracking::{Access, Session};

pub type Result<T> = std::result::Result<T, Error>;

/// One failed constraint at the end of a migration batch.
#[derive(Debug, PartialEq, Eq)]
pub struct ForeignKeyViolation {
    /// Child table containing the reference.
    pub table: String,
    pub parent: String,
    /// Constraint index in the child table's `PRAGMA foreign_key_list`.
    pub constraint: i64,
    /// Number of child rows that violate this constraint.
    pub count: u64,
    /// One example child row, or `None` for a WITHOUT ROWID table.
    pub rowid: Option<i64>,
}

#[derive(Debug)]
pub enum Error {
    Sqlite(rusqlite::Error),
    Invalid(&'static str),
    Undeclared {
        operation: &'static str,
        table: String,
    },
    /// A single step failed while applying its one-based version.
    MigrationFailed {
        version: usize,
        source: Box<Error>,
    },
    /// The final check includes pre-existing violations. No individual step
    /// is assumed to have caused them. The batch from `from` to `to` rolls back.
    ForeignKeyViolations {
        from: usize,
        to: usize,
        violations: Vec<ForeignKeyViolation>,
    },
    Cancelled,
    /// This process already holds an open [`Database`] for the canonical
    /// path. Share that instance, or close it before opening again.
    AlreadyOpen(std::path::PathBuf),
    /// The database was closed with [`Database::close`].
    Closed,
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
            Self::MigrationFailed { version, source } => {
                write!(f, "migration to version {version} failed ({source})")
            }
            Self::ForeignKeyViolations {
                from,
                to,
                violations,
            } => {
                write!(
                    f,
                    "foreign key check failed after migrations from version {from} to {to}"
                )?;
                for v in violations {
                    write!(
                        f,
                        "\n  {} -> {} (constraint {}, count {}",
                        v.table, v.parent, v.constraint, v.count
                    )?;
                    if let Some(rowid) = v.rowid {
                        write!(f, ", example rowid {rowid}")?;
                    }
                    write!(f, ")")?;
                }
                Ok(())
            }
            Self::Cancelled => f.write_str("read cancelled"),
            Self::AlreadyOpen(path) => write!(
                f,
                "{} is already open in this process; share or close that database",
                path.display()
            ),
            Self::Closed => f.write_str("database is closed"),
        }
    }
}
impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Sqlite(e) => Some(e),
            Self::MigrationFailed { source, .. } => Some(source.as_ref()),
            _ => None,
        }
    }
}
