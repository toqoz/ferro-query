use ferro_sqlite::{
    Config, ConnectionRole, Database, Error, Migration, Result,
    rusqlite::{Connection, functions::FunctionFlags, params},
};
use std::cell::Cell;
use tempfile::tempdir;

const FAMILY: &str = "
    CREATE TABLE parent(id INTEGER PRIMARY KEY);
    CREATE TABLE child(parent_id INTEGER REFERENCES parent(id) ON DELETE CASCADE);
    INSERT INTO parent VALUES (1), (2);
    INSERT INTO child VALUES (1), (2);
";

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
fn a_broken_reference_rolls_back_all_pending_versions() -> Result<()> {
    let dir = tempdir().unwrap();
    let file = dir.path().join("db");
    Database::open(&file, Config::default(), &[FAMILY])?;
    let bad = [
        FAMILY,
        "ALTER TABLE parent ADD COLUMN name TEXT",
        "DELETE FROM parent WHERE id=1",
    ];
    assert!(matches!(
        Database::open(&file, Config::default(), &bad),
        Err(Error::ForeignKeyViolation { table, parent, rowid: Some(1), constraint: 0 })
            if table == "child" && parent == "parent"
    ));
    let raw = Connection::open(file)?;
    assert_eq!(
        raw.query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0))?,
        1
    );
    assert_eq!(
        raw.query_row("SELECT count(*) FROM child", [], |row| row.get::<_, i64>(0))?,
        2
    );
    assert!(raw.prepare("SELECT name FROM parent").is_err());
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
        assert!(matches!(result, Err(Error::Invalid(_))));
        let raw = Connection::open(&file)?;
        assert_eq!(
            raw.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))?,
            1
        );
        assert_eq!(
            raw.query_row("SELECT count(*) FROM parent", [], |r| r.get::<_, i64>(0))?,
            2
        );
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
