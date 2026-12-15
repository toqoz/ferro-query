//! A complete store and command backed by the same SQLite file.
use ferro_query_sqlite::{ReactiveDb, Tables};
use ferro_query_uniffi::{command, query};
use ferro_sqlite::{Config, Database};
use std::sync::Arc;

uniffi::setup_scaffolding!();

#[query(BookTitles)]
fn titles(db: &ReactiveDb, prefix: String) -> Result<Vec<String>, String> {
    db.observe::<BookTitlesStore, _>(|r| {
        r.query(
            "SELECT title FROM books WHERE instr(title, ?1) = 1 ORDER BY title LIMIT 50",
            [prefix],
            |row| row.get(0),
        )
    })
    .map_err(|e| e.to_string())
}

#[command(notify = external)]
fn add_book(db: &ReactiveDb, title: String) -> Result<(), String> {
    db.database()
        .write(|tx| {
            tx.execute("INSERT INTO books(title) VALUES (?)", [title])?;
            Ok(())
        })
        .map_err(|e| e.to_string())
}

fn main() -> ferro_sqlite::Result<()> {
    let dir = tempfile::tempdir().unwrap();
    let file = Database::open(
        dir.path().join("library.db"),
        Config::default(),
        &["CREATE TABLE books(id INTEGER PRIMARY KEY, title TEXT NOT NULL UNIQUE)"],
    )?;
    let db = Arc::new(ReactiveDb::new(file, Tables::default()));
    let store = BookTitlesStore::new(4, db.clone());
    store.connect(db.bus());
    let add = AddBookCommand::new(db.bus(), db.clone());

    // A native app uses its generated driver. This example drives it synchronously.
    let view = store.observe("Rust".into(), 0, true);
    assert!(store.run_one());
    let initial = view.snapshot(None).unwrap();
    assert!(matches!(initial.payload,BookTitlesPayload::Updated{value} if value.is_empty()));
    assert!(matches!(
        add.run_command("Rust in Action".into()),
        AddBookOutcome::Success
    ));
    assert!(store.run_one() && !store.run_one());
    let BookTitlesPayload::Updated { value } = view.snapshot(initial.revision).unwrap().payload
    else {
        panic!("expected the new book");
    };
    assert_eq!(value, ["Rust in Action"]);
    println!("{value:?}");
    Ok(())
}
