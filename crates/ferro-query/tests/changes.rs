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

#[test]
fn nested_readers_restore_their_session_on_unwind() {
    use ferro_query::changes::ReadScope;
    let first = ChangeBus::default();
    let second = ChangeBus::default();
    let a = first.listen(&[], || {});
    let b = second.listen(&[], || {});
    assert!(ReadScope::current().is_none());
    ReadScope::for_store::<Books>(Some(&a), Default::default()).run(|| {
        let inner = ReadScope::for_store::<Reviews>(Some(&b), Default::default());
        let result = std::panic::catch_unwind(|| {
            inner.run(|| {
                assert!(ReadScope::current().unwrap().connected_to(&second));
                panic!("reader failed");
            })
        });
        assert!(result.is_err());
        let restored = ReadScope::current().unwrap();
        assert_eq!(restored.store, TypeId::of::<Books>());
        assert!(restored.connected_to(&first));
        assert!(!restored.connected_to(&second));
    });
    assert!(ReadScope::current().is_none());
}
