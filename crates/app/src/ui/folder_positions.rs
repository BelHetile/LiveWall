use std::collections::HashMap;

use crate::model::FolderId;

// This is solely an index into already-visible folder labels, never an authorization check.
pub(super) fn index(ids: impl Iterator<Item = FolderId>) -> HashMap<FolderId, usize> {
    let mut positions = HashMap::new();
    for (position, id) in ids.enumerate() {
        positions.entry(id).or_insert(position);
    }
    positions
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn five_thousand_wallpapers_do_not_rescan_the_folder_list() {
        let ids: Vec<_> = (1..=500).map(FolderId::from_u128).collect();
        let reads = Cell::new(0);
        let positions = index(ids.iter().chain(&ids).copied().inspect(|_| reads.set(reads.get() + 1)));
        for i in 0..5000 {
            let folder = ids[i % ids.len()];
            assert_eq!(positions.get(&folder).copied(), Some(i % ids.len()));
        }
        assert!(!positions.contains_key(&FolderId::nil()));
        assert_eq!(reads.get(), ids.len() * 2);
    }
}
