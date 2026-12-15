//! Shared admission for connected stores. Waiting never holds the store lock.
use std::sync::{Condvar, Mutex};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Priority {
    Input,
    Refresh,
    Prefetch,
}

#[derive(Default)]
struct State {
    running: usize,
    waiting: [usize; 3],
}

pub struct Scheduler {
    capacity: usize,
    state: Mutex<State>,
    ready: Condvar,
}

impl Default for Scheduler {
    fn default() -> Self {
        Self::new(4)
    }
}

pub struct Permit<'a>(&'a Scheduler);
impl Drop for Permit<'_> {
    fn drop(&mut self) {
        self.0.state.lock().unwrap().running -= 1;
        self.0.ready.notify_all();
    }
}

impl Scheduler {
    pub fn new(capacity: usize) -> Self {
        assert!(capacity > 0);
        Self {
            capacity,
            state: Mutex::default(),
            ready: Condvar::new(),
        }
    }

    /// A key change can promote a waiting refresh to input while capacity
    /// is reserved. Synchronize with the check before sleeping.
    pub fn demand_changed(&self) {
        let state = self.state.lock().unwrap();
        if state.waiting.iter().any(|n| *n > 0) {
            self.ready.notify_all();
        }
    }

    /// Recheck live demand before admission. Reserve one slot for input
    /// whenever the session supports more than one concurrent read.
    pub fn acquire(&self, demand: impl Fn() -> Option<Priority>) -> Option<Permit<'_>> {
        let mut state = self.state.lock().unwrap();
        loop {
            let Some(priority) = demand() else {
                self.ready.notify_all();
                return None;
            };
            let index = priority as usize;
            let limit = if index == 0 {
                self.capacity
            } else {
                (self.capacity - 1).max(1)
            };
            if state.running < limit && state.waiting[..index].iter().all(|n| *n == 0) {
                state.running += 1;
                return Some(Permit(self));
            }
            state.waiting[index] += 1;
            state = self.ready.wait(state).unwrap();
            state.waiting[index] -= 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;
    #[test]
    fn input_can_start_before_a_blocked_refresh() {
        let scheduler = Scheduler::new(2);
        let active = scheduler.acquire(|| Some(Priority::Refresh)).unwrap();
        std::thread::scope(|scope| {
            let (tx, rx) = mpsc::channel();
            let s = &scheduler;
            let other = scope.spawn(move || {
                let _guard = s
                    .acquire(|| {
                        tx.send(()).ok();
                        Some(Priority::Refresh)
                    })
                    .unwrap();
            });
            rx.recv_timeout(Duration::from_secs(2)).unwrap();
            let input = scheduler.acquire(|| Some(Priority::Input)).unwrap();
            assert!(!other.is_finished());
            drop(input);
            drop(active);
        });
    }
}
