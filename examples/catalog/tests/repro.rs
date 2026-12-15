use ferro_catalog::{SearchPayload, SearchPhase, SearchStore};
use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering::SeqCst},
    },
};

/// An unwinding reader releases its key for a later refresh.
#[test]
fn a_reader_panic_does_not_strand_its_key() {
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = calls.clone();
    let store = SearchStore::with_reader(2, move |key| {
        if seen.fetch_add(1, SeqCst) == 0 {
            panic!("simulated reader bug");
        }
        Ok(vec![key])
    });
    let view = store.observe("rust".into(), 0, false);
    // A fix may contain the panic inside run_one, so accept either outcome.
    let _ = catch_unwind(AssertUnwindSafe(|| store.run_one()));
    assert!(
        !matches!(view.snapshot(None).unwrap().phase, SearchPhase::Fetching),
        "no read is running, so the view must not report one"
    );

    store.refresh();
    while store.run_one() {}
    assert!(
        calls.load(SeqCst) >= 2,
        "the key must be schedulable again after the panic"
    );
    assert!(matches!(
        view.snapshot(None).unwrap().payload,
        SearchPayload::Updated { value } if value == ["rust"]
    ));
}
