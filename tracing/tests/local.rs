use std::sync::{Arc, Mutex, OnceLock, Weak};
use whit_sqlite::{Config, Database};

uniffi::setup_scaffolding!();

#[derive(Clone, uniffi::Enum)]
pub enum Failure {
    PrivateFailure,
}

#[whit_query_uniffi::query(Notes)]
fn notes(key: String) -> Result<String, Failure> {
    Ok(key)
}

struct Records;

fn key(row: &u32) -> u32 {
    *row
}

#[whit_query_uniffi::infinite_query(Page, reads = [Records], cursor = key, limit = 20, margin = 2)]
fn page(
    request: whit_query::paging::Request<u32, u32>,
) -> Result<whit_query::window::Window<u32>, Failure> {
    Ok(request.collect(std::iter::empty(), 0..3))
}

#[whit_query_uniffi::command(writes = [Records], concurrency = reject)]
fn save_note(_text: String) -> Result<(), Failure> {
    Ok(())
}

#[test]
fn nested_timings_exclude_user_data() {
    let dir = tempfile::tempdir().unwrap();
    let db = Arc::new(
        Database::open(
            dir.path().join("private-path"),
            Config::default(),
            &["CREATE TABLE secret(value TEXT)"],
        )
        .unwrap(),
    );
    let output = Arc::new(Mutex::new(Vec::new()));
    let sink = output.clone();
    struct Capture(Arc<Mutex<Vec<u8>>>);
    impl std::io::Write for Capture {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let subscriber = whit_tracing::detailed_subscriber(move || Capture(sink.clone()));
    tracing::subscriber::with_default(subscriber, || {
        tracing::info!(target: "other", "private-event");
        // Reenter the same gate deterministically without racing a worker.
        let handle = Arc::new(OnceLock::<Weak<SaveNoteCommand>>::new());
        let nested = handle.clone();
        let writer = db.clone();
        let command = SaveNoteCommand::with_writer(&Default::default(), move |text| {
            if text.is_empty() {
                return Err(Failure::PrivateFailure);
            }
            let same = nested.get().unwrap().upgrade().unwrap();
            assert!(matches!(
                same.run_command(String::new()),
                SaveNoteOutcome::Busy
            ));
            writer
                .write(|s| s.execute("INSERT INTO secret VALUES (?)", [text]))
                .unwrap();
            Ok(())
        });
        handle.set(Arc::downgrade(&command)).unwrap();
        command.run_command("private-note".into());
        command.run_command(String::new());
        let cancel = whit_sqlite::Cancellation::default();
        cancel.cancel();
        assert!(matches!(
            db.read_cancellable(&cancel, |_| Ok(())),
            Err(whit_sqlite::Error::Cancelled)
        ));
        assert!(
            db.write(|s| s.execute("INSERT INTO private_missing VALUES (1)", []))
                .is_err()
        );
        let pages = PageStore::new(1);
        let _page = pages.observe(0);
        assert!(pages.run_one());
        let cached = NotesStore::new(2);
        assert!(cached.prefetch("private".into()));
        assert!(cached.run_one());
        let _cached_observer = cached.observe("private".into(), 0, false);
        assert!(!cached.run_one());
        cached.refresh();
        assert!(cached.run_one());
        assert_eq!(cached.take_changed().len(), 1);
        let panic_store = NotesStore::with_reader(1, |_| panic!("private-panic"));
        let _watch = panic_store.observe("private".into(), 0, false);
        assert!(panic_store.run_one());
        let store = NotesStore::with_reader(2, move |_| {
            db.read(|s| {
                s.query("SELECT value FROM secret", [], |r| r.get::<_, String>(0))?;
                s.optional("SELECT value FROM secret WHERE 0", [], |r| {
                    r.get::<_, String>(0)
                })?;
                s.rows("SELECT value FROM secret", [], |_| Ok(()))
            })
            .unwrap();
            Err(Failure::PrivateFailure)
        });
        let _observer = store.observe("private-key".into(), 0, false);
        assert!(store.run_one());
        assert!(!store.run_one());
    });
    let log = String::from_utf8(output.lock().unwrap().clone()).unwrap();
    for (operation, child) in [
        ("SaveNoteCommand", "sqlite.write"),
        ("NotesStore", "sqlite.read"),
    ] {
        assert!(
            log.lines().any(|line| line.contains(operation)
                && line.contains(child)
                && line.contains("time.busy")),
            "{log}"
        );
    }
    assert!(log.lines().any(|line| line.contains("sqlite.write")
        && line.contains("wait_us=")
        && line.contains(r#"outcome="failed""#)));
    for (span, field) in [
        ("SaveNoteCommand", r#"outcome="busy""#),
        ("SaveNoteCommand", r#"outcome="failed""#),
        ("NotesStore", r#"outcome="panicked""#),
        ("NotesStore", r#"outcome="failed""#),
        ("sqlite.read", r#"outcome="cancelled""#),
        ("sqlite.write", "wait_us="),
        ("PageStore", "items=3"),
        ("NotesStore", r#"demand="prefetch""#),
        ("NotesStore", r#"publication="unchanged""#),
        ("query.observe", r#"cache="hit""#),
        ("query.take_changed", "observers=1"),
        ("sqlite.query", "returned_rows=1"),
        ("sqlite.optional", "returned_rows=0"),
        ("sqlite.execute", "affected_rows=1"),
    ] {
        assert!(
            log.lines()
                .any(|line| line.contains(span) && line.contains(field)),
            "missing {span} {field}: {log}"
        );
    }
    assert!(
        log.lines()
            .any(|line| line.contains("sqlite.rows") && !line.contains("returned_rows"))
    );
    assert!(
        !log.contains("private") && !log.contains("secret") && !log.contains("PrivateFailure"),
        "{log}"
    );
}
