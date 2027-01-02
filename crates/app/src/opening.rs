//! What `LiveWall` tells the user when its folder cannot be used as it is at the start.
use std::io;
use std::path::{Path, PathBuf};

use crate::i18n::{Strings, text};

/// `LiveWall` cannot run. Nothing in its folder was changed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    FolderAway(PathBuf),
    MediaAway(PathBuf),
    InUse,
    Storage { folder: PathBuf, reason: String },
    Start(String),
}

/// `LiveWall` runs, but not with everything it had before.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Notice {
    /// `copy` is the damaged file, `folder` the one that still has the wallpaper files.
    LibraryLost {
        copy: Option<PathBuf>,
        folder: PathBuf,
    },
    SettingsLost {
        copy: PathBuf,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Words {
    pub title: String,
    pub text: String,
}

fn words(strings: &Strings, title: &str, body: &str, values: &[&str]) -> Words {
    let values: Vec<_> = values.iter().map(|value| text(*value)).collect();
    Words { title: strings.get(title), text: strings.format(body, &values) }
}

impl Refusal {
    /// Errors of the storage reach the start as `io::Error`, a refusal may be inside.
    pub fn storage(folder: &Path, error: io::Error) -> Self {
        let reason = error.to_string();
        error
            .into_inner()
            .and_then(|inner| inner.downcast::<Self>().ok())
            .map_or_else(|| Self::Storage { folder: folder.to_path_buf(), reason }, |refusal| *refusal)
    }

    pub fn words(&self, strings: &Strings) -> Words {
        match self {
            Self::FolderAway(folder) => words(
                strings,
                "The LiveWall folder is not available",
                "LiveWall keeps its library in “%@”, and this folder is not there now. Connect the disk it is on, then try again.",
                &[&folder.to_string_lossy()],
            ),
            Self::MediaAway(folder) => words(
                strings,
                "The wallpapers are not available",
                "Your wallpapers are in “%@”, and this folder is not there now. Connect the disk it is on, then try again.",
                &[&folder.to_string_lossy()],
            ),
            Self::InUse => words(
                strings,
                "LiveWall is already open",
                "Another copy of LiveWall is using the library. Quit it, then try again.",
                &[],
            ),
            Self::Storage { folder, reason } => words(
                strings,
                "LiveWall can't open its library",
                "The library is in “%1$@”. Nothing was deleted. Check that you can open and change this folder, or put back a backup of it, then try again. Details: %2$@",
                &[&folder.to_string_lossy(), reason],
            ),
            Self::Start(reason) => words(
                strings,
                "LiveWall can't start",
                "Your library was not changed. Try again. If that does not help, restart your Mac. Details: %@",
                &[reason],
            ),
        }
    }
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::FolderAway(folder) => write!(formatter, "the data folder {} is not there", folder.display()),
            Self::MediaAway(folder) => write!(formatter, "the media folder {} is not there", folder.display()),
            Self::InUse => formatter.write_str("another process is using the data folder"),
            Self::Storage { folder, reason } => write!(formatter, "cannot use {}: {reason}", folder.display()),
            Self::Start(reason) => formatter.write_str(reason),
        }
    }
}

impl std::error::Error for Refusal {}

impl From<Refusal> for io::Error {
    fn from(refusal: Refusal) -> Self {
        Self::other(refusal)
    }
}

impl Notice {
    /// Nothing to tell when there was no library before.
    pub(crate) fn library(copy: Option<PathBuf>, had_library: bool, folder: &Path) -> Option<Self> {
        (copy.is_some() || had_library).then(|| Self::LibraryLost { copy, folder: folder.to_path_buf() })
    }

    pub fn words(&self, strings: &Strings) -> Words {
        match self {
            Self::LibraryLost { copy: Some(copy), folder } => words(
                strings,
                "The library file was damaged",
                "LiveWall started with an empty library. The damaged file was kept as “%1$@”. Your wallpaper files are still in “%2$@”. To add them again, copy them to another folder first.",
                &[&copy.to_string_lossy(), &folder.to_string_lossy()],
            ),
            Self::LibraryLost { copy: None, folder } => words(
                strings,
                "The library file is missing",
                "LiveWall started with an empty library. Your wallpaper files are still in “%@”. If you have a backup of “library.json”, quit LiveWall and put it there. To add the files again, copy them to another folder first.",
                &[&folder.to_string_lossy()],
            ),
            Self::SettingsLost { copy } => words(
                strings,
                "The settings file was damaged",
                "LiveWall started with the default settings. The damaged file was kept as “%@”.",
                &[&copy.to_string_lossy()],
            ),
        }
    }
}

/// The place a link on the way to `path` leads to when nothing is there, as with a disk that is not connected.
pub fn missing_target(path: &Path) -> Option<PathBuf> {
    missing_target_with(path, |path| std::fs::read_link(path).ok(), Path::exists)
}

fn missing_target_with(
    path: &Path,
    link: impl Fn(&Path) -> Option<PathBuf>,
    exists: impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    path.ancestors().find_map(|place| {
        let target = link(place).filter(|_| !exists(place))?;
        let target = place.parent().map_or_else(|| target.clone(), |parent| parent.join(&target));
        Some(
            path.strip_prefix(place)
                .ok()
                .filter(|rest| !rest.as_os_str().is_empty())
                .map_or_else(|| target.clone(), |rest| target.join(rest)),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Language;

    #[test]
    fn every_refusal_names_the_place_and_the_way_out() {
        let folder = PathBuf::from("/Volumes/Disk/LiveWall");
        for strings in [Strings::new(Language::En), Strings::new(Language::Ru)] {
            for refusal in [
                Refusal::FolderAway(folder.clone()),
                Refusal::MediaAway(folder.clone()),
                Refusal::Storage { folder: folder.clone(), reason: "no space".into() },
            ] {
                let words = refusal.words(&strings);
                assert!(words.text.contains("/Volumes/Disk/LiveWall") && !words.text.contains('%'), "{words:?}");
                assert!(!words.title.is_empty());
            }
            assert!(Refusal::Start("no memory".into()).words(&strings).text.contains("no memory"));
            assert!(!Refusal::InUse.words(&strings).text.is_empty());
        }
    }

    #[test]
    fn a_refusal_survives_the_way_through_an_io_error() {
        let folder = Path::new("/data");
        let away = Refusal::MediaAway("/Volumes/Disk".into());
        assert_eq!(Refusal::storage(folder, away.clone().into()), away);
        let plain = Refusal::storage(folder, io::Error::other("bad marker"));
        assert_eq!(plain, Refusal::Storage { folder: folder.into(), reason: "bad marker".into() });
    }

    #[test]
    fn an_empty_library_is_only_silent_when_there_was_none() {
        let folder = Path::new("/data");
        assert_eq!(Notice::library(None, false, folder), None);
        for notice in [Notice::library(None, true, folder), Notice::library(Some("/data/copy".into()), false, folder)] {
            let notice = notice.expect("the user has to know");
            for language in [Language::En, Language::Ru] {
                let words = notice.words(&Strings::new(language));
                assert!(words.text.contains("/data") && !words.text.contains('%'), "{words:?}");
            }
        }
    }

    #[test]
    fn a_link_to_a_disk_that_is_away_is_told_from_a_folder_that_is_new() {
        let link = |path: &Path| (path == Path::new("/home/LiveWall")).then(|| PathBuf::from("/Volumes/Disk/LiveWall"));
        let base = Path::new("/home/LiveWall");
        assert_eq!(missing_target_with(base, link, |_| false), Some("/Volumes/Disk/LiveWall".into()));
        assert_eq!(missing_target_with(base, link, |_| true), None);
        assert_eq!(missing_target_with(base, |_| None, |_| false), None, "the first start");
        let inner = Path::new("/home/LiveWall/inner");
        assert_eq!(missing_target_with(inner, link, |_| false), Some("/Volumes/Disk/LiveWall/inner".into()));
        let relative = |path: &Path| (path == base).then(|| PathBuf::from("Moved"));
        assert_eq!(missing_target_with(base, relative, |_| false), Some("/home/Moved".into()));
    }
}
