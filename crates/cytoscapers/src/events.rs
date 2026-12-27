//! Batched event delivery and RAII subscription guards for inspectors,
//! selection outlines, and view extensions.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashSet};
use std::rc::Rc;

use crate::edit::ChangeRecord;
use crate::history::DetachedBatchKey;
use crate::id::{ElementId, Revision};

/// Individual event emitted inside an ordered [`EventBatch`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GraphEvent {
    /// A graph edit batch or typed patch committed a new revision.
    Committed(ChangeRecord),
    /// Elements were reversibly detached into undo history.
    Detached {
        /// Key referencing the detached undo batch.
        key: DetachedBatchKey,
        /// Revision after detachment.
        revision: Revision,
        /// External IDs detached in reference order.
        removed_order: Vec<String>,
    },
    /// A detached batch was restored cleanly.
    Restored {
        /// Key that was restored.
        key: DetachedBatchKey,
        /// Revision after restoration.
        revision: Revision,
    },
    /// Selection set changed in a view.
    SelectionChanged {
        /// Newly selected elements in order.
        selected: Vec<ElementId>,
    },
    /// Keyboard focus changed in a view.
    FocusChanged {
        /// Newly focused element, or `None` when focus cleared.
        focused: Option<ElementId>,
    },
    /// Screen-reader status message emitted by an interaction (e.g. drag cancelled).
    Announcement {
        /// Polite live-region text for assistive technology.
        text: String,
    },
}

/// Ordered slice of events delivered once per transaction boundary after mutable
/// graph borrows have been released.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EventBatch {
    events: Vec<GraphEvent>,
}

impl EventBatch {
    /// Creates an empty event batch.
    pub fn new() -> Self {
        Self::default()
    }

    /// Appends an event to the batch.
    pub fn push(&mut self, event: GraphEvent) {
        self.events.push(event);
    }

    /// Events in exact emission order.
    #[inline]
    pub fn events(&self) -> &[GraphEvent] {
        &self.events
    }

    /// Returns `true` when the batch contains no events.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }
}

type ListenerFn = Box<dyn FnMut(&EventBatch)>;

#[derive(Default)]
struct BusInner {
    next_id: u64,
    listeners: BTreeMap<u64, ListenerFn>,
    unsubscribed: HashSet<u64>,
}

/// Owned subscription guard that detaches its listener automatically on `Drop`
/// or explicit [`Self::unsubscribe`].
pub struct SubscriptionGuard {
    id: u64,
    inner: Rc<RefCell<BusInner>>,
    active: bool,
}

impl SubscriptionGuard {
    /// Explicitly detaches this subscription (idempotent).
    pub fn unsubscribe(&mut self) {
        if !self.active {
            return;
        }
        self.active = false;
        let mut inner = self.inner.borrow_mut();
        inner.listeners.remove(&self.id);
        inner.unsubscribed.insert(self.id);
    }

    /// Returns `true` while the subscription is still active.
    #[inline]
    pub const fn is_active(&self) -> bool {
        self.active
    }
}

impl Drop for SubscriptionGuard {
    fn drop(&mut self) {
        self.unsubscribe();
    }
}

/// Ordered post-commit event dispatcher with leak-free [`SubscriptionGuard`]s.
#[derive(Clone, Default)]
pub struct EventDispatcher {
    inner: Rc<RefCell<BusInner>>,
}

impl EventDispatcher {
    /// Creates a new event dispatcher with zero subscribers.
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a subscriber and returns an owned [`SubscriptionGuard`].
    /// Dropping the guard prevents any further deliveries.
    pub fn subscribe(&self, callback: impl FnMut(&EventBatch) + 'static) -> SubscriptionGuard {
        let mut inner = self.inner.borrow_mut();
        inner.next_id += 1;
        let id = inner.next_id;
        inner.listeners.insert(id, Box::new(callback));
        SubscriptionGuard {
            id,
            inner: Rc::clone(&self.inner),
            active: true,
        }
    }

    /// Number of currently active subscribers.
    pub fn subscriber_count(&self) -> usize {
        self.inner.borrow().listeners.len()
    }

    /// Publishes one ordered [`EventBatch`] to all active subscribers.
    ///
    /// Takes listener keys first and invokes each callback without holding a
    /// long-lived borrow of the subscriber map, so callbacks can safely drop
    /// subscriptions or queue follow-up edits without panicking.
    pub fn publish(&self, batch: &EventBatch) {
        if batch.is_empty() {
            return;
        }
        let ids: Vec<u64> = self.inner.borrow().listeners.keys().copied().collect();
        for id in ids {
            let cb_opt = self.inner.borrow_mut().listeners.remove(&id);
            if let Some(mut cb) = cb_opt {
                cb(batch);
                let mut inner = self.inner.borrow_mut();
                if !inner.unsubscribed.remove(&id) {
                    inner.listeners.insert(id, cb);
                }
            }
        }
    }
}
