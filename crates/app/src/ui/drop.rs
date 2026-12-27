use std::path::Path;

use objc2::rc::Retained;
use objc2::runtime::{AnyClass, ProtocolObject};
use objc2::{ClassType, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSDragOperation, NSDraggingInfo, NSPasteboardTypeFileURL, NSPasteboardTypeString, NSPasteboardTypeURL, NSView,
};
use objc2_foundation::{NSArray, NSString, NSURL};
use proto::Request;

use crate::import;
use crate::model::ItemId;
use crate::ui::{Ui, later, submit};

#[derive(Debug, Default, PartialEq, Eq)]
struct Load {
    files: Vec<String>,
    links: Vec<String>,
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

pub fn carried(info: &ProtocolObject<dyn NSDraggingInfo>) -> Option<ItemId> {
    return info.draggingPasteboard().stringForType(&wallpaper())?.to_string().parse().ok();
}

pub fn register(view: &NSView) {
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
    let board = info.draggingPasteboard();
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

pub fn operation(info: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
    let load = read(info);
    let welcome = |file: &String| import::accepts(Path::new(file)) || Path::new(file).is_dir();
    let any = !load.links.is_empty() || load.files.iter().any(welcome);
    return if any { NSDragOperation::Copy } else { NSDragOperation::None };
}

pub fn accept(info: &ProtocolObject<dyn NSDraggingInfo>) -> bool {
    return add(read(info));
}

pub fn open(urls: &[Retained<NSURL>]) {
    add(sorted(urls));
}

fn add(load: Load) -> bool {
    let paths: Vec<String> = load.files.iter().flat_map(|file| import::collect(Path::new(file))).collect();
    if paths.is_empty() && load.links.is_empty() {
        return false;
    }
    if !paths.is_empty() {
        later(move |ui, _| ui.add(paths));
    }
    for link in load.links {
        add_link(link);
    }
    return true;
}

fn add_link(link: String) {
    let request = if workshop::link::identifier(&link).is_some() {
        Request::WorkshopDownload { item: link, consent: false, folder: None }
    } else {
        Request::Download { url: link, consent: false }
    };
    submit(move |app| {
        app.submit(request);
        return None;
    });
}

impl Ui {
    pub fn add(&mut self, paths: Vec<String>) {
        self.awaiting = true;
        let folder = self.filter.folder.and_then(|index| self.library.folder_ids.get(index)).map(ToString::to_string);
        crate::app::with(|app| app.submit(Request::LibraryAdd { paths, folder }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
