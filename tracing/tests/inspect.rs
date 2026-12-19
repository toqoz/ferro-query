#![cfg(feature = "inspect")]
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use whit_tracing::inspect::Inspector;

#[test]
fn local_projection_is_lazy_bounded_and_separate_from_logs() {
    let (tx, rx) = std::sync::mpsc::channel();
    assert!(whit_tracing::native::install(false, &[], move |line| {
        let _ = tx.send(line);
    }));
    let seen = Arc::new(Mutex::new(Vec::new()));
    let inspector = Inspector::new(&["notes"], Duration::from_secs(60), 8, |preview| {
        assert!(preview.truncated);
        assert_eq!(preview.text, "秘密");
        seen.lock().unwrap().push(preview.id);
    });
    inspector.show("oauth", |_| panic!("unlisted operation"));
    Inspector::new(&["notes"], Duration::ZERO, 10, |_| unreachable!())
        .show("notes", |_| panic!("expired"));
    inspector.show("notes", |out| write!(out, "秘密の値"));
    let log = rx.recv_timeout(Duration::from_secs(2)).unwrap();
    assert!(log.contains(&format!("preview_id={}", seen.lock().unwrap()[0])));
    assert!(!log.contains("秘密"));
}
