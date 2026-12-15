//! A generated UniFFI search and a hand-written paging example.
uniffi::setup_scaffolding!();
mod feed;

#[derive(Clone, uniffi::Enum)]
pub enum SearchFailure {
    PrefixTooLong,
}

#[ferro_query_uniffi::query(Search)]
fn search(prefix: String) -> Result<Vec<String>, SearchFailure> {
    if prefix.chars().count() > 64 {
        return Err(SearchFailure::PrefixTooLong);
    }
    let prefix = prefix.to_lowercase();
    Ok(["R", "Ruby", "Rust", "Python", "Swift", "Kotlin"]
        .into_iter()
        .filter(|name| name.to_lowercase().starts_with(&prefix))
        .map(str::to_owned)
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reader_state_is_local_to_the_store() {
        let make = |account: &'static str| {
            SearchStore::with_reader(4, move |key| Ok(vec![format!("{account}/{key}")]))
        };
        let first = make("first");
        let second = make("second");
        let a = first.observe("item".into(), 0, false);
        let b = second.observe("item".into(), 0, false);
        assert!(first.run_one() && second.run_one());
        for (handle, expected) in [(a, "first/item"), (b, "second/item")] {
            let SearchPayload::Updated { value } = handle.snapshot(None).unwrap().payload else {
                panic!("missing data")
            };
            assert_eq!(value, [expected]);
        }
        first.refresh();
        second.refresh();
        assert!(!first.run_one() && !second.run_one());
    }

    #[test]
    fn concurrent_edit_during_a_read_does_not_block_or_replace_the_new_key() {
        use std::sync::{Arc, Barrier};
        let gate = Arc::new(Barrier::new(2));
        let reader_gate = gate.clone();
        let store = SearchStore::with_reader(2, move |key| {
            if key == "old" {
                reader_gate.wait();
                reader_gate.wait();
            }
            Ok(vec![key])
        });
        let h = store.observe("old".into(), 0, false);
        let worker = store.clone();
        let job = std::thread::spawn(move || worker.run_one());
        gate.wait();
        h.set_key("new".into());
        assert!(store.run_one());
        gate.wait();
        assert!(job.join().unwrap());
        assert!(
            matches!(h.snapshot(None).unwrap().payload,SearchPayload::Updated{value} if value==["new"])
        );
    }
}
