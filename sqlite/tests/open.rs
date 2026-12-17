use std::{
    sync::{Arc, Barrier},
    thread,
};
use tempfile::tempdir;
use whit_sqlite::{Config, Database, Error, Result};

const SCHEMA: &str = "CREATE TABLE items(id INTEGER PRIMARY KEY)";

#[test]
fn a_second_open_of_the_same_file_fails() -> Result<()> {
    let dir = tempdir().unwrap();
    let file = dir.path().join("db");
    let _db = Database::open(&file, Config::default(), &[SCHEMA])?;
    let again = Database::open(&file, Config::default(), &[SCHEMA]);
    assert!(matches!(again, Err(Error::AlreadyOpen(_))));
    // Another spelling of the same path is the same file.
    let other = dir.path().join(".").join("db");
    assert!(matches!(
        Database::open(other, Config::default(), &[]),
        Err(Error::AlreadyOpen(_))
    ));
    #[cfg(unix)]
    {
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&file, &link).unwrap();
        assert!(matches!(
            Database::open(link, Config::default(), &[]),
            Err(Error::AlreadyOpen(_))
        ));
    }
    Ok(())
}

#[test]
fn close_allows_reopening_and_rejects_later_use() -> Result<()> {
    let dir = tempdir().unwrap();
    let file = dir.path().join("db");
    let db = Database::open(&file, Config::default(), &[SCHEMA])?;
    db.write(|w| w.execute("INSERT INTO items(id) VALUES (1)", []))?;
    db.close()?;
    db.close()?;
    assert!(matches!(
        db.write(|w| w.execute("INSERT INTO items(id) VALUES (2)", [])),
        Err(Error::Closed)
    ));
    assert!(matches!(
        db.read(|r| r.one("SELECT 1", [], |_| Ok(()))),
        Err(Error::Closed)
    ));
    assert!(matches!(db.checkpoint(), Err(Error::Closed)));

    let reopened = Database::open(&file, Config::default(), &[SCHEMA])?;
    let count: i64 =
        reopened.read(|r| r.one("SELECT COUNT(*) FROM items", [], |row| row.get(0)))?;
    assert_eq!(count, 1);
    drop(db);
    // Dropping the closed instance must not release the new registration.
    assert!(matches!(
        Database::open(&file, Config::default(), &[]),
        Err(Error::AlreadyOpen(_))
    ));
    Ok(())
}

#[test]
fn drop_and_failed_open_release_the_file() -> Result<()> {
    let dir = tempdir().unwrap();
    let file = dir.path().join("db");
    drop(Database::open(&file, Config::default(), &[SCHEMA])?);
    assert!(Database::open(&file, Config::default(), &[SCHEMA, "COMMIT;"]).is_err());
    Database::open(&file, Config::default(), &[SCHEMA])?;
    Ok(())
}

#[test]
fn different_files_open_independently() -> Result<()> {
    let dir = tempdir().unwrap();
    let a = Database::open(dir.path().join("a"), Config::default(), &[SCHEMA])?;
    let b = Database::open(dir.path().join("b"), Config::default(), &[SCHEMA])?;
    a.write(|w| w.execute("INSERT INTO items(id) VALUES (1)", []))?;
    let count: i64 = b.read(|r| r.one("SELECT COUNT(*) FROM items", [], |row| row.get(0)))?;
    assert_eq!(count, 0);
    Ok(())
}

#[test]
fn close_waits_for_a_read_on_another_thread_and_rejects_nesting() -> Result<()> {
    let dir = tempdir().unwrap();
    let file = dir.path().join("db");
    let db = Arc::new(Database::open(&file, Config::default(), &[SCHEMA])?);
    let started = Arc::new(Barrier::new(2));
    let release = Arc::new(Barrier::new(2));
    let reader = {
        let (db, started, release) = (db.clone(), started.clone(), release.clone());
        thread::spawn(move || {
            db.read(|r| {
                started.wait();
                release.wait();
                r.one("SELECT COUNT(*) FROM items", [], |row| row.get::<_, i64>(0))
            })
        })
    };
    started.wait();
    let closer = {
        let db = db.clone();
        thread::spawn(move || db.close())
    };
    release.wait();
    assert_eq!(reader.join().unwrap()?, 0);
    closer.join().unwrap()?;
    Database::open(&file, Config::default(), &[])?;

    let file = dir.path().join("nested");
    let db = Database::open(&file, Config::default(), &[SCHEMA])?;
    assert!(matches!(db.read(|_| db.close()), Err(Error::Invalid(_))));
    db.close()
}
