//! The pictures 2.3.0 left in the `Stills` folder. Their names are hashes and nothing says which wallpaper they were
//! made from, but the wallpaper itself still leads to the names it had.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Fate {
    Remove,
    /// The wallpaper it was made from has to stay where it is until the desktop shows something else.
    Wait,
    LeaveAlone,
}

/// `shown` tells whether a desktop has this picture now, if that is known. `leaving` is a picture of a wallpaper that is
/// about to be deleted or hidden.
pub(crate) fn fate(shown: Option<bool>, leaving: bool) -> Fate {
    match (shown, leaving) {
        (Some(false), _) => Fate::Remove,
        (_, true) => Fate::Wait,
        (_, false) => Fate::LeaveAlone,
    }
}

/// Only files named like the pictures of this app are its own.
pub(crate) fn is_still(name: &str) -> bool {
    name.strip_suffix(".png").is_some_and(|stem| {
        stem.len() == 64 && stem.bytes().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_old_picture_holds_back_only_the_wallpaper_it_was_made_from() {
        assert_eq!(fate(Some(true), true), Fate::Wait);
        assert_eq!(fate(None, true), Fate::Wait);
        assert_eq!(fate(Some(true), false), Fate::LeaveAlone);
        assert_eq!(fate(None, false), Fate::LeaveAlone);
    }

    #[test]
    fn an_old_picture_no_desktop_shows_goes_whoever_made_it() {
        assert_eq!(fate(Some(false), true), Fate::Remove);
        assert_eq!(fate(Some(false), false), Fate::Remove);
    }

    #[test]
    fn files_with_other_names_are_not_taken_for_pictures_of_livewall() {
        assert!(is_still(&format!("{}.png", "0a".repeat(32))));
        let names = ["privacy-hold.png".to_owned(), "holiday.png".to_owned(), format!("{}.jpg", "a".repeat(64))];
        assert!(names.iter().all(|name| !is_still(name)));
        assert!(!is_still(&format!("{}.png", "G".repeat(64))));
        assert!(!is_still(&format!("{}.png", "a".repeat(63))));
    }
}
