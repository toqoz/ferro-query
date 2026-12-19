use std::sync::{
    Arc, Mutex, OnceLock,
    atomic::{AtomicUsize, Ordering},
};
use tempfile::tempdir;
use whit_sqlite::{Config, Database, Error, Result};

struct Scheduled;
struct Other;

fn open(path: &std::path::Path, log: Arc<Mutex<Vec<&'static str>>>) -> Database {
    let first = log.clone();
    let second = log.clone();
    let commits = log.clone();
    Database::open(
        path,
        Config {
            readers: 1,
            ..Config::default()
        },
        &["CREATE TABLE items(id INTEGER PRIMARY KEY);
           CREATE TABLE child(item INTEGER REFERENCES items DEFERRABLE INITIALLY DEFERRED);"],
    )
    .unwrap()
    .on_commit(move |_| commits.lock().unwrap().push("commit"))
    .on_signal::<Scheduled>(move || first.lock().unwrap().push("scheduled"))
    .on_signal::<Other>(move || second.lock().unwrap().push("other"))
}

#[test]
fn one_call_per_type_after_commit() -> Result<()> {
    let dir = tempdir().unwrap();
    let log = Arc::new(Mutex::new(Vec::new()));
    let db = open(&dir.path().join("test.db"), log.clone());
    db.write(|tx| {
        for id in 0..100 {
            tx.execute("INSERT INTO items VALUES(?1)", [id])?;
            tx.signal::<Scheduled>();
        }
        tx.signal::<Other>();
        Ok(())
    })?;
    assert_eq!(*log.lock().unwrap(), ["commit", "scheduled", "other"]);
    log.lock().unwrap().clear();

    // The request is explicit, so it does not depend on changed rows.
    db.write(|tx| {
        tx.signal::<Other>();
        Ok(())
    })?;
    assert_eq!(*log.lock().unwrap(), ["other"]);
    Ok(())
}

#[test]
fn rollbacks_discard_signals() -> Result<()> {
    let dir = tempdir().unwrap();
    let log = Arc::new(Mutex::new(Vec::new()));
    let db = open(&dir.path().join("test.db"), log.clone());
    let failed = db.write(|tx| {
        tx.execute("INSERT INTO items VALUES(1)", [])?;
        tx.signal::<Scheduled>();
        Err::<(), _>(Error::Invalid("cancel"))
    });
    assert!(failed.is_err());
    // The deferred constraint passes every statement and fails COMMIT itself.
    let mut closure_finished = false;
    assert!(
        db.write(|tx| {
            tx.execute("INSERT INTO child VALUES(404)", [])?;
            tx.signal::<Scheduled>();
            closure_finished = true;
            Ok(())
        })
        .is_err()
    );
    assert!(closure_finished);
    db.read(|tx| {
        tx.signal::<Scheduled>();
        Ok(())
    })?;
    assert!(log.lock().unwrap().is_empty());

    db.write(|tx| {
        let rolled = tx.savepoint(|tx| {
            tx.execute("INSERT INTO items VALUES(2)", [])?;
            tx.signal::<Scheduled>();
            Err::<(), _>(Error::Invalid("undo"))
        });
        assert!(rolled.is_err());
        tx.savepoint(|tx| {
            tx.savepoint(|tx| {
                tx.signal::<Other>();
                Ok(())
            })?;
            let inner = tx.savepoint(|tx| {
                tx.signal::<Scheduled>();
                Err::<(), _>(Error::Invalid("undo"))
            });
            assert!(inner.is_err());
            Ok(())
        })
    })?;
    assert_eq!(*log.lock().unwrap(), ["other"]);
    Ok(())
}

#[test]
fn handlers_run_after_the_writer_is_released() -> Result<()> {
    let dir = tempdir().unwrap();
    let shared: Arc<OnceLock<Arc<Database>>> = Arc::default();
    let calls = Arc::new(AtomicUsize::new(0));
    let (handle, count) = (shared.clone(), calls.clone());
    let db = Arc::new(
        Database::open(
            dir.path().join("test.db"),
            Config::default(),
            &["CREATE TABLE items(id INTEGER PRIMARY KEY)"],
        )?
        .on_signal::<Scheduled>(move || {
            count.fetch_add(1, Ordering::SeqCst);
            // Re-entering the writer from a handler must not deadlock.
            let db = handle.get().unwrap();
            db.write(|tx| tx.execute("INSERT INTO items DEFAULT VALUES", []))
                .unwrap();
        }),
    );
    let _ = shared.set(db.clone());
    db.write(|tx| {
        tx.signal::<Scheduled>();
        Ok(())
    })?;
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let rows: i64 = db.read(|tx| tx.one("SELECT count(*) FROM items", [], |r| r.get(0)))?;
    assert_eq!(rows, 1);
    db.close()
}
