//! A value an object shares with the `*Async` calls made on it (#2288).
//!
//! A handle, a field handle and each call that was handed one hold the value
//! together. `close()` lets go of the object's own hold only, so a call made
//! before it still runs on the value, and the value is freed when the last
//! holder lets go: at `close()` when no call holds it, or else when the last
//! such call has settled. The Node addon keeps the same rule with an `Arc`
//! (ADR-0006: one contract on both hosts).

use std::cell::{Cell, Ref, RefCell, RefMut};
use std::rc::Rc;

/// One hold on a shared value: an object's, or a call's.
pub(crate) struct Held<T> {
    shared: Rc<Holders<T>>,
    /// Whether this one still holds the value: `false` once it let go.
    holding: Cell<bool>,
}

/// The value and how many holders still hold it.
struct Holders<T> {
    /// `None` once the last holder let go.
    value: RefCell<Option<T>>,
    holders: Cell<usize>,
}

impl<T> Held<T> {
    /// The one hold on `value`.
    pub(crate) fn new(value: T) -> Self {
        Self {
            shared: Rc::new(Holders {
                value: RefCell::new(Some(value)),
                holders: Cell::new(1),
            }),
            holding: Cell::new(true),
        }
    }

    /// The value, or `None` once this holder let go.
    pub(crate) fn get(&self) -> Option<Ref<'_, T>> {
        if !self.holding.get() {
            return None;
        }
        Ref::filter_map(self.shared.value.borrow(), Option::as_ref).ok()
    }

    /// The value for writing, or `None` once this holder let go. Every holder
    /// sees the write.
    pub(crate) fn get_mut(&self) -> Option<RefMut<'_, T>> {
        if !self.holding.get() {
            return None;
        }
        RefMut::filter_map(self.shared.value.borrow_mut(), Option::as_mut).ok()
    }

    /// Whether another holder holds the value too: a call that has not
    /// settled (#2329).
    pub(crate) fn is_shared(&self) -> bool {
        self.shared.holders.get() > 1
    }

    /// Another hold on the value, for a call; `None` once this holder let go.
    pub(crate) fn share(&self) -> Option<Self> {
        if !self.holding.get() {
            return None;
        }
        self.shared.holders.set(self.shared.holders.get() + 1);
        Some(Self {
            shared: Rc::clone(&self.shared),
            holding: Cell::new(true),
        })
    }

    /// Let go of this hold, freeing the value when it was the last. Harmless
    /// twice.
    pub(crate) fn release(&self) {
        if !self.holding.replace(false) {
            return;
        }
        let left = self.shared.holders.get() - 1;
        self.shared.holders.set(left);
        if left == 0 {
            // Taken out first and dropped after the borrow ends. A borrow
            // still alive (a caller's getter that closed the object while a
            // method read it) leaves the value for the last `Rc` to drop.
            let value = self
                .shared
                .value
                .try_borrow_mut()
                .ok()
                .and_then(|mut v| v.take());
            drop(value);
        }
    }
}

impl<T> Drop for Held<T> {
    fn drop(&mut self) {
        self.release();
    }
}

impl<T> std::fmt::Debug for Held<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Held")
            .field("holding", &self.holding.get())
            .field("holders", &self.shared.holders.get())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::Held;
    use std::cell::Cell;
    use std::rc::Rc;

    /// Counts its own drop.
    struct Counted(Rc<Cell<u32>>);

    impl Drop for Counted {
        fn drop(&mut self) {
            self.0.set(self.0.get() + 1);
        }
    }

    #[test]
    fn a_release_with_no_call_frees_the_value_at_once() {
        let dropped = Rc::new(Cell::new(0));
        let held = Held::new(Counted(Rc::clone(&dropped)));
        held.release();
        assert_eq!(dropped.get(), 1);
        assert!(held.get().is_none());
        assert!(held.share().is_none());
        held.release();
        drop(held);
        assert_eq!(dropped.get(), 1);
    }

    #[test]
    fn a_call_keeps_the_value_until_it_lets_go() {
        let dropped = Rc::new(Cell::new(0));
        let held = Held::new(Counted(Rc::clone(&dropped)));
        let call = held.share().expect("an open holder shares");
        held.release();
        assert!(held.get().is_none(), "the object let go");
        assert!(call.get().is_some(), "the call still holds it");
        assert_eq!(dropped.get(), 0);
        drop(call);
        assert_eq!(dropped.get(), 1, "freed by the last holder");
        drop(held);
        assert_eq!(dropped.get(), 1);
    }

    #[test]
    fn a_hold_is_shared_while_a_call_holds_it() {
        let held = Held::new(1);
        assert!(!held.is_shared());
        let call = held.share().expect("an open holder shares");
        assert!(held.is_shared());
        assert!(call.is_shared());
        drop(call);
        assert!(!held.is_shared(), "the call let go");
    }

    #[test]
    fn a_write_is_seen_by_every_holder() {
        let held = Held::new(1);
        let call = held.share().expect("an open holder shares");
        *held.get_mut().expect("held") = 2;
        assert_eq!(*call.get().expect("held"), 2);
    }

    #[test]
    fn a_release_under_a_borrow_leaves_the_value_for_the_last_drop() {
        let dropped = Rc::new(Cell::new(0));
        let held = Held::new(Counted(Rc::clone(&dropped)));
        let reading = held.get().expect("held");
        held.release();
        assert_eq!(dropped.get(), 0, "still borrowed");
        drop(reading);
        drop(held);
        assert_eq!(dropped.get(), 1);
    }
}
