use std::path::Path;
use std::time::SystemTime;

pub(super) type Size = (Option<SystemTime>, u64);

pub(super) fn measure(path: &Path, directory_bytes: impl FnOnce(&Path) -> u64) -> Size {
    let Ok(stat) = std::fs::symlink_metadata(path) else { return (None, 0) };
    // A rewritten file can keep its timestamp, and editing a child does not touch its directory's timestamp.
    (stat.modified().ok(), if stat.is_dir() { directory_bytes(path) } else { stat.len() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn rechecks_count_current_bytes_even_with_an_unchanged_timestamp() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("asset");
        fs::write(&file, [1]).unwrap();
        let timestamp = fs::metadata(&file).unwrap().modified().unwrap();
        let bytes = |dir: &Path| fs::metadata(dir.join("asset")).unwrap().len();
        let initial_dir = measure(temp.path(), bytes);
        assert_eq!(initial_dir.1, 1);
        assert_eq!(measure(&file, |_| unreachable!()), (Some(timestamp), 1));

        fs::write(&file, [2; 17]).unwrap();
        fs::File::options().write(true).open(&file).unwrap().set_modified(timestamp).unwrap();
        assert_eq!(measure(&file, |_| unreachable!()), (Some(timestamp), 17));
        assert_eq!(measure(temp.path(), bytes), (initial_dir.0, 17));
    }
}
