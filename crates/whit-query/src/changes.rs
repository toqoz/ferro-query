//! Account-scoped invalidation. A marker type names a logical collection.
//! Publish only after durable commit. No process-global subscription registry.
use std::{
    any::{Any, TypeId},
    cell::RefCell,
    collections::{HashMap, HashSet},
    hash::Hash,
    sync::{Arc, Mutex, Weak, atomic::AtomicBool},
};

/// Fix the ID type for a collection at compile time.
pub trait Collection: 'static {
    type Id: Eq + Hash + Send + Sync + 'static;
}

/// The collection markers declared on a generated store or command.
pub trait Reads {
    fn reads() -> Vec<TypeId>;
}
pub trait Writes {
    fn writes() -> Vec<TypeId>;
}

#[derive(Default)]
pub struct Changes {
    global: bool,
    all: HashSet<TypeId>,
    items: HashMap<TypeId, Box<dyn Any + Send + Sync>>,
}

impl Changes {
    /// Invalidate every collection when an external source cannot narrow the batch.
    pub fn mark_all(&mut self) {
        self.global = true;
    }
    pub fn includes_type(&self, id: TypeId) -> bool {
        self.global || self.all.contains(&id)
    }
    pub fn mark_type(&mut self, id: TypeId) {
        self.all.insert(id);
    }
    pub fn mark<T: 'static>(&mut self) {
        self.all.insert(TypeId::of::<T>());
    }

    pub fn mark_item<T: Collection>(&mut self, id: T::Id) {
        self.items
            .entry(TypeId::of::<T>())
            .or_insert_with(|| Box::new(HashSet::<T::Id>::new()))
            .downcast_mut::<HashSet<T::Id>>()
            .unwrap()
            .insert(id);
    }

    pub fn affects<T: Collection>(&self, id: &T::Id) -> bool {
        self.global
            || self.all.contains(&TypeId::of::<T>())
            || self
                .items
                .get(&TypeId::of::<T>())
                .is_some_and(|ids| ids.downcast_ref::<HashSet<T::Id>>().unwrap().contains(id))
    }
}

struct Listener {
    reads: Vec<TypeId>,
    callback: Box<dyn Fn(&Changes) + Send + Sync>,
}

type Registry = Mutex<Vec<Weak<Listener>>>;

/// Drop to stop future deliveries. An already dispatched callback may finish.
#[must_use = "keep this registration alive while observing changes"]
pub struct Registration {
    _listener: Arc<Listener>,
    session: Weak<Registry>,
}

/// Identity and cancellation of the synchronous reader on this worker.
/// Adapters can discover dependencies even through ordinary helper functions.
/// There is no registry of readers across threads or sessions.
#[derive(Clone)]
pub struct ReadScope {
    pub store: TypeId,
    pub cancellation: Arc<AtomicBool>,
    session: Weak<Registry>,
}

thread_local! {
    static CURRENT: RefCell<Option<ReadScope>> = const { RefCell::new(None) };
}

impl ReadScope {
    pub fn current() -> Option<Self> {
        CURRENT.with_borrow(Clone::clone)
    }

    pub fn connected_to(&self, bus: &ChangeBus) -> bool {
        self.session.ptr_eq(&Arc::downgrade(&bus.listeners))
    }

    #[doc(hidden)]
    pub fn for_store<S: 'static>(
        registration: Option<&Registration>,
        cancellation: Arc<AtomicBool>,
    ) -> Self {
        Self {
            store: TypeId::of::<S>(),
            cancellation,
            session: registration.map(|r| r.session.clone()).unwrap_or_default(),
        }
    }

    /// Restore the outer reader on return or unwind. When dispatching to a
    /// different thread, explicitly carry the scope and run the work there.
    pub fn run<T>(self, read: impl FnOnce() -> T) -> T {
        struct Restore(Option<ReadScope>);
        impl Drop for Restore {
            fn drop(&mut self) {
                CURRENT.set(self.0.take());
            }
        }
        let _restore = Restore(CURRENT.replace(Some(self)));
        read()
    }
}

#[derive(Default, Clone)]
pub struct ChangeBus {
    scheduler: Arc<crate::scheduler::Scheduler>,
    listeners: Arc<Registry>,
}

impl ChangeBus {
    pub fn with_capacity(readers: usize) -> Self {
        Self {
            scheduler: Arc::new(crate::scheduler::Scheduler::new(readers)),
            ..Self::default()
        }
    }
    pub fn scheduler(&self) -> Arc<crate::scheduler::Scheduler> {
        self.scheduler.clone()
    }
    pub fn listen(
        &self,
        reads: &[TypeId],
        callback: impl Fn() + Send + Sync + 'static,
    ) -> Registration {
        self.listen_batch(reads, move |_| callback())
    }

    pub fn listen_batch(
        &self,
        reads: &[TypeId],
        callback: impl Fn(&Changes) + Send + Sync + 'static,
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
            session: Arc::downgrade(&self.listeners),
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
        if !batch.global && batch.all.is_empty() && batch.items.is_empty() {
            return;
        }
        // Keep callbacks outside the registry lock, including destructors of
        // captures that might themselves add or remove subscriptions.
        let listeners = self.listeners.lock().unwrap().clone();
        for listener in listeners.iter().filter_map(Weak::upgrade) {
            if batch.global
                || listener
                    .reads
                    .iter()
                    .any(|id| batch.all.contains(id) || batch.items.contains_key(id))
            {
                (listener.callback)(&batch);
            }
        }
    }
}
