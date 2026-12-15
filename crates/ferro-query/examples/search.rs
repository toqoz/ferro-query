//! Simulate a busy worker and a stream of edits without sleeping.
use ferro_query::{Options, Store};
use std::time::Instant;

fn main() {
    let catalog = ["Rust", "Ruby", "Python", "R", "TypeScript"];
    let mut store = Store::<&str, Vec<&str>, ()>::new(8);
    let t = Instant::now();
    let view = store.observe("r", Options::default(), t);
    let first = store.take_ready(t).unwrap();

    // The worker still holds the first ticket while the user keeps typing.
    for text in ["ru", "rus", "rust"] {
        store.switch(view, text, t);
    }

    let mut next = Some(first);
    while let Some(job) = next {
        let prefix = *job.key();
        println!("Searching for {prefix}");
        let results = catalog
            .iter()
            .copied()
            .filter(|s| s.to_lowercase().starts_with(prefix))
            .collect();
        store.complete(job, Ok(results));
        next = store.take_ready(t);
    }
    let snapshot = store.snapshot(view, t).unwrap();
    println!("Visible results: {:?}", snapshot.value.unwrap());
    store.unsubscribe(view);
}
