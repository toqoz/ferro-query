use ferro_query::paging::Request;
use ferro_query_sqlite::{ReactiveDb, Tables, window};
use ferro_sqlite::{
    Config, Database, Error, Result,
    rusqlite::{Connection, params},
};
use std::{
    any::TypeId,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering::SeqCst},
    },
};
use tempfile::tempdir;

uniffi::setup_scaffolding!();

struct Books;
struct Tags;
struct Shelf;
const SQL: &str = "
CREATE TABLE books(id INTEGER PRIMARY KEY, title TEXT UNIQUE);
CREATE TABLE tags(id INTEGER PRIMARY KEY, label TEXT);
CREATE TABLE audit(id INTEGER);
CREATE TRIGGER log AFTER UPDATE OF title ON books BEGIN INSERT INTO audit VALUES(new.id); END;
";
fn open(path: &std::path::Path) -> Result<ReactiveDb> {
    let db = Database::open(
        path,
        Config {
            readers: 2,
            ..Config::default()
        },
        &[SQL],
    )?;
    Ok(ReactiveDb::new(
        db,
        Tables::default()
            .bind::<Books>("books")
            .bind::<Tags>("tags")
            .bind::<Books>("audit"),
    ))
}

#[ferro_query_uniffi::query(Titles,reads=[Books])]
fn titles(db: &ReactiveDb, _filter: String) -> std::result::Result<Vec<String>, String> {
    db.read_checked::<TitlesStore, _>(|r| r.query("SELECT title FROM books", [], |row| row.get(0)))
        .map_err(|e| e.to_string())
}

#[ferro_query_uniffi::query(Labels,reads=[Tags])]
fn labels(_filter: String) -> std::result::Result<Vec<String>, String> {
    Ok(vec![])
}

#[ferro_query_uniffi::query(Overview)]
fn overview(_filter: String) -> std::result::Result<Vec<String>, String> {
    Ok(vec![])
}

#[ferro_query_uniffi::command(writes=[Books],notify=external)]
fn create_book(db: &ReactiveDb, title: String) -> std::result::Result<(), String> {
    db.write_checked::<CreateBookCommand, _>(|tx| {
        tx.execute("INSERT INTO books(title) VALUES (?)", [title])?;
        Ok(())
    })
    .map_err(|e| e.to_string())
}

#[test]
fn generated_declarations_are_checked_and_one_commit_notifies_once() -> Result<()> {
    let dir = tempdir().unwrap();
    let db = Arc::new(open(&dir.path().join("db"))?);
    let store = TitlesStore::new(2, db.clone());
    store.connect(db.bus());
    let observer = store.observe(String::new(), 0, false);
    assert!(store.run_one());
    let count = Arc::new(AtomicUsize::new(0));
    let c = count.clone();
    let _sub = db.bus().listen(&[TypeId::of::<Books>()], move || {
        c.fetch_add(1, SeqCst);
    });
    let create = CreateBookCommand::new(db.bus(), db.clone());
    assert!(matches!(
        create.run_command("Tea".into()),
        CreateBookOutcome::Success
    ));
    assert_eq!(count.load(SeqCst), 1);
    assert!(store.run_one() && !store.run_one());
    assert!(
        matches!(observer.snapshot(None).unwrap().payload,TitlesPayload::Updated{value} if value==["Tea"])
    );
    assert!(matches!(
        create.run_command("Tea".into()),
        CreateBookOutcome::Failed { .. }
    ));
    assert_eq!(count.load(SeqCst), 1);
    assert!(!store.run_one());
    let wrong = db.write_checked::<CreateBookCommand, _>(|w| {
        w.execute("INSERT INTO tags VALUES(1,'red')", [])
    });
    assert!(matches!(
        wrong,
        Err(Error::Undeclared {
            operation: "write",
            ..
        })
    ));
    assert_eq!(
        db.database()
            .read(|r| r.one("SELECT count(*) FROM tags", [], |row| row.get::<_, i64>(0)))?,
        0
    );
    for _ in 0..2 {
        let wrong = db.read_checked::<LabelsStore, _>(|r| {
            r.query("SELECT title FROM books", [], |row| row.get::<_, String>(0))
        });
        assert!(matches!(
            wrong,
            Err(Error::Undeclared {
                operation: "read",
                ..
            })
        ));
    }
    Ok(())
}

#[test]
fn tracked_join_matches_full_reread_after_random_commits_and_rollbacks() -> Result<()> {
    let dir = tempdir().unwrap();
    let path = dir.path().join("test.db");
    let db = Arc::new(open(&path)?);
    let manual = Connection::open(&path)?;
    let sql = "SELECT b.title || ':' || coalesce(t.label,'') FROM books b LEFT JOIN tags t ON b.id=t.id ORDER BY b.id";
    let source = db.clone();
    let store = OverviewStore::with_reader(1, move |_| {
        source
            .observe::<OverviewStore, _>(|r| r.query(sql, [], |row| row.get(0)))
            .map_err(|e| e.to_string())
    });
    store.connect(db.bus());
    let observer = store.observe("".into(), 0, false);
    assert!(store.run_one());
    let mut seed = 991u64;
    for tick in 0..1000 {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        let id = ((seed >> 32) % 40) as i64;
        let op = (seed >> 24) % 9;
        let result = db.database().write(|tx| {
            match op {
                0 | 1 => {
                    tx.execute(
                        "INSERT OR REPLACE INTO books VALUES(?,?)",
                        params![id, format!("title-{tick}")],
                    )?;
                }
                2 => {
                    tx.execute("DELETE FROM books WHERE id=?", [id])?;
                }
                3 => {
                    tx.execute(
                        "INSERT OR REPLACE INTO tags VALUES(?,?)",
                        params![id, format!("label-{tick}")],
                    )?;
                }
                4 => {
                    tx.execute("DELETE FROM tags WHERE id=?", [id])?;
                }
                5 => {
                    tx.execute(
                        "UPDATE books SET title=? WHERE id=?",
                        params![format!("edit-{tick}"), id],
                    )?;
                }
                6 => {
                    tx.execute("DELETE FROM books", [])?;
                    return Err(Error::Invalid("rollback"));
                }
                7 => {
                    let inner = tx.savepoint(|tx| {
                        tx.execute("DELETE FROM tags", [])?;
                        Err::<(), _>(Error::Invalid("rollback"))
                    });
                    assert!(inner.is_err());
                    tx.execute("DELETE FROM books WHERE id=?", [id])?;
                }
                _ => {
                    tx.savepoint(|tx| {
                        tx.execute(
                            "INSERT OR REPLACE INTO tags VALUES(?,?)",
                            params![id, "blue"],
                        )
                    })?;
                }
            }
            Ok(())
        });
        if op != 6 {
            result?;
        } else {
            assert!(result.is_err());
        }
        store.run_one();
        assert!(!store.run_one());
        let expected = manual
            .prepare(sql)?
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<ferro_sqlite::rusqlite::Result<Vec<_>>>()?;
        let frame = observer.snapshot(None).unwrap();
        let OverviewPayload::Updated { value } = frame.payload else {
            panic!("missing result at {tick}")
        };
        assert_eq!(value, expected, "step {tick}, operation {op}");
    }
    Ok(())
}

#[test]
fn racing_registration_cannot_miss_a_commit() -> Result<()> {
    let dir = tempdir().unwrap();
    let db = open(&dir.path().join("db"))?;
    let seen = AtomicUsize::new(0);
    let count = Arc::new(seen);
    let c = count.clone();
    let _sub = db.bus().listen(&[TypeId::of::<Shelf>()], move || {
        c.fetch_add(1, SeqCst);
    });
    db.observe::<Shelf, _>(|r| {
        let old: i64 = r.one("SELECT count(*) FROM books", [], |row| row.get(0))?;
        std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    db.database()
                        .write(|w| w.execute("INSERT INTO books VALUES(1,'x')", []))
                })
                .join()
                .unwrap()
        })?;
        assert_eq!(old, 0);
        assert_eq!(count.load(SeqCst), 1);
        Ok(())
    })?;
    db.database()
        .write(|w| w.execute("INSERT INTO tags VALUES(1,'green')", []))?;
    assert_eq!(count.load(SeqCst), 1);
    db.refresh_all();
    assert_eq!(count.load(SeqCst), 2);
    Ok(())
}

#[test]
fn sqlite_window_is_bounded_and_symmetric() -> Result<()> {
    let dir = tempdir().unwrap();
    let db = open(&dir.path().join("db"))?;
    db.database().write(|w|w.execute("WITH RECURSIVE ids(i) AS (VALUES(0) UNION ALL SELECT i+1 FROM ids WHERE i<9999) INSERT INTO books SELECT i,i FROM ids",[]))?;
    for anchor in [None, Some(1), Some(5000), Some(9999), Some(10010)] {
        let req = Request {
            filter: (),
            anchor,
            limit: 250.try_into().unwrap(),
        };
        let k = anchor.unwrap_or(0);
        let calls = std::cell::Cell::new(0);
        let rows = db.read_checked::<TitlesStore, _>(|r| {
            window(
                r,
                &req,
                ("SELECT id FROM books WHERE id<? ORDER BY id DESC", [k]),
                ("SELECT id FROM books WHERE id>=? ORDER BY id", [k]),
                |row| {
                    calls.set(calls.get() + 1);
                    row.get::<_, i32>(0)
                },
            )
        })?;
        assert!(calls.get() <= 252);
        assert_eq!(rows, req.collect((0..k.min(10000)).rev(), k..10000));
    }
    Ok(())
}

#[test]
fn unmapped_tables_wake_every_listener_once_and_external_writes_need_refresh() -> Result<()> {
    let dir = tempdir().unwrap();
    let file = dir.path().join("db");
    let db = ReactiveDb::new(
        Database::open(&file, Config::default(), &[SQL])?,
        Tables::default().bind::<Books>("books"),
    );
    let count = Arc::new(AtomicUsize::new(0));
    let seen = count.clone();
    let _sub = db
        .bus()
        .listen(&[TypeId::of::<Tags>(), TypeId::of::<Shelf>()], move || {
            seen.fetch_add(1, SeqCst);
        });
    db.database().write(|w| {
        w.execute("INSERT INTO books VALUES (1,'a')", [])?;
        w.execute("UPDATE books SET title='b'", [])?;
        Ok(())
    })?;
    assert_eq!(count.load(SeqCst), 1);
    Connection::open(file)?.execute("INSERT INTO tags VALUES(1,'red')", [])?;
    assert_eq!(count.load(SeqCst), 1);
    db.refresh_all();
    assert_eq!(count.load(SeqCst), 2);
    Ok(())
}

fn by_id(id: &i64) -> i64 {
    *id
}

#[ferro_query_uniffi::infinite_query(BookPages, cursor = by_id, limit = 250, margin = 15)]
fn book_pages(
    db: &ReactiveDb,
    request: Request<String, i64>,
) -> std::result::Result<ferro_query::window::Window<i64>, String> {
    let key = request.anchor.unwrap_or(i64::MIN);
    db.observe::<BookPagesStore, _>(|session| {
        window(
            session,
            &request,
            (
                "SELECT id FROM books WHERE id < ?1 AND instr(title, ?2)=1 ORDER BY id DESC",
                params![key, request.filter],
            ),
            (
                "SELECT id FROM books WHERE id >= ?1 AND instr(title, ?2)=1 ORDER BY id",
                params![key, request.filter],
            ),
            |r| r.get(0),
        )
    })
    .map_err(|e| e.to_string())
}

#[test]
fn generated_pager_reuses_an_unchanged_range_and_rebases_after_deletion() -> Result<()> {
    let dir = tempdir().unwrap();
    let db = Arc::new(open(&dir.path().join("test.db"))?);
    db.database().write(|w| {
        w.execute(
            "WITH RECURSIVE ids(i) AS (VALUES(0) UNION ALL SELECT i+1 FROM ids WHERE i<9999)
         INSERT INTO books SELECT i, printf('Book %d',i) FROM ids",
            [],
        )
    })?;
    let store = BookPagesStore::new(0, db.clone());
    store.connect(db.bus());
    let view = store.observe_at("Book".into(), Some(5000));
    assert!(store.run_one());
    let initial = view.snapshot(None).unwrap();
    let rev = initial.revision.unwrap();
    let row = initial.updated.unwrap().items[100];
    assert!(!view.visible(rev, 100, 112));
    db.database().write(|w| {
        for n in 1..=10 {
            w.execute(
                "INSERT INTO books VALUES(?,?)",
                params![-n, format!("Book -{n}")],
            )?;
        }
        Ok(())
    })?;
    assert!(store.run_one() && !store.run_one());
    assert!(view.snapshot(Some(rev)).unwrap().updated.is_none());
    db.database()
        .write(|w| w.execute("DELETE FROM books WHERE id=?", [row]))?;
    assert!(store.run_one());
    let next = view.snapshot(Some(rev)).unwrap().updated.unwrap();
    assert_eq!(next.items[next.anchor_index.unwrap() as usize], row + 1);
    Ok(())
}
