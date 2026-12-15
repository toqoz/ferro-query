//! Account-scoped invalidation. A marker type names a logical collection.
//! Publish only after durable commit. No process-global subscription registry.
use std::{
    any::TypeId,
    collections::HashSet,
    sync::{Arc, Mutex, Weak},
};

#[derive(Default)]
pub struct Changes(HashSet<TypeId>);

impl Changes {
    pub fn mark<T: 'static>(&mut self) {
        self.0.insert(TypeId::of::<T>());
    }
}

struct Listener {
    reads: Vec<TypeId>,
    callback: Box<dyn Fn() + Send + Sync>,
}

/// Drop to stop future deliveries. An already dispatched callback may finish.
#[must_use = "keep this registration alive while observing changes"]
pub struct Registration {
    _listener: Arc<Listener>,
}

#[derive(Default, Clone)]
pub struct ChangeBus {
    listeners: Arc<Mutex<Vec<Weak<Listener>>>>,
}

impl ChangeBus {
    pub fn listen(
        &self,
        reads: &[TypeId],
        callback: impl Fn() + Send + Sync + 'static,
    ) -> Registration {
        let listener = Arc::new(Listener {
            reads: reads.to_vec(),
            callback: Box::new(callback),
        });
        let mut registry = self.listeners.lock().unwrap();
        registry.retain(|l| l.strong_count() != 0);
        registry.push(Arc::downgrade(&listener));
        Registration {
            _listener: listener,
        }
    }

    /// Run the write including its commit. Rollback and error paths never publish.
    pub fn commit<T, E>(&self, write: impl FnOnce(&mut Changes) -> Result<T, E>) -> Result<T, E> {
        let mut batch = Changes::default();
        let value = write(&mut batch)?;
        self.publish(batch);
        Ok(value)
    }

    pub fn changed<T: 'static>(&self) {
        let mut batch = Changes::default();
        batch.mark::<T>();
        self.publish(batch);
    }

    pub fn publish(&self, batch: Changes) {
        if batch.0.is_empty() {
            return;
        }
        // Keep callbacks outside the registry lock, including destructors of
        // captures that might themselves add or remove subscriptions.
        let listeners = self.listeners.lock().unwrap().clone();
        for listener in listeners.iter().filter_map(Weak::upgrade) {
            if listener.reads.iter().any(|id| batch.0.contains(id)) {
                (listener.callback)();
            }
        }
    }
}
