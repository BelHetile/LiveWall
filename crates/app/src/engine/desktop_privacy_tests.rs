//! Pure native-diagnostic path fixtures; no file, desktop API or setter invoked.
use super::diagnostic_path;

#[test]
fn sealed_desktop_report_hides_raw_current_and_original_paths_without_assuming_public_ownership() {
    // Following an old private takeover, relocation, backup or alias, a
    // canonical-looking path outside the current private root is not public
    // evidence. Keep even ordinary public/foreign paths opaque while sealed.
    for source in [
        "/fixture/control/private/native-hidden.png",
        "/fixture/old-media/private/Wallpapers/retained.png",
        "/fixture/current-media/Wallpapers/public.png",
        "/fixture/unknown-alias/hidden.png",
        "/fixture/private-looking-sibling/public.png",
        "/fixture/personal/Wallpaper.jpg",
        "relative.png",
    ] {
        let path = source.to_owned();
        assert_eq!(diagnostic_path(Some(path.clone()), false), None);
        assert_eq!(diagnostic_path(Some(path.clone()), true), Some(path));
    }
    assert_eq!(diagnostic_path(None, false), None);
    assert_eq!(diagnostic_path(None, true), None);
}
