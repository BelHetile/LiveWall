//! Native operations run only when the inputs used to construct a control change.
use std::cell::RefCell;

pub(crate) struct Revision<K>(RefCell<Option<K>>);

impl<K> Default for Revision<K> {
    fn default() -> Self {
        Self(RefCell::new(None))
    }
}

impl<K: PartialEq> Revision<K> {
    pub fn clear(&self) {
        self.0.borrow_mut().take();
    }

    pub fn changed(&self, key: K, apply: impl FnOnce()) {
        if self.0.borrow().as_ref() == Some(&key) {
            return;
        }
        apply();
        *self.0.borrow_mut() = Some(key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn unchanged_refreshes_do_not_reconstruct_controls() {
        let control = Revision::default();
        let rebuilds = Cell::new(0);
        let update = |key| control.changed(key, || rebuilds.set(rebuilds.get() + 1));
        for _ in 0..500 {
            update((0, false));
        }
        assert_eq!(rebuilds.get(), 1);
        update((1, false));
        update((1, false));
        assert_eq!(rebuilds.get(), 2);
        control.clear();
        update((1, false));
        assert_eq!(rebuilds.get(), 3);
    }
}
