use ferro_sqlite::{Access, Cancellation, Config, Database, Error, Result};
use std::sync::{Arc, Mutex};
use tempfile::tempdir;

const SCHEMA: &str = "
CREATE TABLE docs(id INTEGER PRIMARY KEY, title TEXT UNIQUE);
CREATE TABLE tags(name TEXT PRIMARY KEY) WITHOUT ROWID;
CREATE TABLE audit(id INTEGER);
CREATE TRIGGER log AFTER INSERT ON docs BEGIN INSERT INTO audit VALUES(new.id);END;
CREATE TABLE child(parent INTEGER REFERENCES docs ON DELETE CASCADE DEFERRABLE INITIALLY DEFERRED);
CREATE VIEW titles AS SELECT title FROM docs;
";
fn collect(path: &std::path::Path, log: Arc<Mutex<Vec<Access>>>) -> Database {
    Database::open(
        path,
        Config {
            readers: 1,
            statement_capacity: 3,
            ..Config::default()
        },
        &[SCHEMA],
    )
    .unwrap()
    .on_commit(move |batch| log.lock().unwrap().push(batch.clone()))
}
#[test]
fn triggers_cache_rollback_and_commit_failure() -> Result<()> {
    let dir = tempdir().unwrap();
    let log = Arc::new(Mutex::new(Vec::new()));
    let db = collect(&dir.path().join("test.db"), log.clone());
    for id in 1..=10 {
        db.write(|tx| {
            tx.execute(
                "INSERT INTO docs VALUES(?,?)",
                ferro_sqlite::rusqlite::params![id, id.to_string()],
            )?;
            let rolled = tx.savepoint(|tx| {
                tx.execute("INSERT INTO tags VALUES('lost')", [])?;
                Err::<(), _>(Error::Invalid("undo"))
            });
            assert!(rolled.is_err());
            Ok(())
        })?;
        db.read(|r| {
            let count: i32 = r.one("SELECT count(*) FROM titles", [], |row| row.get(0))?;
            assert_eq!(count, id);
            assert!(r.access().reads.contains("docs"));
            Ok(())
        })?;
    }
    assert!(
        db.write(|tx| tx.execute("INSERT INTO child VALUES(999)", []))
            .is_err()
    );
    assert!(
        db.write(|tx| {
            tx.execute("DELETE FROM docs", [])?;
            Err::<(), _>(Error::Invalid("cancel"))
        })
        .is_err()
    );
    assert!(db.write(|tx| tx.execute("COMMIT", [])).is_err());
    db.write(|tx| tx.execute("DELETE FROM docs WHERE id=999", []))?;
    let log = log.lock().unwrap();
    assert_eq!(log.len(), 10);
    for access in log.iter() {
        assert_eq!(
            access.writes.iter().map(String::as_str).collect::<Vec<_>>(),
            ["audit", "docs"]
        );
    }
    Ok(())
}

#[test]
fn without_rowid_replace_cascade_and_truncate() -> Result<()> {
    let dir = tempdir().unwrap();
    let log = Arc::new(Mutex::new(Vec::new()));
    let db = collect(&dir.path().join("test.db"), log.clone());
    for sql in [
        "INSERT INTO tags VALUES('x')",
        "INSERT INTO docs VALUES(1,'a')",
        "INSERT INTO child VALUES(1)",
        "INSERT OR REPLACE INTO docs VALUES(2,'a')",
        "DELETE FROM tags",
        "DELETE FROM audit",
    ] {
        db.write(|tx| tx.execute(sql, []))?;
    }
    let log = log.lock().unwrap();
    assert_eq!(log.len(), 6);
    assert!(log[0].writes.contains("tags"));
    assert!(log[3].writes.contains("docs") && log[3].writes.contains("child"));
    assert!(log[4].writes.contains("tags"));
    assert!(log[5].writes.contains("audit"));
    Ok(())
}

#[test]
fn readers_share_a_snapshot_across_a_concurrent_commit() -> Result<()> {
    let dir = tempdir().unwrap();
    let db = Database::open(dir.path().join("db"), Config::default(), &[SCHEMA])?;
    let count = |r: &ferro_sqlite::Session<'_>| {
        r.one("SELECT count(*) FROM docs", [], |row| row.get::<_, i64>(0))
    };
    db.read(|r| {
        assert_eq!(count(r)?, 0);
        std::thread::scope(|s| {
            s.spawn(|| db.write(|w| w.execute("INSERT INTO docs VALUES(1,'a')", [])))
                .join()
                .unwrap()
        })?;
        assert_eq!(count(r)?, 0);
        assert!(db.read(count).is_err());
        Ok(())
    })?;
    assert_eq!(db.read(count)?, 1);
    assert!(!db.checkpoint()?.busy);
    assert!(db.read(|r| r.execute("DELETE FROM docs", [])).is_err());
    Ok(())
}

#[test]
fn cancellation_and_unwinding_do_not_poison_future_calls() -> Result<()> {
    let dir = tempdir().unwrap();
    let log = Arc::new(Mutex::new(Vec::new()));
    let db = collect(&dir.path().join("test.db"), log.clone());
    let stop = Cancellation::default();
    let interrupted=db.read_cancellable(&stop,|r|{
        stop.cancel();
        r.one("WITH RECURSIVE x(i) AS (VALUES(0) UNION ALL SELECT i+1 FROM x WHERE i<100000) SELECT sum(i) FROM x",[],|r|r.get::<_,i64>(0))
    });
    assert!(matches!(interrupted, Err(Error::Cancelled)));
    assert_eq!(
        db.read(|r| r.one("SELECT 42", [], |r| r.get::<_, i32>(0)))?,
        42
    );
    let insert = "INSERT INTO tags VALUES('x') RETURNING name";
    let failed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = db.write(|w| w.one::<()>(insert, [], |_| panic!("mapper")));
    }));
    assert!(failed.is_err());
    db.write(|w| w.one(insert, [], |row| row.get::<_, String>(0)))?;
    assert_eq!(log.lock().unwrap().len(), 1);
    Ok(())
}

#[test]
fn migrations_are_atomic_and_reject_transaction_control() -> Result<()> {
    let dir = tempdir().unwrap();
    let path = dir.path().join("db");
    for bad in ["COMMIT;", "INSERT INTO missing VALUES (1)"] {
        assert!(Database::open(&path, Config::default(), &[SCHEMA, bad]).is_err());
    }
    for _ in 0..2 {
        Database::open(&path, Config::default(), &[SCHEMA])?;
    }
    Ok(())
}

#[test]
fn fts_and_join_dependencies() -> Result<()> {
    let dir = tempdir().unwrap();
    let db = Database::open(
        dir.path().join("db"),
        Config::default(),
        &[SCHEMA, "CREATE VIRTUAL TABLE search USING fts5(body);"],
    )?;
    db.write(|tx| {
        tx.execute("INSERT INTO docs VALUES(1,'a')", [])?;
        tx.execute("INSERT INTO search(rowid,body) VALUES(1,'hello')", [])?;
        assert!(tx.access().writes.contains("search"));
        Ok(())
    })?;
    db.read(|r| {
        let title: String = r.one(
            "SELECT title FROM docs JOIN search ON search.rowid=docs.id WHERE search MATCH 'hello'",
            [],
            |row| row.get(0),
        )?;
        assert_eq!(title, "a");
        assert!(r.access().reads.contains("search") && r.access().reads.contains("docs"));
        Ok(())
    })
}

#[test]
fn eviction_nested_savepoints_and_suppressed_errors() -> Result<()> {
    let dir = tempdir().unwrap();
    let log = Arc::new(Mutex::new(Vec::new()));
    let db = collect(&dir.path().join("test.db"), log.clone());
    for n in 0..30 {
        db.read(|r| {
            let sql = format!(
                "SELECT count(*) FROM {} WHERE 1 /* {} */",
                if n % 2 == 0 { "docs" } else { "tags" },
                n % 7
            );
            r.one(&sql, [], |row| row.get::<_, i64>(0))?;
            r.access()
                .verify(&[if n % 2 == 0 { "docs" } else { "tags" }], &[])
        })?;
    }
    db.write(|w| {
        w.savepoint(|outer| {
            outer.execute("INSERT INTO tags VALUES('a')", [])?;
            let failed = outer.savepoint(|inner| {
                inner.execute("INSERT INTO docs VALUES(1,'red')", [])?;
                Err::<(), _>(Error::Invalid("rollback"))
            });
            assert!(failed.is_err());
            Ok(())
        })
    })?;
    assert!(
        db.write(|w| {
            w.execute("INSERT INTO tags VALUES('b')", [])?;
            assert!(
                w.execute("INSERT OR ROLLBACK INTO tags VALUES('a')", [])
                    .is_err()
            );
            assert!(w.execute("INSERT INTO tags VALUES('leak')", []).is_err());
            Ok(())
        })
        .is_err()
    );
    assert_eq!(
        db.read(|r| r.query("SELECT name FROM tags", [], |row| row.get::<_, String>(0)))?,
        ["a"]
    );
    let batches = log.lock().unwrap();
    assert_eq!(batches.len(), 1);
    assert_eq!(batches[0].writes.iter().collect::<Vec<_>>(), ["tags"]);
    Ok(())
}
