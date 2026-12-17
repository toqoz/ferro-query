//! Upgrade a populated database with the same steps used by a new install.
mod migrations;

use migrations::STEPS;
use whit_sqlite::{Config, Database, Result};

fn main() -> Result<()> {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("library.db");
    let open = |steps| Database::open_with(&file, Config::default(), steps, |_, _| Ok(()));
    let old = open(&STEPS[..1])?;
    old.write(|tx| tx.execute("INSERT INTO books(title) VALUES (?)", ["  Dune "]))?;
    drop(old);

    let current = open(STEPS)?;
    let key: String = current.read(|r| r.one("SELECT sort_key FROM books", [], |r| r.get(0)))?;
    assert_eq!(key, "dune");
    Ok(())
}
