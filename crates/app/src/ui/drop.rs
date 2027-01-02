use std::cell::Cell;
use std::path::Path;

use objc2::rc::Retained;
use objc2::runtime::{AnyClass, ProtocolObject};
use objc2::{ClassType, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSDragOperation, NSDraggingInfo, NSPasteboard, NSPasteboardTypeFileURL, NSPasteboardTypeString,
    NSPasteboardTypeURL, NSView,
};
use objc2_foundation::{NSArray, NSInteger, NSString, NSURL};
use proto::{ErrorCode, Request, Response};

use crate::app;
use crate::import;
use crate::model::{FolderId, ItemId, PlaylistId};
use crate::paths::Visibility;
use crate::ui::view::FolderLock;
use crate::ui::{UI, Ui, opening, report, submit};

#[derive(Debug, Default, PartialEq, Eq)]
struct Load {
    files: Vec<String>,
    links: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ImportTarget {
    folder: Option<FolderId>,
    visibility: Visibility,
    playlist: Option<(PlaylistId, u64)>,
}

impl ImportTarget {
    const UNFILED: Self = Self { folder: None, visibility: Visibility::Public, playlist: None };

    fn capture(folder: Option<usize>, ids: &[FolderId], locks: &[FolderLock]) -> Option<Self> {
        let Some(index) = folder else { return Some(Self::UNFILED) };
        let id = ids.get(index).copied()?;
        let locked = locks.get(index)?.locked;
        return Some(Self { folder: Some(id), visibility: Visibility::from(locked), playlist: None });
    }

    fn capture_selection(
        playlist: Option<(PlaylistId, u64)>,
        folder: Option<usize>,
        ids: &[FolderId],
        locks: &[FolderLock],
    ) -> Option<Self> {
        if let Some(playlist) = playlist {
            return folder.is_none().then_some(Self { playlist: Some(playlist), ..Self::UNFILED });
        }
        Self::capture(folder, ids, locks)
    }

    fn validate(self, app: &app::App) -> Result<(), Response> {
        if let Some((id, revision)) = self.playlist
            && (app.library().playlist(id).is_none_or(|list| list.revision != revision)
                || app.library().playlist_private(id))
        {
            return Err(Response::err(ErrorCode::Invalid, "Choose a public playlist or import into a folder first."));
        }
        return app::finish_import_destination(app.library(), app.is_unlocked(), self.folder, self.visibility)
            .map_err(|(code, message)| Response::err(code, message));
    }
}

fn current_target(external: bool) -> Option<ImportTarget> {
    return UI.with(|slot| {
        let slot = slot.try_borrow().ok()?;
        match slot.as_ref() {
            Some(ui) => ui.import_target().map(|target| {
                // Open With is a library import, not an explicit drop on a playlist.
                if external { ImportTarget { playlist: None, ..target } } else { target }
            }),
            // A Finder/Open With request can arrive before the first window exists; it has no selected folder.
            None if external => Some(ImportTarget::UNFILED),
            _ => None,
        }
    });
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    pub struct DropView;

    impl DropView {
        #[unsafe(method(draggingEntered:))]
        fn dragging_entered(&self, info: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
            operation(info)
        }

        #[unsafe(method(prepareForDragOperation:))]
        fn prepare_drag(&self, _info: &ProtocolObject<dyn NSDraggingInfo>) -> bool {
            true
        }

        #[unsafe(method(performDragOperation:))]
        fn perform_drag(&self, info: &ProtocolObject<dyn NSDraggingInfo>) -> bool {
            accept(info)
        }
    }
);

impl DropView {
    pub fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(());
        let this: Retained<Self> = unsafe { msg_send![super(this), init] };
        register(&this);
        return this;
    }
}

// How a wallpaper of the library names itself while it is dragged inside the window.
pub fn wallpaper() -> Retained<NSString> {
    return NSString::from_str("io.github.belhetile.livewall.wallpaper");
}

fn drag_source_allowed(staging: bool, same_application: bool) -> bool {
    !staging || same_application
}

pub fn allowed_drag_source(info: &ProtocolObject<dyn NSDraggingInfo>) -> bool {
    // Do not inspect even the drag source in the ordinary unchanged path.
    let staging = crate::staging_active();
    drag_source_allowed(staging, staging && info.draggingSource().is_some())
}

pub fn carried(info: &ProtocolObject<dyn NSDraggingInfo>) -> Option<ItemId> {
    if !allowed_drag_source(info) {
        return None;
    }
    return info.draggingPasteboard().stringForType(&wallpaper())?.to_string().parse().ok();
}

pub fn playlist_order() -> Retained<NSString> {
    NSString::from_str("io.github.belhetile.livewall.playlist-order")
}

pub fn register_wall(view: &NSView) {
    let order = playlist_order();
    if crate::staging_active() {
        view.registerForDraggedTypes(&NSArray::from_slice(&[&*order]));
        return;
    }
    let types = unsafe { [NSPasteboardTypeFileURL, NSPasteboardTypeURL, NSPasteboardTypeString, &order] };
    view.registerForDraggedTypes(&NSArray::from_slice(&types));
}

pub fn register(view: &NSView) {
    if crate::staging_active() {
        return;
    }
    let types = unsafe { [NSPasteboardTypeFileURL, NSPasteboardTypeURL, NSPasteboardTypeString] };
    view.registerForDraggedTypes(&NSArray::from_slice(&types));
}

fn links_in(text: &str) -> Vec<String> {
    let web = |word: &&str| word.starts_with("https://") || word.starts_with("http://");
    return text.split_whitespace().filter(web).map(str::to_string).collect();
}

fn sorted(urls: &[Retained<NSURL>]) -> Load {
    let mut load = Load::default();
    for url in urls {
        if url.isFileURL() {
            load.files.extend(url.path().map(|path| path.to_string()));
        } else {
            load.links
                .extend(url.absoluteString().map(|link| link.to_string()).filter(|link| link.starts_with("http")));
        }
    }
    return load;
}

fn read(info: &ProtocolObject<dyn NSDraggingInfo>) -> Load {
    read_board(&info.draggingPasteboard())
}

fn read_board(board: &NSPasteboard) -> Load {
    let classes: Retained<NSArray<AnyClass>> = NSArray::from_slice(&[NSURL::class()]);
    let objects = unsafe { board.readObjectsForClasses_options(&classes, None) };
    let urls = objects.map(|list| list.to_vec()).unwrap_or_default();
    let urls: Vec<Retained<NSURL>> = urls.into_iter().filter_map(|object| object.downcast::<NSURL>().ok()).collect();
    let load = sorted(&urls);
    if load != Load::default() {
        return load;
    }
    let text = board.stringForType(unsafe { NSPasteboardTypeString }).map(|text| text.to_string());
    return Load { links: links_in(&text.unwrap_or_default()), ..load };
}

thread_local! {
    static LAST_DRAG: Cell<Option<(NSInteger, bool)>> = const { Cell::new(None) };
}

/// Whether there is something to add. That does not change during a drag, and `AppKit` asks at every step of it.
fn welcome(info: &ProtocolObject<dyn NSDraggingInfo>) -> bool {
    let number = info.draggingSequenceNumber();
    if let Some((_, any)) = LAST_DRAG.get().filter(|(known, _)| *known == number) {
        return any;
    }
    let load = read(info);
    let fits = |file: &String| import::accepts(Path::new(file)) || Path::new(file).is_dir();
    let any = !load.links.is_empty() || load.files.iter().any(fits);
    LAST_DRAG.set(Some((number, any)));
    return any;
}

pub fn operation(info: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
    let possible = !crate::staging_active() && current_target(false).is_some();
    return if possible && welcome(info) { NSDragOperation::Copy } else { NSDragOperation::None };
}

pub fn accept(info: &ProtocolObject<dyn NSDraggingInfo>) -> bool {
    if super::staging_denied() {
        return false;
    }
    return add(read(info), current_target(false));
}

// This is installed on WallView's responder only. Text fields keep native Paste.
pub fn paste() {
    if super::staging_denied() {
        return;
    }
    let load = read_board(&NSPasteboard::generalPasteboard());
    if load == Load::default() {
        report(&Response::err(ErrorCode::Invalid, "Clipboard has no link or file to add."));
        return;
    }
    add(load, current_target(false));
}

pub fn open(urls: &[Retained<NSURL>]) {
    if super::staging_denied() {
        return;
    }
    add(sorted(urls), current_target(true));
}

fn add(load: Load, target: Option<ImportTarget>) -> bool {
    let Some(target) = target else {
        report(&Response::err(ErrorCode::Invalid, "Import destination changed; try again."));
        return false;
    };
    let paths: Vec<String> = load.files.iter().flat_map(|file| import::collect(Path::new(file))).collect();
    if paths.is_empty() && load.links.is_empty() {
        return false;
    }
    let mut accepted = !paths.is_empty();
    if accepted {
        opening(move |ui, _| ui.add_to(paths, target));
    }
    let mut rejection = None;
    for link in load.links {
        match link_request(link, target) {
            Ok(request) => {
                accepted = true;
                submit(move |app| {
                    if let Err(response) = target.validate(app) {
                        return Some(response);
                    }
                    app.submit(request);
                    return None;
                });
            }
            Err(message) => rejection = Some(message),
        }
    }
    if let Some(message) = rejection {
        report(&Response::err(ErrorCode::Invalid, message));
    }
    return accepted;
}

fn link_request(link: String, target: ImportTarget) -> Result<Request, &'static str> {
    if target.playlist.is_some() {
        return Err("Download the wallpaper to the library first, then add it to the playlist.");
    }
    if target.visibility == Visibility::Private {
        return Err("Web and Workshop downloads cannot be saved to private folders.");
    }
    if workshop::link::identifier(&link).is_some() {
        return Ok(Request::WorkshopDownload {
            item: link,
            consent: false,
            again: false,
            folder: target.folder.map(|id| id.to_string()),
        });
    }
    if target.folder.is_some() {
        return Err("Choose All Wallpapers before dropping a web link.");
    }
    return Ok(Request::Download { url: link, consent: false });
}

impl Ui {
    pub(super) fn import_target(&self) -> Option<ImportTarget> {
        if self.recovery_required {
            return None;
        }
        return ImportTarget::capture_selection(
            if self.playlist_page() {
                let list = self.library.playlist(self.filter.playlist?)?;
                Some((list.id, list.revision))
            } else {
                None
            },
            self.filter.folder,
            &self.library.folder_ids,
            &self.library.locks,
        );
    }

    pub(super) fn add_to(&mut self, paths: Vec<String>, target: ImportTarget) {
        // Check the *captured* destination against the live model immediately before submission.
        // The importer checks visibility again on completion.
        let submitted = app::with(|app| {
            if let Err(response) = target.validate(app) {
                report(&response);
                return false;
            }
            let request = Request::LibraryAdd { paths, folder: target.folder.map(|id| id.to_string()) };
            if let Some((id, _)) = target.playlist {
                let echo = request.clone();
                app.submit_with_reply(request, move |result| {
                    dispatch2::DispatchQueue::main().exec_async(move || {
                        if let proto::ResponseBody::Ok { data } = &result.body {
                            super::playlists::append_imported(id, data);
                        }
                        super::reply(&echo, &result, None);
                    });
                });
            } else {
                app.submit(request);
            }
            return true;
        });
        if submitted == Some(true) {
            self.awaiting = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn staging_accepts_only_same_application_drag_sources() {
        assert!(!drag_source_allowed(true, false));
        assert!(drag_source_allowed(true, true));
        assert!(drag_source_allowed(false, false));
        assert!(drag_source_allowed(false, true));
    }

    #[test]
    fn playlist_import_keeps_the_captured_identity_and_never_uses_an_ambiguous_folder() {
        let playlist = Some((PlaylistId::new_v4(), 8));
        assert_eq!(ImportTarget::capture_selection(playlist, None, &[], &[]).unwrap().playlist, playlist);
        assert_eq!(ImportTarget::capture_selection(playlist, Some(0), &[], &[]), None);
        assert_eq!(ImportTarget::capture_selection(None, None, &[], &[]), Some(ImportTarget::UNFILED));
    }

    #[test]
    fn captured_import_destination_never_becomes_unfiled_after_filter_change() {
        let old = uuid::Uuid::new_v4();
        let vault = uuid::Uuid::new_v4();
        let locks = [FolderLock { locked: false, hidden: false }, FolderLock { locked: true, hidden: true }];
        let target = ImportTarget::capture(Some(1), &[old, vault], &locks).expect("target");
        assert_eq!(target, ImportTarget { folder: Some(vault), visibility: Visibility::Private, playlist: None });
        assert_eq!(ImportTarget::capture(None, &[old], &locks[..1]), Some(ImportTarget::UNFILED));
        assert!(ImportTarget::capture(Some(1), &[old], &locks[..1]).is_none());
        assert!(ImportTarget::capture(Some(0), &[old], &[]).is_none());
        assert_ne!(target, ImportTarget::UNFILED);
    }

    #[test]
    fn link_drop_preserves_public_workshop_folder_and_rejects_private_or_unfiled_fallback() {
        let folder = uuid::Uuid::new_v4();
        let public = ImportTarget { folder: Some(folder), visibility: Visibility::Public, playlist: None };
        let private = ImportTarget { folder: Some(folder), visibility: Visibility::Private, playlist: None };
        let workshop = "https://steamcommunity.com/sharedfiles/filedetails/?id=123";
        assert!(
            matches!(link_request(workshop.into(), public), Ok(Request::WorkshopDownload { folder: Some(id), .. }) if id == folder.to_string())
        );
        assert!(link_request(workshop.into(), private).is_err());
        assert!(link_request("https://example.test/video".into(), public).is_err());
        assert!(matches!(
            link_request("https://example.test/video".into(), ImportTarget::UNFILED),
            Ok(Request::Download { .. })
        ));
    }

    #[test]
    fn links_are_picked_out_of_dropped_text() {
        assert_eq!(
            links_in("look: https://youtu.be/a and\nhttp://b.c/d ftp://e"),
            ["https://youtu.be/a", "http://b.c/d"]
        );
        assert!(links_in("just words").is_empty());
    }

    #[test]
    fn urls_are_sorted_into_files_and_links() {
        let url = |text: &str| NSURL::URLWithString(&objc2_foundation::NSString::from_str(text)).expect("url");
        let load = sorted(&[url("file:///walls/Night%20Sky.mp4"), url("https://youtu.be/a"), url("mailto:a@b.c")]);
        assert_eq!(load.files, ["/walls/Night Sky.mp4"]);
        assert_eq!(load.links, ["https://youtu.be/a"]);
    }
}
