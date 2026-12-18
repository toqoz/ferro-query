use std::{
    sync::{Arc, atomic::Ordering::Acquire},
    time::{Duration, Instant},
};
use whit_query::{Observer, Options, Phase, Scope, Store};

type Search = Store<&'static str, u32, &'static str>;

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

#[test]
fn ten_observers_share_one_job_and_one_allocation() {
    let now = Instant::now();
    let mut s = Search::new(0);
    let ids: Vec<_> = (0..10)
        .map(|_| s.observe("a", Options::default(), now))
        .collect();
    let job = s.take_ready(now).unwrap();
    assert!(s.take_ready(now).is_none());
    s.complete(job, Ok(7));
    assert_eq!(s.take_changed().len(), 10);
    assert!(s.take_changed().is_empty());
    let first = s.snapshot(ids[0], now).unwrap().value.unwrap();
    for id in ids {
        let value = s.snapshot(id, now).unwrap().value.unwrap();
        assert!(Arc::ptr_eq(&value, &first));
    }
}

#[test]
fn one_busy_worker_skips_intermediate_keys() {
    let now = Instant::now();
    let mut s = Search::new(0);
    let id = s.observe("r", Options::default(), now);
    let first = s.take_ready(now).unwrap();
    for key in ["ru", "rus", "rust"] {
        s.switch(id, key, now);
    }
    s.complete(first, Ok(1));
    assert!(s.snapshot(id, now).unwrap().value.is_none());
    let last = s.take_ready(now).unwrap();
    assert_eq!(*last.key(), "rust");
    s.complete(last, Ok(4));
    assert!(s.take_ready(now).is_none());
}

#[test]
fn an_old_key_can_still_have_live_demand() {
    let now = Instant::now();
    let mut s = Search::new(0);
    let a = s.observe("a", Options::default(), now);
    let b = s.observe("a", Options::default(), now);
    s.switch(a, "b", now);
    let first = s.take_ready(now).unwrap();
    let second = s.take_ready(now).unwrap();
    assert_eq!((*first.key(), *second.key()), ("a", "b"));
    s.complete(second, Ok(2));
    s.complete(first, Ok(1));
    assert_eq!(s.snapshot(a, now).unwrap().value.as_deref(), Some(&2));
    assert_eq!(s.snapshot(b, now).unwrap().value.as_deref(), Some(&1));
}

#[test]
fn only_losing_the_last_observer_cancels_a_shared_job() {
    let now = Instant::now();
    let mut s = Search::new(0);
    let a = s.observe("a", Options::default(), now);
    let b = s.observe("a", Options::default(), now);
    let job = s.take_ready(now).unwrap();
    let stop = job.cancellation();
    s.switch(a, "b", now);
    assert!(!stop.load(Acquire));
    s.unsubscribe(b);
    assert!(stop.load(Acquire));

    // The key is live again before the cancelled worker has returned.
    s.switch(a, "a", now);
    assert!(s.take_ready(now).is_none());
    assert!(!s.complete(job, Err("interrupted")));
    let snapshot = s.snapshot(a, now).unwrap();
    assert_eq!(snapshot.phase, Phase::Queued);
    assert!(snapshot.error.is_none());
    let retry = s.take_ready(now).unwrap();
    assert_eq!(*retry.key(), "a");
    assert!(!retry.cancellation().load(Acquire));
    assert!(s.complete(retry, Ok(42)));
    assert!(s.take_ready(now).is_none());
}

#[test]
fn switching_keys_signals_but_does_not_discard_a_successful_read() {
    let now = Instant::now();
    let mut s = Search::new(1);
    let id = s.observe("a", Options::default(), now);
    let job = s.take_ready(now).unwrap();
    s.switch(id, "b", now);
    assert!(job.cancellation().load(Acquire));
    assert!(s.complete(job, Ok(1)));
    s.switch(id, "a", now);
    assert_eq!(s.snapshot(id, now).unwrap().value.as_deref(), Some(&1));
    assert!(s.take_ready(now).is_none());
}

#[test]
fn previous_data_is_local_to_an_observer_even_after_eviction() {
    let now = Instant::now();
    let mut s = Search::new(0);
    let a = s.observe(
        "old",
        Options {
            keep_previous: true,
            ..Default::default()
        },
        now,
    );
    let job = s.take_ready(now).unwrap();
    s.complete(job, Ok(7));
    let rev = s.snapshot(a, now).unwrap().data_revision;
    s.switch(a, "intermediate", now);
    s.switch(a, "next", now);
    let b = s.observe("next", Options::default(), now);
    assert_eq!(s.snapshot(a, now).unwrap().data_revision, rev);
    assert!(s.snapshot(a, now).unwrap().previous);
    assert!(s.snapshot(b, now).unwrap().value.is_none());
    let job = s.take_ready(now).unwrap();
    s.complete(job, Ok(8));
    for id in [a, b] {
        let view = s.snapshot(id, now).unwrap();
        assert!(!view.previous);
        assert_eq!(view.value.as_deref(), Some(&8));
    }
}

#[test]
fn debounce_tracks_last_switch_and_cache_hits_bypass_it() {
    let t = Instant::now();
    let mut s = Search::new(1);
    let id = s.observe(
        "a",
        Options {
            debounce: ms(100),
            keep_previous: false,
        },
        t,
    );
    let initial = s.take_ready(t).unwrap();
    s.complete(initial, Ok(1));
    s.switch(id, "ab", t);
    s.switch(id, "abc", t + ms(30));
    assert!(!s.switch(id, "abc", t + ms(40)));
    assert_eq!(s.snapshot(id, t + ms(40)).unwrap().phase, Phase::Waiting);
    assert!(s.snapshot(id, t + ms(40)).unwrap().value.is_none());
    assert_eq!(s.next_deadline(), Some(t + ms(130)));
    assert!(s.take_ready(t + ms(129)).is_none());
    let job = s.take_ready(t + ms(130)).unwrap();
    assert_eq!(*job.key(), "abc");
    s.complete(job, Ok(3));
    s.switch(id, "a", t + ms(131));
    assert_eq!(
        s.snapshot(id, t + ms(131)).unwrap().value.as_deref(),
        Some(&1)
    );
    assert_eq!(s.next_deadline(), None);
}

#[test]
fn invalidation_during_io_publishes_a_sample_and_coalesces_refreshes() {
    let now = Instant::now();
    let mut s = Search::new(0);
    let id = s.observe("a", Options::default(), now);
    let slow = s.take_ready(now).unwrap();
    for _ in 0..20 {
        s.invalidate(|_| true, now);
    }
    assert!(s.take_ready(now).is_none());
    assert!(!s.complete(slow, Ok(1)));
    assert_eq!(s.snapshot(id, now).unwrap().value.as_deref(), Some(&1));
    let retry = s.take_ready(now).unwrap();
    assert!(s.complete(retry, Ok(2)));
    assert!(s.take_ready(now).is_none());
}

#[test]
fn failed_refresh_keeps_data_and_equal_retry_keeps_revision() {
    let t = Instant::now();
    let mut s = Search::new(0);
    let id = s.observe("a", Options::default(), t);
    let job = s.take_ready(t).unwrap();
    s.complete(job, Ok(7));
    let rev = s.snapshot(id, t).unwrap().data_revision;
    for result in [Err("offline"), Ok(7)] {
        s.invalidate(|_| true, t);
        let job = s.take_ready(t).unwrap();
        s.complete(job, result);
        let v = s.snapshot(id, t).unwrap();
        assert_eq!(v.phase, Phase::Idle);
        assert_eq!(v.error.as_deref(), result.as_ref().err());
        assert_eq!(v.data_revision, rev);
        assert_eq!(v.value.as_deref(), Some(&7));
        assert!(s.take_ready(t).is_none());
    }
}

#[test]
fn unsubscribe_during_io_never_resurrects_an_observer() {
    let t = Instant::now();
    let mut s = Search::new(0);
    let id = s.observe("a", Options::default(), t);
    let job = s.take_ready(t).unwrap();
    s.unsubscribe(id);
    s.unsubscribe(id);
    s.invalidate(|_| true, t);
    assert!(!s.complete(job, Ok(1)));
    assert!(s.take_changed().is_empty());
    assert!(s.snapshot(id, t).is_none());
    assert!(s.next_deadline().is_none());
}

#[test]
fn missing_results_outrank_refreshes_and_pause_preserves_demand() {
    let t = Instant::now();
    let mut s = Search::new(0);
    s.observe("a", Options::default(), t);
    let job = s.take_ready(t).unwrap();
    s.complete(job, Ok(1));
    s.set_paused(true);
    s.invalidate(|_| true, t);
    s.observe("b", Options::default(), t + ms(1));
    assert!(s.next_deadline().is_none());
    assert!(s.take_ready(t + ms(2)).is_none());
    s.set_paused(false);
    let b = s.take_ready(t + ms(2)).unwrap();
    assert_eq!(*b.key(), "b");
    s.complete(b, Ok(2));
    let a = s.take_ready(t + ms(2)).unwrap();
    assert_eq!(*a.key(), "a");
    s.complete(a, Ok(3));
}

#[test]
fn idle_cache_is_bounded_and_never_runs_without_demand() {
    let t = Instant::now();
    let mut s = Search::new(1);
    for k in ["a", "b"] {
        let id = s.observe(k, Options::default(), t);
        let job = s.take_ready(t).unwrap();
        s.complete(job, Ok(1));
        s.unsubscribe(id);
    }
    s.invalidate(|_| true, t);
    assert!(s.take_ready(t).is_none());
    let b = s.observe("b", Options::default(), t);
    let a = s.observe("a", Options::default(), t);
    assert!(s.snapshot(a, t).unwrap().value.is_none());
    assert_eq!(s.snapshot(b, t).unwrap().value.as_deref(), Some(&1));
    assert_eq!(s.snapshot(b, t).unwrap().phase, Phase::Queued);
}

#[test]
fn dependency_overlap_is_symmetric_and_isolated_by_collection() {
    let keys = [
        Scope::All("books"),
        Scope::One("books", 1),
        Scope::One("books", 2),
        Scope::All("authors"),
    ];
    for (i, read) in keys.iter().enumerate() {
        for (j, change) in keys.iter().enumerate() {
            assert_eq!(
                read.overlaps(change),
                i == j || (i < 3 && j < 3 && (i == 0 || j == 0))
            );
        }
    }
}

#[test]
fn a_committed_batch_refreshes_the_list_and_only_the_matching_detail() {
    let t = Instant::now();
    let mut s = Store::<Scope<&str, u32>, u32, ()>::new(0);
    for key in [
        Scope::All("books"),
        Scope::One("books", 1),
        Scope::One("books", 2),
    ] {
        s.observe(key, Options::default(), t);
        let job = s.take_ready(t).unwrap();
        s.complete(job, Ok(0));
    }
    s.changed(
        &[Scope::One("books", 1), Scope::One("books", 1)],
        |key| [key.clone()],
        t,
    );
    let mut keys = Vec::new();
    while let Some(job) = s.take_ready(t) {
        keys.push(job.key().clone());
        s.complete(job, Ok(1));
    }
    assert_eq!(keys, vec![Scope::All("books"), Scope::One("books", 1)]);
}

#[test]
fn shuffled_completions_never_publish_another_key_or_regress_a_generation() {
    // Independent oracle: a read returns the key and the source version
    // captured at dispatch. Deliver these reads in arbitrary order.
    let t = Instant::now();
    let mut s = Store::<usize, (usize, u32), ()>::new(3);
    let mut versions = [0; 8];
    let mut views = (0..4)
        .map(|k| (s.observe(k, Options::default(), t), k, None))
        .collect::<Vec<_>>();
    let mut jobs = Vec::new();
    let mut displayed = std::collections::HashMap::new();
    let mut seed = 42_u64;
    let mut draw = |n: usize| {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        (seed >> 32) as usize % n
    };
    for step in 0..10_000 {
        let now = t + ms(step);
        let k = draw(versions.len());
        match draw(5) {
            0 => {
                versions[k] += 1;
                s.invalidate(|key| *key == k, now);
            }
            1 => {
                let i = draw(views.len());
                let (id, current, last) = &mut views[i];
                if s.switch(*id, k, now) {
                    *current = k;
                    *last = None;
                }
            }
            2 | 3 => {
                let due = s.next_deadline().is_some_and(|d| d <= now);
                let ready = s.ready_priority(now).is_some();
                let next = s.take_ready(now);
                assert_eq!(due, ready, "deadline at step {step}");
                assert_eq!(ready, next.is_some(), "dispatch at step {step}");
                if let Some(job) = next {
                    let key = *job.key();
                    assert!(!jobs.iter().any(|(_, k, _)| *k == key));
                    jobs.push((job, key, versions[key]));
                }
            }
            _ if !jobs.is_empty() => {
                let (job, key, v) = jobs.swap_remove(draw(jobs.len()));
                assert_eq!(s.complete_at(job, Ok((key, v)), now), versions[key] == v);
            }
            _ => {}
        }
        // A coalescing client only refreshes on notifications. It must agree
        // with a direct snapshot each time it processes the pending changes.
        let poll = step.is_multiple_of(7);
        if poll {
            for id in s.take_changed() {
                let snap = s.snapshot(id, now).unwrap();
                displayed.insert(id, (snap.data_revision, snap.phase));
            }
        }
        for (id, key, last) in &mut views {
            let snap = s.snapshot(*id, now).unwrap();
            if poll {
                let expected = (snap.data_revision, snap.phase);
                assert_eq!(displayed.get(id), Some(&expected), "step {step}");
            }
            if let Some(value) = snap.value {
                assert_eq!(value.0, *key);
                assert!(last.is_none_or(|v| v <= value.1));
                *last = Some(value.1);
            }
            if snap.phase == Phase::Idle {
                assert_eq!(*last, Some(versions[*key]));
            }
        }
    }
    let end = t + ms(10_000);
    for (job, key, v) in jobs {
        s.complete_at(job, Ok((key, v)), end);
    }
    while let Some(job) = s.take_ready(end) {
        let key = *job.key();
        s.complete_at(job, Ok((key, versions[key])), end);
    }
    for (id, key, _) in views {
        let value = s.snapshot(id, end).unwrap().value;
        assert_eq!(value.as_deref(), Some(&(key, versions[key])));
    }
}

#[test]
fn payload_compares_against_the_consumers_copy_even_after_skipped_notifications() {
    use whit_query::Payload;
    let t = Instant::now();
    let mut store = Search::new(0);
    let id = store.observe("r", Options::default(), t);
    assert_eq!(
        store.snapshot(id, t).unwrap().payload(None),
        Payload::Missing
    );
    let first = store.take_ready(t).unwrap();
    store.complete(first, Ok(1));
    let applied = store.snapshot(id, t).unwrap().data_revision;
    for n in 2..=4 {
        store.invalidate(|_| true, t);
        let job = store.take_ready(t).unwrap();
        store.complete(job, Ok(n));
    }
    assert_eq!(store.take_changed(), [id]);
    let last = store.snapshot(id, t).unwrap();
    assert_eq!(last.payload(applied), Payload::Updated(&4));
    assert_eq!(last.payload(last.data_revision), Payload::Unchanged);
    assert_eq!(last.payload(None), Payload::Updated(&4));
}

#[test]
fn prefetch_is_promoted_on_observation_and_inflight_reads_are_shared() {
    let t = Instant::now();
    let mut store = Search::new(3);
    assert!(store.prefetch("a", t));
    assert!(store.prefetch("b", t));
    assert!(!store.prefetch("b", t));
    let b = store.observe("b", Options::default(), t);
    assert!(!store.cancel_prefetch(&"b"));
    let first = store.take_ready(t).unwrap();
    assert_eq!(*first.key(), "b");
    store.complete(first, Ok(2));
    assert_eq!(store.snapshot(b, t).unwrap().value.as_deref(), Some(&2));
    store.invalidate(|k| *k == "b", t);
    let refresh = store.take_ready(t).unwrap();
    assert_eq!(*refresh.key(), "b");
    store.complete(refresh, Ok(2));
    let running = store.take_ready(t).unwrap();
    assert_eq!(*running.key(), "a");
    let a = store.observe("a", Options::default(), t);
    assert!(!store.cancel_prefetch(&"a"));
    assert!(!running.cancellation().load(Acquire));
    assert!(store.take_ready(t).is_none());
    store.complete(running, Ok(1));
    assert_eq!(store.snapshot(a, t).unwrap().value.as_deref(), Some(&1));
    assert!(!store.prefetch("a", t));
    assert!(store.next_deadline().is_none());
}

#[test]
fn an_inflight_prefetch_has_independent_demand_until_cancelled() {
    let t = Instant::now();
    let mut store = Search::new(2);
    assert!(store.prefetch("a", t));
    let job = store.take_ready(t).unwrap();
    let other = store.observe("b", Options::default(), t);
    store.unsubscribe(other);
    assert!(!job.cancellation().load(Acquire));
    assert!(store.cancel_prefetch(&"a"));
    assert!(!store.cancel_prefetch(&"a"));
    assert!(job.cancellation().load(Acquire));
    assert!(!store.complete(job, Err("interrupted")));
    assert!(store.next_deadline().is_none());
}

#[test]
fn prefetch_is_bounded_cancelable_and_warms_the_cache_without_notifications() {
    let t = Instant::now();
    assert!(!Search::new(0).prefetch("a", t));
    let mut store = Search::new(2);
    for k in ["a", "b", "c"] {
        assert!(store.prefetch(k, t));
    }
    assert!(!store.cancel_prefetch(&"a"));
    assert!(store.cancel_prefetch(&"b"));
    assert_eq!(store.next_deadline(), Some(t));
    store.set_paused(true);
    assert!(store.next_deadline().is_none());
    assert!(store.take_ready(t).is_none());
    store.set_paused(false);
    let job = store.take_ready(t).unwrap();
    assert_eq!(*job.key(), "c");
    store.complete(job, Ok(3));
    assert!(store.take_changed().is_empty());
    assert!(!store.prefetch("c", t));
    let view = store.observe("c", Options::default(), t);
    assert_eq!(store.snapshot(view, t).unwrap().value.as_deref(), Some(&3));
    assert!(store.take_ready(t).is_none());
}

#[test]
fn invalidated_speculation_does_not_retry_until_observed() {
    let t = Instant::now();
    let mut store = Search::new(1);
    store.prefetch("a", t);
    let job = store.take_ready(t).unwrap();
    store.invalidate(|_| true, t);
    assert!(!store.complete(job, Ok(1)));
    assert!(store.next_deadline().is_none());
    let id = store.observe("a", Options::default(), t);
    assert!(store.snapshot(id, t).unwrap().value.is_none());
    let job = store.take_ready(t).unwrap();
    store.complete(job, Ok(2));
    assert_eq!(store.snapshot(id, t).unwrap().value.as_deref(), Some(&2));
}

#[test]
fn continuous_writes_allow_progress_but_discard_fences_off_old_data() {
    let mut s = Search::new(1);
    let mut now = Instant::now();
    let id = s.observe("a", Options::default(), now);
    for n in 1..=50 {
        let job = s.take_ready(now).unwrap();
        s.invalidate(|_| true, now + ms(80));
        assert!(!job.cancellation().load(Acquire));
        now += ms(100);
        assert!(!s.complete_at(job, Ok(n), now));
        assert_eq!(s.last_read, Some(ms(100)));
        let state = s.snapshot(id, now).unwrap();
        assert_eq!(state.value.as_deref(), Some(&n));
        assert_eq!(state.phase, Phase::Queued);
    }
    let late = s.take_ready(now).unwrap();
    s.discard(now);
    assert!(late.cancellation().load(Acquire));
    assert!(!s.complete(late, Ok(51)));
    assert!(s.snapshot(id, now).unwrap().value.is_none());
}

fn observe_warm(s: &mut Search, key: &'static str, now: Instant) -> Observer {
    let id = s.observe(key, Options::default(), now);
    let job = s.take_ready(now).unwrap();
    assert_eq!(*job.key(), key);
    assert!(s.complete_at(job, Ok(0), now));
    id
}

#[test]
fn repeated_invalidations_cannot_starve_a_visible_refresh() {
    // B either waits from the start or becomes stale during A's first read.
    // During each read invalidate both keys together, A then B, or B then A.
    let schedules = 3_u32.pow(6);
    for schedule in 0..2 * schedules {
        let mut now = Instant::now();
        let mut s = Search::new(0);
        let views = ["a", "b"].map(|key| observe_warm(&mut s, key, now));
        let both_due = schedule < schedules;
        s.invalidate(|key| both_due || *key == "a", now);

        let mut choices = schedule % schedules;
        let mut job = s.take_ready(now).unwrap();
        for step in 1..=6 {
            let key = *job.key();
            now += ms(1);
            match choices % 3 {
                0 => s.invalidate(|_| true, now),
                order => {
                    let first = if order == 1 { "a" } else { "b" };
                    s.invalidate(|k| *k == first, now);
                    now += ms(1);
                    s.invalidate(|k| *k != first, now);
                }
            }
            choices /= 3;
            assert!(!s.complete_at(job, Ok(step), now));
            job = s.take_ready(now).unwrap();
            assert_ne!(*job.key(), key, "schedule {schedule}, step {step}");
        }

        // After writes stop, both observers must catch up in two completions.
        assert!(s.complete_at(job, Ok(7), now));
        let last = s.take_ready(now).unwrap();
        assert!(s.complete_at(last, Ok(7), now));
        assert!(s.take_ready(now).is_none());
        for id in views {
            assert_eq!(s.snapshot(id, now).unwrap().value.as_deref(), Some(&7));
        }
    }
}

#[test]
fn two_busy_workers_leave_the_next_turn_to_the_waiting_key() {
    let now = Instant::now();
    for finish_first in [true, false] {
        let mut s = Search::new(0);
        for key in ["a", "b", "c"] {
            observe_warm(&mut s, key, now);
        }

        // The clock never advances. Either worker may finish first.
        s.invalidate(|_| true, now);
        let a = s.take_ready(now).unwrap();
        let b = s.take_ready(now).unwrap();
        let started = [*a.key(), *b.key()];
        s.invalidate(|_| true, now);
        let (done, other) = if finish_first { (a, b) } else { (b, a) };
        assert!(!s.complete_at(done, Ok(1), now));
        let next = s.take_ready(now).unwrap();
        assert!(!started.contains(next.key()));
        assert!(!s.complete_at(other, Ok(1), now));
        assert!(s.complete_at(next, Ok(2), now));
    }
}

#[test]
fn a_visible_key_keeps_its_turn_when_observers_overlap() {
    let now = Instant::now();
    let mut s = Search::new(1);
    let [a, b] = ["a", "b"].map(|key| observe_warm(&mut s, key, now));
    s.invalidate(|_| true, now);
    let job = s.take_ready(now).unwrap();
    let (waiting, old) = if *job.key() == "a" {
        ("b", b)
    } else {
        ("a", a)
    };

    // The second view takes over before the first disappears.
    s.observe(waiting, Options::default(), now);
    s.unsubscribe(old);
    s.invalidate(|_| true, now);
    assert!(!s.complete_at(job, Ok(1), now));
    let next = s.take_ready(now).unwrap();
    assert_eq!(*next.key(), waiting);
    assert!(s.complete_at(next, Ok(2), now));
}

#[test]
fn a_cached_key_does_not_accumulate_turns_while_unobserved() {
    let now = Instant::now();
    let mut s = Search::new(1);
    let b = observe_warm(&mut s, "b", now);
    s.invalidate(|_| true, now);
    s.unsubscribe(b);

    observe_warm(&mut s, "a", now);
    s.invalidate(|_| true, now);
    observe_warm(&mut s, "c", now);
    s.observe("b", Options::default(), now);

    let next = s.take_ready(now).unwrap();
    assert_eq!(*next.key(), "a");
    assert!(s.complete_at(next, Ok(1), now));
}

#[test]
fn a_second_worker_prefers_a_key_already_waiting_at_the_first_dispatch() {
    let now = Instant::now();
    let mut s = Search::new(0);
    // C would win a tie with B by observation order.
    for key in ["a", "c", "b"] {
        observe_warm(&mut s, key, now);
    }
    s.invalidate(|key| *key != "c", now);
    let a = s.take_ready(now).unwrap();
    assert_eq!(*a.key(), "a");
    s.invalidate(|_| true, now);
    let b = s.take_ready(now).unwrap();
    assert_eq!(*b.key(), "b");
    assert!(!s.complete_at(a, Ok(1), now));
    let c = s.take_ready(now).unwrap();
    assert_eq!(*c.key(), "c");
    assert!(s.complete_at(b, Ok(2), now));
    assert!(s.complete_at(c, Ok(2), now));
    let retry = s.take_ready(now).unwrap();
    assert_eq!(*retry.key(), "a");
    assert!(s.complete_at(retry, Ok(2), now));
    assert!(s.take_ready(now).is_none());
}
