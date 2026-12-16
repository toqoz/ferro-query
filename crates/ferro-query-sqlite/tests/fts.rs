use ferro_query::changes::{Reads, Writes};
use ferro_query_sqlite::{ReactiveDb, Tables};
use ferro_sqlite::{Config, Database, Error, Result};
use std::{
    any::TypeId,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering::SeqCst},
    },
};
use tempfile::tempdir;

struct Search;
impl Reads for Search {
    fn reads() -> Vec<TypeId> {
        vec![TypeId::of::<Self>()]
    }
}
impl Writes for Search {
    fn writes() -> Vec<TypeId> {
        Self::reads()
    }
}
struct Other;

#[test]
fn checked_fts5_uses_only_the_virtual_table_on_cold_and_cached_statements() -> Result<()> {
    let dir = tempdir().unwrap();
    let file = dir.path().join("books.db");
    let schema = "CREATE VIRTUAL TABLE Book_Search USING fts5(body);
                  CREATE TABLE Book_Search_Notes(id INTEGER PRIMARY KEY);";
    for round in 0..2 {
        let db = ReactiveDb::new(
            Database::open(&file, Config::default(), &[schema])?,
            Tables::default()
                .bind::<Search>("book_search")
                .bind::<Other>("book_search_notes"),
        );
        let other = Arc::new(AtomicUsize::new(0));
        let calls = other.clone();
        let _listener = db.bus().listen(&[TypeId::of::<Other>()], move || {
            calls.fetch_add(1, SeqCst);
        });
        let search = Arc::new(AtomicUsize::new(0));
        let calls = search.clone();
        let _search = db.bus().listen(&Search::reads(), move || {
            calls.fetch_add(1, SeqCst);
        });

        for i in 1..=4 {
            db.write_checked::<Search, _>(|tx| {
                tx.execute("INSERT INTO Book_Search(body) VALUES (?)", ["novel"])?;
                Ok(())
            })?;
            let hits: Vec<String> = db.read_checked::<Search, _>(|tx| {
                tx.query(
                    "SELECT body FROM Book_Search WHERE Book_Search MATCH ?",
                    ["novel"],
                    |r| r.get(0),
                )
            })?;
            assert_eq!(hits, vec!["novel"; round * 4 + i]);
            assert_eq!(search.load(SeqCst), i);
            assert_eq!(other.load(SeqCst), 0);
        }

        // Ordinary tables can share a name prefix with an FTS index.
        let result = db.write_checked::<Search, _>(|tx| {
            tx.execute("INSERT INTO Book_Search_Notes DEFAULT VALUES", [])
        });
        assert!(
            matches!(result, Err(Error::Undeclared {table, ..}) if table == "book_search_notes")
        );
    }
    Ok(())
}
