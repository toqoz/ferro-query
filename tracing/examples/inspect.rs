//! Run with --detailed to compare transaction and statement timings.
use whit_sqlite::{Config, Database};

uniffi::setup_scaffolding!();

#[derive(Clone, uniffi::Enum)]
pub enum Failure {
    Read,
}

#[derive(uniffi::Object)]
pub struct Library(Database);

#[whit_query_uniffi::query(Search)]
fn search(library: &Library, prefix: String) -> Result<Vec<String>, Failure> {
    library
        .0
        .read(|s| {
            s.query(
                "SELECT title FROM notes WHERE title LIKE ?1",
                [format!("{prefix}%")],
                |row| row.get(0),
            )
        })
        .map_err(|_| Failure::Read)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    if std::env::args().any(|arg| arg == "--detailed") {
        tracing::subscriber::set_global_default(whit_tracing::detailed_subscriber(
            std::io::stderr,
        ))?;
    } else {
        whit_tracing::init()?;
    }
    let dir = tempfile::tempdir()?;
    let db = Database::open(
        dir.path().join("demo"),
        Config::default(),
        &["CREATE TABLE notes(title TEXT); INSERT INTO notes VALUES ('Rust'), ('Ruby');"],
    )?;
    let store = SearchStore::new(2, std::sync::Arc::new(Library(db)));
    for prefix in ["Ru", "Swift"] {
        let _observer = store.observe(prefix.into(), 0, false);
        assert!(store.run_one());
    }
    Ok(())
}
