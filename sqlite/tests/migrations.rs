use std::{cell::Cell, error::Error as _};
use tempfile::tempdir;
use whit_sqlite::{
    Config, ConnectionRole, Database, Error, Migration, Result,
    rusqlite::{self, Connection, functions::FunctionFlags, params},
};

const FAMILY: &str = "
    CREATE TABLE parent(id INTEGER PRIMARY KEY);
    CREATE TABLE child(parent_id INTEGER REFERENCES parent(id) ON DELETE CASCADE);
    INSERT INTO parent VALUES (1), (2);
    INSERT INTO child VALUES (1), (2);
";

fn scalar(conn: &Connection, sql: &str) -> rusqlite::Result<i64> {
    conn.query_row(sql, [], |row| row.get(0))
}

#[test]
fn rebuilding_a_parent_preserves_children_and_restores_cascades() -> Result<()> {
    let dir = tempdir().unwrap();
    let file = dir.path().join("db");
    Database::open(&file, Config::default(), &[FAMILY])?;
    let rebuild = "
        CREATE TABLE replacement(id INTEGER PRIMARY KEY, title TEXT);
        INSERT INTO replacement(id) SELECT id FROM parent;
        DROP TABLE parent;
        ALTER TABLE replacement RENAME TO parent;
    ";
    let db = Database::open(&file, Config::default(), &[FAMILY, rebuild])?;
    let children = || {
        db.read(|r| {
            r.query(
                "SELECT parent_id FROM child ORDER BY parent_id",
                [],
                |row| row.get::<_, i64>(0),
            )
        })
    };
    assert_eq!(children()?, [1, 2]);
    db.write(|tx| tx.execute("DELETE FROM parent WHERE id=1", []))?;
    assert_eq!(children()?, [2]);
    assert!(
        db.write(|tx| tx.execute("INSERT INTO child VALUES (1)", []))
            .is_err()
    );
    Ok(())
}

#[test]
fn a_later_step_can_repair_a_violation_after_a_failed_upgrade() -> Result<()> {
    let dir = tempdir().unwrap();
    let file = dir.path().join("db");
    let steps = [
        FAMILY,
        "ALTER TABLE parent ADD COLUMN name TEXT",
        "DELETE FROM parent WHERE id=1",
        "INSERT INTO parent(id, name) VALUES(1, 'restored')",
    ];
    Database::open(&file, Config::default(), &steps[..1])?;
    let Err(Error::ForeignKeyViolations {
        from: 1,
        to: 3,
        violations,
    }) = Database::open(&file, Config::default(), &steps[..3])
    else {
        panic!("expected a failed batch from version 1 to 3");
    };
    assert_eq!(violations.len(), 1);
    let v = &violations[0];
    assert_eq!((v.table.as_str(), v.parent.as_str()), ("child", "parent"));
    assert_eq!((v.rowid, v.constraint, v.count), (Some(1), 0, 1));
    let raw = Connection::open(&file)?;
    assert_eq!(scalar(&raw, "PRAGMA user_version")?, 1);
    assert_eq!(scalar(&raw, "SELECT count(*) FROM child")?, 2);
    assert!(raw.prepare("SELECT name FROM parent").is_err());
    Database::open(&file, Config::default(), &steps)?;
    assert_eq!(scalar(&raw, "PRAGMA user_version")?, 4);
    let sql = "SELECT count(*) FROM parent JOIN child ON parent_id=id WHERE name='restored'";
    assert_eq!(scalar(&raw, sql)?, 1);
    Ok(())
}

#[test]
fn legacy_orphans_are_counted_per_constraint_and_require_explicit_repair() -> Result<()> {
    let dir = tempdir().unwrap();
    let file = dir.path().join("db");
    let steps = [
        FAMILY,
        "CREATE TABLE links(
            id INTEGER PRIMARY KEY,
            src INTEGER REFERENCES parent(id),
            dst INTEGER REFERENCES parent(id)
        ) WITHOUT ROWID",
        "CREATE TABLE unrelated(id INTEGER PRIMARY KEY)",
        "INSERT INTO parent(id) VALUES(99)",
    ];
    Database::open(&file, Config::default(), &steps[..2])?;
    let raw = Connection::open(&file)?;
    raw.pragma_update(None, "foreign_keys", false)?;
    raw.execute_batch(
        "INSERT INTO child VALUES(99);
         INSERT INTO links VALUES(1,99,99),(2,1,99);",
    )?;
    // No pending migration, so no validation yet.
    Database::open(&file, Config::default(), &steps[..2])?;
    let error = Database::open(&file, Config::default(), &steps[..3])
        .err()
        .unwrap();
    let Error::ForeignKeyViolations {
        from: 2,
        to: 3,
        violations,
    } = &error
    else {
        panic!("unexpected failure: {error}");
    };
    let message = error.to_string();
    for detail in ["links", "child", "parent", "count 2"] {
        assert!(message.contains(detail), "{message}");
    }
    assert_eq!(violations.len(), 3);
    let constraint = |column: &str| {
        raw.query_row(
            "SELECT id FROM pragma_foreign_key_list('links') WHERE [from]=?",
            [column],
            |r| r.get::<_, i64>(0),
        )
    };
    let mut counts: Vec<_> = violations
        .iter()
        .map(|v| {
            assert_eq!(v.parent, "parent");
            (v.table.as_str(), v.constraint, v.rowid, v.count)
        })
        .collect();
    counts.sort_unstable_by_key(|v| (v.0, v.3));
    assert_eq!(
        counts,
        [
            ("child", 0, Some(3), 1),
            ("links", constraint("src")?, None, 1),
            ("links", constraint("dst")?, None, 2),
        ]
    );
    assert!(raw.prepare("SELECT * FROM unrelated").is_err());
    assert_eq!(scalar(&raw, "PRAGMA user_version")?, 2);
    Database::open(&file, Config::default(), &steps)?;
    assert_eq!(scalar(&raw, "PRAGMA user_version")?, 4);
    assert_eq!(scalar(&raw, "SELECT count(*) FROM links WHERE dst=99")?, 2);
    assert!(!raw.prepare("PRAGMA foreign_key_check")?.exists([])?);
    Ok(())
}

#[test]
fn a_failed_statement_keeps_the_sqlite_cause_and_stops_before_a_later_fix() -> Result<()> {
    let dir = tempdir().unwrap();
    let file = dir.path().join("db");
    Database::open(&file, Config::default(), &[FAMILY])?;
    let ran = Cell::new(false);
    let error = Database::open_with(
        &file,
        Config::default(),
        &[
            Migration::Sql(FAMILY),
            Migration::Sql("INSERT INTO parent VALUES(3); INSERT INTO parent VALUES(3)"),
            Migration::Rust(&|tx| {
                ran.set(true);
                tx.execute("DELETE FROM parent WHERE id=3", [])?;
                Ok(())
            }),
        ],
        |_, _| Ok(()),
    )
    .err()
    .unwrap();
    assert!(!ran.get());
    let Error::MigrationFailed { version: 2, source } = &error else {
        panic!("unexpected failure: {error}");
    };
    assert!(error.to_string().contains("version 2"));
    assert!(error.to_string().contains(&source.to_string()));
    let cause = error.source().unwrap().source().unwrap();
    let sql = cause.downcast_ref::<rusqlite::Error>().unwrap();
    assert_eq!(
        sql.sqlite_error_code(),
        Some(rusqlite::ErrorCode::ConstraintViolation)
    );
    let raw = Connection::open(file)?;
    assert_eq!(scalar(&raw, "PRAGMA user_version")?, 1);
    assert_eq!(scalar(&raw, "SELECT count(*) FROM parent")?, 2);
    Ok(())
}

#[test]
fn rust_steps_run_once_and_leave_no_untracked_cached_statements() -> Result<()> {
    let dir = tempdir().unwrap();
    let file = dir.path().join("db");
    let runs = Cell::new(0);
    let prefix = String::from("rev");
    let sql = "UPDATE docs SET label=? WHERE id=?";
    let migrations = [
        Migration::Sql("CREATE TABLE docs(id INTEGER PRIMARY KEY); INSERT INTO docs VALUES(1),(2)"),
        Migration::Sql("ALTER TABLE docs ADD COLUMN label TEXT"),
        Migration::Rust(&|tx| {
            runs.set(runs.get() + 1);
            let ids = tx.query("SELECT id FROM docs", [], |r| r.get::<_, i64>(0))?;
            for id in ids {
                tx.execute(sql, params![format!("{prefix}-{id}"), id])?;
            }
            Ok(())
        }),
    ];
    for _ in 0..2 {
        let db = Database::open_with(&file, Config::default(), &migrations, |_, _| Ok(()))?;
        let labels = db.read(|r| {
            r.query("SELECT label FROM docs ORDER BY id", [], |row| {
                row.get::<_, String>(0)
            })
        })?;
        assert_eq!(labels, ["rev-1", "rev-2"]);
        db.write(|tx| {
            tx.execute(sql, params!["rev-1", 1])?;
            assert!(tx.access().writes.contains("docs"));
            Ok(())
        })?;
    }
    assert_eq!(runs.get(), 1);
    Ok(())
}

#[test]
fn failed_rust_steps_roll_back_schema_data_and_version() -> Result<()> {
    let dir = tempdir().unwrap();
    let file = dir.path().join("db");
    Database::open(&file, Config::default(), &[FAMILY])?;
    for suppressed in [true, false] {
        let result = Database::open_with(
            &file,
            Config::default(),
            &[
                Migration::Sql(FAMILY),
                Migration::Sql("CREATE TABLE extra(id INTEGER)"),
                Migration::Rust(&|tx| {
                    tx.execute("INSERT INTO parent VALUES(3)", [])?;
                    if suppressed {
                        assert!(tx.execute("COMMIT", []).is_err());
                        Ok(())
                    } else {
                        Err(Error::Invalid("transformation failed"))
                    }
                }),
            ],
            |_, _| Ok(()),
        );
        let Err(Error::MigrationFailed { version: 3, source }) = result else {
            panic!("expected version 3 to fail");
        };
        assert!(matches!(*source, Error::Invalid(_)));
        if !suppressed {
            assert!(matches!(*source, Error::Invalid("transformation failed")));
        }
        let raw = Connection::open(&file)?;
        assert_eq!(scalar(&raw, "PRAGMA user_version")?, 1);
        assert_eq!(scalar(&raw, "SELECT count(*) FROM parent")?, 2);
        assert!(raw.prepare("SELECT * FROM extra").is_err());
    }
    Ok(())
}

#[test]
fn setup_configures_each_connection_before_use() -> Result<()> {
    let dir = tempdir().unwrap();
    let mut roles = Vec::new();
    let db = Database::open_with(
        dir.path().join("db"),
        Config {
            readers: 2,
            ..Config::default()
        },
        &[Migration::Sql(
            "CREATE TABLE items(label TEXT COLLATE backwards); INSERT INTO items VALUES(decorate('a'))",
        )],
        |conn, role| {
            roles.push(role);
            if role == ConnectionRole::Writer {
                conn.pragma_update(None, "synchronous", "NORMAL")?;
                assert_eq!(
                    conn.pragma_query_value(None, "synchronous", |r| r.get::<_, i64>(0))?,
                    1
                );
            }
            conn.create_collation("backwards", |a, b| b.cmp(a))?;
            conn.create_scalar_function("decorate", 1, FunctionFlags::SQLITE_UTF8, |ctx| {
                Ok(format!("{}!", ctx.get::<String>(0)?))
            })?;
            Ok(())
        },
    )?;
    assert_eq!(
        roles,
        [
            ConnectionRole::Writer,
            ConnectionRole::Reader,
            ConnectionRole::Reader
        ]
    );
    db.write(|tx| tx.execute("INSERT INTO items VALUES(decorate('b'))", []))?;
    let names = db.read(|r| {
        r.query(
            "SELECT decorate(label) FROM items ORDER BY label",
            [],
            |row| row.get::<_, String>(0),
        )
    })?;
    assert_eq!(names, ["b!!", "a!!"]);
    Ok(())
}

#[test]
fn setup_cannot_leak_an_open_transaction_or_untracked_statements() -> Result<()> {
    let dir = tempdir().unwrap();
    let file = dir.path().join("db");
    let leaked = Database::open_with(&file, Config::default(), &[], |conn, _| {
        conn.execute_batch("BEGIN")?;
        Ok(())
    });
    assert!(matches!(leaked, Err(Error::Invalid(_))));
    Database::open(&file, Config::default(), &[FAMILY])?;
    let sql = "SELECT COUNT(*) FROM child";
    let db = Database::open_with(&file, Config::default(), &[], |conn, _| {
        conn.prepare_cached(sql)?;
        Ok(())
    })?;
    db.read(|r| {
        r.one(sql, [], |_| Ok(()))?;
        assert!(r.access().reads.contains("child"));
        Ok(())
    })
}
