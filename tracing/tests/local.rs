use std::sync::Mutex;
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

#[whit_query_uniffi::command(writes = [Records])]
fn save_note(_text: String) -> Result<(), Failure> {
    Ok(())
}

#[test]
fn nested_timings_exclude_user_data() {
    let dir = tempfile::tempdir().unwrap();
    let db = std::sync::Arc::new(
        Database::open(
            dir.path().join("private-path"),
            Config::default(),
            &["CREATE TABLE secret(value TEXT)"],
        )
        .unwrap(),
    );
    let output = std::sync::Arc::new(Mutex::new(Vec::new()));
    let sink = output.clone();
    struct Capture(std::sync::Arc<Mutex<Vec<u8>>>);
    impl std::io::Write for Capture {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let subscriber = whit_tracing::subscriber(move || Capture(sink.clone()));
    tracing::subscriber::with_default(subscriber, || {
        tracing::info!(target: "other", "private-event");
        let writer = db.clone();
        let command = SaveNoteCommand::with_writer(&Default::default(), move |text| {
            writer
                .write(|s| s.execute("INSERT INTO secret VALUES (?)", [text]))
                .unwrap();
            Ok(())
        });
        command.run_command("private-note".into());
        let store = NotesStore::with_reader(2, move |_| {
            db.read(|_| Ok(())).unwrap();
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
    assert!(log.contains("failed=true"), "{log}");
    assert!(
        !log.contains("private") && !log.contains("secret") && !log.contains("PrivateFailure"),
        "{log}"
    );
}
