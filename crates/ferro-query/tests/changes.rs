use ferro_query::changes::ChangeBus;
use std::{
    any::TypeId,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering::SeqCst},
    },
};
struct Books;
struct Authors;
struct Reviews;

#[test]
fn commit_coalesces_changes_and_respects_registration_lifetime() {
    let bus = ChangeBus::default();
    let count = Arc::new(AtomicUsize::new(0));
    let calls = count.clone();
    let reentrant = bus.clone();
    let registration = bus.listen(
        &[TypeId::of::<Books>(), TypeId::of::<Authors>()],
        move || {
            calls.fetch_add(1, SeqCst);
            reentrant.changed::<Reviews>();
        },
    );
    ChangeBus::default().changed::<Books>();
    bus.changed::<Reviews>();
    let result: Result<(), _> = bus.commit(|c| {
        c.mark::<Books>();
        Err("rollback")
    });
    assert_eq!(result, Err("rollback"));
    assert_eq!(count.load(SeqCst), 0);
    bus.commit(|c| {
        c.mark::<Books>();
        c.mark::<Authors>();
        c.mark::<Books>();
        Ok::<_, ()>(())
    })
    .unwrap();
    assert_eq!(count.load(SeqCst), 1);
    drop(registration);
    bus.changed::<Authors>();
    assert_eq!(count.load(SeqCst), 1);
}
