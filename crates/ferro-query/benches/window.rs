//! Same source, navigation sequence, and owned output on both paths.
//! This measures host-side scheduling overhead, excluding database and FFI time.
use ferro_query::{
    paging::{Pager, Request, Viewport},
    window::Window,
};
use std::{hint::black_box, num::NonZeroUsize, time::Instant};

fn load(q: &Request<(), u32>) -> Window<u32> {
    let cursor = q.anchor.unwrap_or_default();
    q.collect((0..cursor).rev(), cursor..10_000)
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Stats {
    reads: usize,
    rows: usize,
    checksum: u64,
}
impl Stats {
    fn visit(&mut self, w: &Window<u32>) {
        self.reads += 1;
        self.rows += w.items.len();
        self.checksum += u64::from(w.items[0]);
        black_box(w);
    }
}

fn manual() -> Stats {
    let mut stats = Stats::default();
    let mut q = Request {
        filter: (),
        anchor: None,
        limit: NonZeroUsize::new(250).unwrap(),
    };
    let mut window = load(&q);
    stats.visit(&window);
    for visible in 0..10_000 {
        let index = window.items.binary_search(&visible).unwrap();
        if window.has_after && window.items.len() - index - 1 <= 15 {
            q.anchor = Some(visible);
            window = load(&q);
            stats.visit(&window);
        }
    }
    stats
}

fn managed() -> Stats {
    let mut stats = Stats::default();
    let mut pages = Pager::<(), u32, u32, ()>::new(250.try_into().unwrap(), 15, 0, |r| *r);
    let now = Instant::now();
    let id = pages.observe((), None, now);
    let mut snapshot = pages.snapshot(id, now).unwrap();
    for visible in 0..10_000 {
        let window = snapshot.value.as_ref();
        let needs_read = window.is_none() || snapshot.previous;
        if needs_read {
            let job = pages.take_ready(now).unwrap();
            let value = load(job.key());
            stats.visit(&value);
            assert!(pages.complete(job, Ok(value)));
            snapshot = pages.snapshot(id, now).unwrap();
        }
        let index = snapshot
            .value
            .as_ref()
            .unwrap()
            .items
            .binary_search(&visible)
            .unwrap();
        if pages.visible(id, snapshot.data_revision.unwrap(), index..index + 1, now)
            == Viewport::Shifted
        {
            snapshot = pages.snapshot(id, now).unwrap();
        }
    }
    pages.unsubscribe(id);
    stats
}

fn time(f: fn() -> Stats) -> u128 {
    let start = Instant::now();
    black_box(f());
    start.elapsed().as_nanos()
}

fn main() {
    let expected = manual();
    assert_eq!(managed(), expected);
    println!("10,000 viewport reports per run, {expected:?}");
    let mut samples = [Vec::new(), Vec::new()];
    let fns: [fn() -> Stats; 2] = [manual, managed];
    for i in 0..110 {
        for index in [i % 2, 1 - i % 2] {
            let elapsed = time(fns[index]);
            if i >= 10 {
                samples[index].push(elapsed);
            }
        }
    }
    for (name, mut times) in ["manual", "pager"].into_iter().zip(samples) {
        times.sort_unstable();
        println!(
            "{name}: p50 {} us, p95 {} us, p99 {} us per run",
            times[49] / 1000,
            times[94] / 1000,
            times[98] / 1000
        );
    }
}
