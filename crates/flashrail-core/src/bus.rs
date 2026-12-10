//! Change events: the brain saying "this changed" to whoever draws it.
//!
//! An event names a fact that changed (the registry was rebuilt, a setting
//! moved, a card is waiting), never a request to do something. A request is a
//! call: an intent sent as an event dies silently where nobody listens.
//!
//! Each event is a type implementing [`Event`], declared beside the module
//! that publishes it. [`Bus::publish`] calls every subscriber of that type on
//! the publishing thread, with no lock held, from a snapshot of the
//! subscribers taken under the lock, so a subscriber may subscribe or drop its
//! own subscription from inside its callback. A callback is meant to write a
//! slot and wake its reader, nothing more.

use std::any::{Any, TypeId};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};

use serde::Serialize;

/// A change the brain announces.
pub trait Event: 'static {
    /// The name the v0.4.8 front end heard it under, kept so payload goldens match.
    const NAME: &'static str;
    type Payload: Serialize + Clone + Send + Sync + 'static;
}

type Callback = Arc<dyn Fn(&(dyn Any + Send + Sync)) + Send + Sync>;

#[derive(Default)]
struct Inner {
    next: AtomicU64,
    subscribers: Mutex<HashMap<TypeId, Vec<(u64, Callback)>>>,
}

/// The publish and subscribe point. One per [`crate::core::Core`].
#[derive(Default, Clone)]
pub struct Bus {
    inner: Arc<Inner>,
}

/// A live subscription. Dropping it unsubscribes.
#[must_use = "dropping a subscription unsubscribes at once"]
pub struct Subscription {
    inner: Weak<Inner>,
    kind: TypeId,
    id: u64,
}

impl Bus {
    pub fn new() -> Bus {
        Bus::default()
    }

    /// Tells every subscriber of `E`, on this thread, with no lock held.
    pub fn publish<E: Event>(&self, payload: E::Payload) {
        let snapshot: Vec<Callback> = self
            .inner
            .subscribers
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&TypeId::of::<E>())
            .map(|list| list.iter().map(|(_, f)| f.clone()).collect())
            .unwrap_or_default();
        for callback in snapshot {
            callback(&payload);
        }
    }

    /// Calls `f` with every later payload of `E` until the subscription is dropped.
    pub fn subscribe<E: Event>(
        &self,
        f: impl Fn(&E::Payload) + Send + Sync + 'static,
    ) -> Subscription {
        let id = self.inner.next.fetch_add(1, Ordering::Relaxed);
        let callback: Callback = Arc::new(move |payload| {
            if let Some(payload) = payload.downcast_ref::<E::Payload>() {
                f(payload);
            }
        });
        self.inner
            .subscribers
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .entry(TypeId::of::<E>())
            .or_default()
            .push((id, callback));
        Subscription {
            inner: Arc::downgrade(&self.inner),
            kind: TypeId::of::<E>(),
            id,
        }
    }

    /// How many subscriptions to `E` are live.
    pub fn subscribers<E: Event>(&self) -> usize {
        self.inner
            .subscribers
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&TypeId::of::<E>())
            .map_or(0, Vec::len)
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        let Some(inner) = self.inner.upgrade() else {
            return;
        };
        let mut subscribers = inner.subscribers.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(list) = subscribers.get_mut(&self.kind) {
            list.retain(|(id, _)| *id != self.id);
        }
    }
}
