use std::collections::BTreeMap;

/// One empty dictionary is also how macOS temporarily reports an unavailable picture.
/// Do not retire a recovery record on that observation, even after sending the original.
#[derive(Default)]
pub(super) struct EmptyReadbacks(BTreeMap<String, u32>);

impl EmptyReadbacks {
    pub(super) fn confirmed(&mut self, surface: &str, display: u32, empty: bool) -> bool {
        if !empty {
            self.forget(surface);
            return true;
        }
        if self.0.get(surface) == Some(&display) {
            true
        } else {
            self.0.insert(surface.to_owned(), display);
            false
        }
    }

    pub(super) fn forget(&mut self, surface: &str) {
        self.0.remove(surface);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_empty_read_after_a_setter_or_a_display_change_is_not_restoration() {
        let mut read = EmptyReadbacks::default();
        assert!(!read.confirmed("a", 1, true));
        assert!(read.confirmed("a", 1, false));
        assert!(!read.confirmed("a", 1, true));
        assert!(!read.confirmed("b", 1, true));
        assert!(read.confirmed("a", 1, true));
        assert!(!read.confirmed("a", 2, true));
        read.forget("a");
        assert!(!read.confirmed("a", 2, true));
        assert!(read.confirmed("a", 2, true));
    }
}
