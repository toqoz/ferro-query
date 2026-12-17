use std::{
    any::TypeId,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering::SeqCst},
    },
};
use tempfile::tempdir;
use whit_query_sqlite::{ReactiveDb, Tables};
use whit_sqlite::{Config, Database, Error, Result};

struct Items;
const SCHEMA: &str = "CREATE TABLE items(id INTEGER PRIMARY KEY)";

fn open(file: &std::path::Path) -> Result<ReactiveDb> {
    Ok(ReactiveDb::new(
        Database::open(file, Config::default(), &[SCHEMA])?,
        Tables::default().bind::<Items>("items"),
    ))
}

// A second bus on the same file would miss the first one's commits.
#[test]
fn one_reactive_database_per_file_and_reopen_after_close() -> Result<()> {
    let dir = tempdir().unwrap();
    let file = dir.path().join("account.db");
    let first = open(&file)?;
    assert!(matches!(open(&file), Err(Error::AlreadyOpen(_))));
    first.close()?;

    let second = open(&file)?;
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = calls.clone();
    let _listener = second.bus().listen(&[TypeId::of::<Items>()], move || {
        seen.fetch_add(1, SeqCst);
    });
    second.write(|w| w.execute("INSERT INTO items(id) VALUES (1)", []))?;
    assert_eq!(calls.load(SeqCst), 1);
    assert!(matches!(
        first.write(|w| w.execute("INSERT INTO items(id) VALUES (2)", [])),
        Err(Error::Closed)
    ));
    Ok(())
}
