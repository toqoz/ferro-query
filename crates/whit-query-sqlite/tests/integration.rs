use std::{
    any::TypeId,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering::SeqCst},
    },
};
use tempfile::tempdir;
use whit_query::paging::Request;
use whit_query_sqlite::{ReactiveDb, Tables, window};
use whit_sqlite::{
    Config, Database, Error, Result,
    rusqlite::{Connection, params},
};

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

#[whit_query_uniffi::query(Titles,reads=[Books])]
fn titles(db: &ReactiveDb, _filter: String) -> std::result::Result<Vec<String>, String> {
    db.read_checked::<TitlesStore, _>(|r| r.query("SELECT title FROM books", [], |row| row.get(0)))
        .map_err(|e| e.to_string())
}

#[whit_query_uniffi::query(Labels,reads=[Tags])]
fn labels(_filter: String) -> std::result::Result<Vec<String>, String> {
    Ok(vec![])
}

#[whit_query_uniffi::query(Overview)]
fn overview(_filter: String) -> std::result::Result<Vec<String>, String> {
    Ok(vec![])
}

#[whit_query_uniffi::command(writes=[Books],notify=external)]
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
            .collect::<whit_sqlite::rusqlite::Result<Vec<_>>>()?;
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
        assert_eq!(count.load(SeqCst), 0);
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

#[whit_query_uniffi::infinite_query(BookPages, cursor = by_id, limit = 250, margin = 15)]
fn book_pages(
    db: &ReactiveDb,
    request: Request<String, i64>,
) -> std::result::Result<whit_query::window::Window<i64>, String> {
    let key = request.anchor.unwrap_or(i64::MIN);
    db.read(|session| {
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

#[test]
fn unrelated_commits_do_not_restart_a_read() -> Result<()> {
    let dir = tempdir().unwrap();
    let db = Arc::new(open(&dir.path().join("db"))?);
    let source = db.clone();
    let store = OverviewStore::with_reader(1, move |_| {
        source
            .observe::<OverviewStore, _>(|r| {
                let values = r.query("SELECT title FROM books", [], |row| row.get(0))?;
                std::thread::scope(|scope| {
                    scope
                        .spawn(|| {
                            for _ in 0..50 {
                                source.database().write(|w| {
                                    w.execute("INSERT INTO tags(label) VALUES('x')", [])
                                })?;
                            }
                            Ok::<_, Error>(())
                        })
                        .join()
                        .unwrap()
                })?;
                Ok(values)
            })
            .map_err(|e| e.to_string())
    });
    store.connect(db.bus());
    let _view = store.observe("".into(), 0, false);
    assert!(store.run_one());
    assert!(
        !store.run_one(),
        "unrelated commits restarted a successful query"
    );
    Ok(())
}

#[test]
fn missing_table_does_not_retry_either_key_on_unrelated_commits() -> Result<()> {
    let dir = tempdir().unwrap();
    let db = Arc::new(ReactiveDb::new(
        Database::open(dir.path().join("db"), Config::default(), &[SQL])?,
        Tables::default(),
    ));
    let calls = Arc::new([AtomicUsize::new(0), AtomicUsize::new(0)]);
    let counts = || [calls[0].load(SeqCst), calls[1].load(SeqCst)];
    let store = OverviewStore::with_reader(1, {
        let (source, calls) = (db.clone(), calls.clone());
        move |key| {
            let missing = key == "missing";
            calls[usize::from(missing)].fetch_add(1, SeqCst);
            let sql = if missing {
                "SELECT title FROM missing"
            } else {
                "SELECT title FROM books"
            };
            source
                .read(|s| s.query(sql, [], |r| r.get(0)))
                .map_err(|e| e.to_string())
        }
    });
    store.connect(db.bus());
    let healthy = store.observe("books".into(), 0, false);
    let missing = store.observe("missing".into(), 0, false);
    assert!(store.run_one() && store.run_one() && !store.run_one());
    assert!(
        matches!(healthy.snapshot(None).unwrap().payload, OverviewPayload::Updated{value} if value.is_empty())
    );
    assert!(missing.snapshot(None).unwrap().error.is_some());
    assert_eq!(counts(), [1, 1]);
    for _ in 0..10 {
        db.write(|w| w.execute("INSERT INTO tags(label) VALUES('red')", []))?;
        assert!(!store.run_one());
    }
    assert_eq!(counts(), [1, 1]);
    store.invalidate("missing".into());
    assert!(store.run_one() && !store.run_one());
    assert_eq!(counts(), [1, 2]);
    Ok(())
}

#[test]
fn failed_discovery_ignores_racing_writes_and_retains_previous_dependencies() -> Result<()> {
    let dir = tempdir().unwrap();
    let db = Arc::new(open(&dir.path().join("db"))?);
    let source = db.clone();
    let calls = AtomicUsize::new(0);
    let store = OverviewStore::with_reader(1, move |_| {
        source
            .read(|s| {
                if calls.fetch_add(1, SeqCst) == 1 {
                    std::thread::scope(|scope| {
                        scope
                            .spawn(|| {
                                source.write(|w| w.execute("INSERT INTO tags DEFAULT VALUES", []))
                            })
                            .join()
                            .unwrap()
                    })?;
                    return s.query("SELECT NULL", [], |r| r.get(0));
                }
                s.query("SELECT title FROM books", [], |r| r.get(0))
            })
            .map_err(|e| e.to_string())
    });
    store.connect(db.bus());
    let view = store.observe("".into(), 0, false);
    assert!(store.run_one());
    let revision = view.snapshot(None).unwrap().revision;
    store.refresh();
    assert!(store.run_one() && !store.run_one());
    let failed = view.snapshot(None).unwrap();
    assert!(failed.error.is_some());
    assert_eq!(failed.revision, revision);
    db.write(|w| w.execute("INSERT INTO books(title) VALUES('Rust')", []))?;
    assert!(store.run_one() && !store.run_one());
    let frame = view.snapshot(revision).unwrap();
    assert!(frame.error.is_none());
    assert!(matches!(frame.payload, OverviewPayload::Updated{value} if value == ["Rust"]));
    Ok(())
}

#[whit_query_uniffi::query(Direct, reads=[Books])]
fn direct(db: &ReactiveDb, _key: String) -> std::result::Result<i64, String> {
    db.database()
        .read(|s| s.one("SELECT count(*) FROM books", [], |r| r.get(0)))
        .map_err(|e| e.to_string())
}

#[test]
fn generated_stores_track_direct_reads_and_override_a_wrong_marker() -> Result<()> {
    let dir = tempdir().unwrap();
    let db = Arc::new(ReactiveDb::new(
        Database::open(dir.path().join("db"), Config::default(), &[SQL])?,
        Tables::default(),
    ));
    let store = DirectStore::new(1, db.clone());
    store.connect(db.bus());
    let view = store.observe("".into(), 0, false);
    let source = db.clone();
    let wrong = OverviewStore::with_reader(1, move |_| {
        source
            .observe::<LabelsStore, _>(|s| s.query("SELECT title FROM books", [], |r| r.get(0)))
            .map_err(|e| e.to_string())
    });
    wrong.connect(db.bus());
    let wrong_view = wrong.observe("".into(), 0, false);
    assert!(store.run_one() && wrong.run_one());
    db.database()
        .write(|w| w.execute("INSERT INTO books(title) VALUES('Rust')", []))?;
    assert!(store.run_one() && !store.run_one());
    assert!(wrong.run_one() && !wrong.run_one());
    assert!(matches!(
        view.snapshot(None).unwrap().payload,
        DirectPayload::Updated { value: 1 }
    ));
    assert!(
        matches!(wrong_view.snapshot(None).unwrap().payload,OverviewPayload::Updated{value} if value == ["Rust"])
    );
    Ok(())
}

#[test]
fn a_commit_that_races_discovery_refreshes_the_generated_store_once() -> Result<()> {
    let dir = tempdir().unwrap();
    let db = Arc::new(open(&dir.path().join("db"))?);
    let source = db.clone();
    let store = DirectStore::with_reader(1, move |_| {
        source
            .read(|r| {
                let n: i64 = r.one("SELECT count(*) FROM tags", [], |row| row.get(0))?;
                if n == 0 {
                    std::thread::scope(|s| {
                        s.spawn(|| {
                            for _ in 0..3 {
                                source.write(|w| {
                                    w.execute("INSERT INTO tags(label) VALUES('red')", [])
                                })?;
                            }
                            Ok::<_, Error>(())
                        })
                        .join()
                        .unwrap()
                    })?;
                }
                Ok(n)
            })
            .map_err(|e| e.to_string())
    });
    store.connect(db.bus());
    let view = store.observe("".into(), 0, false);
    assert!(store.run_one());
    assert!(matches!(
        view.snapshot(None).unwrap().payload,
        DirectPayload::Updated { value: 0 }
    ));
    assert!(store.run_one() && !store.run_one());
    assert!(matches!(
        view.snapshot(None).unwrap().payload,
        DirectPayload::Updated { value: 3 }
    ));
    Ok(())
}

#[test]
fn overlapping_discovery_tracks_each_snapshot_separately() -> Result<()> {
    let dir = tempdir().unwrap();
    let db = open(&dir.path().join("db"))?;
    let count = Arc::new(AtomicUsize::new(0));
    let c = count.clone();
    let _sub = db.bus().listen(&[TypeId::of::<Shelf>()], move || {
        c.fetch_add(1, SeqCst);
    });
    db.observe::<Shelf, _>(|r| {
        let n: i64 = r.one("SELECT count(*) FROM books", [], |row| row.get(0))?;
        assert_eq!(n, 0);
        std::thread::scope(|s| {
            s.spawn(|| {
                db.write(|w| w.execute("INSERT INTO tags(label) VALUES('red')", []))?;
                db.observe::<Shelf, _>(|other| {
                    let n: i64 = other.one("SELECT count(*) FROM tags", [], |row| row.get(0))?;
                    assert_eq!(n, 1);
                    Ok(())
                })
            })
            .join()
            .unwrap()
        })?;
        Ok(())
    })?;
    assert_eq!(count.load(SeqCst), 0);
    db.write(|w| w.execute("INSERT INTO tags(label) VALUES('green')", []))?;
    db.write(|w| w.execute("INSERT INTO books(title) VALUES('One')", []))?;
    assert_eq!(count.load(SeqCst), 2);
    Ok(())
}

#[test]
fn a_disconnected_or_wrong_session_fails_and_scope_is_restored() -> Result<()> {
    let dir = tempdir().unwrap();
    let db = Arc::new(open(&dir.path().join("db"))?);
    let other = open(&dir.path().join("other"))?;
    let store = DirectStore::new(1, db.clone());
    let view = store.observe("".into(), 0, false);
    for bus in [None, Some(other.bus())] {
        if let Some(bus) = bus {
            store.connect(bus);
            store.refresh();
        }
        assert!(store.run_one());
        assert!(
            view.snapshot(None)
                .unwrap()
                .error
                .unwrap()
                .contains("connect")
        );
        db.read(|_| Ok(()))?;
    }
    store.connect(db.bus());
    store.refresh();
    assert!(store.run_one());
    assert!(matches!(
        view.snapshot(None).unwrap().payload,
        DirectPayload::Updated { value: 0 }
    ));
    Ok(())
}

#[test]
fn a_key_change_interrupts_sql_on_the_generated_worker_and_releases_the_reader() -> Result<()> {
    use std::sync::Barrier;
    let dir = tempdir().unwrap();
    let db = Arc::new(open(&dir.path().join("db"))?);
    let start = Arc::new(Barrier::new(2));
    let resume = Arc::new(Barrier::new(2));
    let cancelled = Arc::new(AtomicUsize::new(0));
    let store = DirectStore::with_reader(1, {
        let (start, resume, cancelled, db) =
            (start.clone(), resume.clone(), cancelled.clone(), db.clone());
        move |key| {
            let result = db.read(|r| {
                if key == "old" {
                    start.wait();
                    resume.wait();
                    r.one("WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM n WHERE x<100000) SELECT max(x) FROM n",[], |row|row.get(0))
                } else {
                    r.one("SELECT 7",[],|row|row.get(0))
                }
            });
            if matches!(result, Err(Error::Cancelled)) {
                cancelled.fetch_add(1, SeqCst);
            }
            result.map_err(|e| e.to_string())
        }
    });
    store.connect(db.bus());
    let view = store.observe("old".into(), 0, false);
    std::thread::scope(|scope| {
        let job = scope.spawn(|| store.run_one());
        start.wait();
        view.set_key("new".into());
        resume.wait();
        assert!(job.join().unwrap());
    });
    assert_eq!(cancelled.load(SeqCst), 1);
    assert!(store.run_one() && !store.run_one());
    let frame = view.snapshot(None).unwrap();
    assert!(frame.error.is_none());
    assert!(matches!(frame.payload, DirectPayload::Updated { value: 7 }));
    Ok(())
}

#[test]
fn failed_mapping_keeps_known_tables_and_a_later_change_recovers() -> Result<()> {
    let dir = tempdir().unwrap();
    let db = Arc::new(open(&dir.path().join("db"))?);
    db.write(|w| w.execute("INSERT INTO books(title) VALUES(NULL)", []))?;
    let source = db.clone();
    let store = OverviewStore::with_reader(1, move |_| {
        source
            .read(|s| s.query("SELECT title FROM books", [], |row| row.get(0)))
            .map_err(|e| e.to_string())
    });
    store.connect(db.bus());
    let view = store.observe("".into(), 0, false);
    assert!(store.run_one());
    assert!(view.snapshot(None).unwrap().error.is_some());
    for _ in 0..5 {
        db.write(|w| w.execute("INSERT INTO tags(label) VALUES('a')", []))?;
        assert!(!store.run_one());
    }
    db.write(|w| w.execute("UPDATE books SET title='fixed'", []))?;
    assert!(store.run_one() && !store.run_one());
    let frame = view.snapshot(None).unwrap();
    assert!(frame.error.is_none());
    assert!(matches!(frame.payload,OverviewPayload::Updated{value} if value == ["fixed"]));
    Ok(())
}
