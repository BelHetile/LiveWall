use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use block2::{DynBlock, RcBlock};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{NSAutoresizingMaskOptions, NSImage, NSView, NSWorkspace};
use objc2_core_foundation::CFRetained;
use objc2_core_graphics::CGImage;
use objc2_foundation::{NSError, NSInteger, NSNumber, NSString, NSURL, NSURLErrorDomain, NSUUID};
use objc2_web_kit::{
    WKAudiovisualMediaTypes, WKNavigation, WKNavigationAction, WKNavigationActionPolicy, WKNavigationDelegate,
    WKNavigationType, WKScriptMessage, WKScriptMessageHandler, WKSnapshotConfiguration, WKUserContentController,
    WKUserScript, WKUserScriptInjectionTime, WKWebView, WKWebViewConfiguration, WKWebsiteDataStore,
};
use scene::page::{self, SHIM};
use serde_json::Value;

use crate::app::{Event, post};
use crate::cf::file_url;
use crate::media::av::mark;
use crate::model::ItemId;
use crate::platform::schedule_block;

const CHANNEL: &str = "livewall";
const MAX_SIDE: f64 = 4096.0;
// A page may open a link only right after somebody has clicked in it.
const CLICK: Duration = Duration::from_secs(1);
// A newer load replaced this one, or the page was not let go where it wanted to.
const INTERRUPTED: [isize; 2] = [-999, 102];
// What a page that leads to a website gets without a network: nothing in time, nobody there, connection lost, offline.
const OFFLINE: [isize; 8] = [-1001, -1003, -1004, -1005, -1006, -1009, -1018, -1020];
// WebKit lets go of the memory of a page some time after the page is gone.
const FORGET_AFTER: [f64; 4] = [3.0, 10.0, 30.0, 120.0];
const MAX_UNANSWERED: u32 = 4;
const MARKS: u32 = 32;

pub enum News {
    Drawn,
    Shot(Option<CFRetained<CGImage>>),
    Listens(bool),
    Grip(Option<[f32; 4]>),
    Died,
    Failed { problem: String, offline: bool },
}

// What a page has told since it was last asked.
struct Mail {
    item: ItemId,
    news: RefCell<Vec<News>>,
    clicked: Cell<Option<Instant>>,
    unanswered: Cell<u32>,
}

impl Mail {
    fn tell(&self, news: News) {
        self.news.borrow_mut().push(news);
        post(Event::WallpaperChanged { item: self.item });
    }
}

fn read(text: &str) -> Option<News> {
    let note: Value = serde_json::from_str(text).ok()?;
    if let Some(on) = note.get("listens").and_then(Value::as_bool) {
        return Some(News::Listens(on));
    }
    if let Some(grip) = note.get("grip") {
        return Some(News::Grip(serde_json::from_value(grip.clone()).ok()));
    }
    return note.get("drawn").map(|_| News::Drawn);
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Rc<Mail>]
    struct Listener;

    unsafe impl NSObjectProtocol for Listener {}

    unsafe impl WKNavigationDelegate for Listener {
        #[unsafe(method(webView:didFailProvisionalNavigation:withError:))]
        fn failed_early(&self, _web: &WKWebView, _navigation: Option<&WKNavigation>, error: &NSError) {
            self.failed(error);
        }

        #[unsafe(method(webView:didFailNavigation:withError:))]
        fn failed_late(&self, _web: &WKWebView, _navigation: Option<&WKNavigation>, error: &NSError) {
            self.failed(error);
        }

        #[unsafe(method(webViewWebContentProcessDidTerminate:))]
        fn died(&self, _web: &WKWebView) {
            self.ivars().tell(News::Died);
        }

        #[unsafe(method(webView:decidePolicyForNavigationAction:decisionHandler:))]
        fn decide(
            &self,
            _web: &WKWebView,
            action: &WKNavigationAction,
            decision: &DynBlock<dyn Fn(WKNavigationActionPolicy)>,
        ) {
            let away = self.leads_away(action);
            decision.call((if away { WKNavigationActionPolicy::Cancel } else { WKNavigationActionPolicy::Allow },));
        }
    }

    unsafe impl WKScriptMessageHandler for Listener {
        #[unsafe(method(userContentController:didReceiveScriptMessage:))]
        fn told(&self, _controller: &WKUserContentController, message: &WKScriptMessage) {
            let body = unsafe { message.body() };
            if let Some(news) = body.downcast_ref::<NSString>().and_then(|text| read(&text.to_string())) {
                self.ivars().tell(news);
            }
        }
    }
);

impl Listener {
    fn new(mtm: MainThreadMarker, mail: Rc<Mail>) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(mail);
        return unsafe { msg_send![super(this), init] };
    }

    fn failed(&self, error: &NSError) {
        if !INTERRUPTED.contains(&error.code()) {
            let offline = *error.domain() == *unsafe { NSURLErrorDomain } && OFFLINE.contains(&error.code());
            self.ivars().tell(News::Failed { problem: error.localizedDescription().to_string(), offline });
        }
    }

    // Links open in the browser of the user, anything else happens in the wallpaper.
    fn leads_away(&self, action: &WKNavigationAction) -> bool {
        if crate::staging_active() {
            return true;
        }
        let (frame, kind) = unsafe { (action.targetFrame(), action.navigationType()) };
        let Some(address) = unsafe { action.request() }.URL() else { return false };
        let site = address.scheme().is_some_and(|scheme| ["http", "https"].contains(&&*scheme.to_string()));
        if !site || (frame.is_some() && kind != WKNavigationType::LinkActivated) {
            return false;
        }
        if self.ivars().clicked.take().is_some_and(|clicked| clicked.elapsed() < CLICK) {
            NSWorkspace::sharedWorkspace().openURL(&address);
        }
        return true;
    }
}

// WebKit compares the main resource to its granted directory. Keep both in the
// same canonical namespace (for example, /tmp and /private/tmp are aliases on macOS).
// Never grant access to the parent of an escaped file.
pub(super) struct Location {
    folder: PathBuf,
    file: PathBuf,
}

impl Location {
    pub(super) fn resolve(folder: &Path, note: &Value) -> Option<Self> {
        let folder = folder.canonicalize().ok()?;
        if !folder.is_dir() {
            return None;
        }
        let file = page::file(&folder, note)?;
        let inside = file.strip_prefix(&folder).ok().filter(|inside| !inside.as_os_str().is_empty())?;
        let folder = marked(&folder, mark());
        Some(Self { file: folder.join(inside), folder })
    }

    pub(super) fn folder(&self) -> &Path {
        &self.folder
    }

    fn urls(&self) -> (Retained<NSURL>, Retained<NSURL>) {
        let folder = NSURL::fileURLWithPath_isDirectory(&NSString::from_str(&self.folder.to_string_lossy()), true);
        (file_url(&self.file), folder)
    }
}

// The films of a page need another address too once their disk was away, see `open_anew`. Every file of the page gets it
// from that of the folder, and more slashes in a row still lead to the same one.
fn marked(folder: &Path, mark: u32) -> PathBuf {
    let (Some(parent), Some(name)) = (folder.parent(), folder.file_name()) else { return folder.into() };
    let mut address = parent.as_os_str().to_owned();
    (0..=mark % MARKS).for_each(|_| address.push("/"));
    address.push(name);
    return address.into();
}

pub struct PageView {
    web: Retained<WKWebView>,
    folder: PathBuf,
    mail: Rc<Mail>,
    _listener: Retained<Listener>,
}

// Modules and pictures drawn on a canvas work only when the files of a page count as one site, as they do in the
// original. WebKit has a switch for that, but no public name for it.
fn unite_files(configuration: &WKWebViewConfiguration) {
    let preferences = unsafe { configuration.preferences() };
    if preferences.respondsToSelector(sel!(_setAllowFileAccessFromFileURLs:)) {
        let () = unsafe { msg_send![&*preferences, _setAllowFileAccessFromFileURLs: true] };
    }
    if configuration.respondsToSelector(sel!(_setAllowUniversalAccessFromFileURLs:)) {
        let () = unsafe { msg_send![configuration, _setAllowUniversalAccessFromFileURLs: true] };
    }
}

// WebKit draws nothing for a page that is covered or on another desktop. A new one draws itself once anyway: the Lock
// Screen needs its picture, and nobody has to wait for it later.
fn draw_unseen(web: &WKWebView, on: bool) {
    if web.respondsToSelector(sel!(_setWindowOcclusionDetectionEnabled:)) {
        let () = unsafe { msg_send![web, _setWindowOcclusionDetectionEnabled: !on] };
    }
}

// What a page remembers is kept apart from other pages and goes with its wallpaper.
fn store_id(item: ItemId) -> Option<Retained<NSUUID>> {
    return NSUUID::initWithUUIDString(NSUUID::alloc(), &NSString::from_str(&item.to_string()));
}

pub fn forget(item: ItemId) {
    // WebKit's data stores are OS-owned rather than part of the isolated
    // fixture root. A staging UUID must never delete one.
    if !crate::staging_active() {
        try_to_forget(item, 0);
    }
}

fn try_to_forget(item: ItemId, turn: usize) {
    if crate::staging_active() {
        return;
    }
    let Some(seconds) = FORGET_AFTER.get(turn) else { return };
    schedule_block(*seconds, false, move || {
        let (Some(mtm), Some(id)) = (MainThreadMarker::new(), store_id(item)) else { return };
        let done = RcBlock::new(move |error: *mut NSError| {
            if let Some(error) = unsafe { error.as_ref() } {
                tracing::info!(%item, turn, error = %error.localizedDescription(), "the data of a removed page stays");
                try_to_forget(item, turn + 1);
            }
        });
        delete_store(&id, &done, mtm);
    });
}

fn delete_store(id: &NSUUID, done: &DynBlock<dyn Fn(*mut NSError)>, mtm: MainThreadMarker) {
    // WebKit crashes if deleting is the first thing it is asked for. Any store makes it ready.
    let _ready = unsafe { WKWebsiteDataStore::nonPersistentDataStore(mtm) };
    unsafe { WKWebsiteDataStore::removeDataStoreForIdentifier_completionHandler(id, done, mtm) };
}

/// For a program that has not shown a page yet.
#[cfg(feature = "test-support")]
#[doc(hidden)]
pub fn check_forgetting(mtm: MainThreadMarker) {
    use objc2_foundation::{NSDate, NSRunLoop};

    let answered = Rc::new(Cell::new(false));
    let told = Rc::clone(&answered);
    delete_store(&NSUUID::new(), &RcBlock::new(move |_: *mut NSError| told.set(true)), mtm);
    let end = Instant::now() + Duration::from_secs(20);
    while !answered.get() {
        assert!(Instant::now() < end, "WebKit does not answer");
        NSRunLoop::mainRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.05));
    }
}

fn picture(image: *mut NSImage) -> Option<CFRetained<CGImage>> {
    let image = unsafe { image.as_ref() }?;
    let image = unsafe { image.CGImageForProposedRect_context_hints(std::ptr::null_mut(), None, None) }?;
    return Some(image.into());
}

impl PageView {
    // The page is there but clear until it is worth looking at.
    pub(super) fn open(
        mtm: MainThreadMarker,
        item: ItemId,
        host: &NSView,
        location: Location,
        start: &str,
    ) -> Option<Self> {
        if crate::staging_active() {
            return None;
        }
        let (news, clicked, unanswered) = (RefCell::default(), Cell::default(), Cell::default());
        let mail = Rc::new(Mail { item, news, clicked, unanswered });
        let listener = Listener::new(mtm, Rc::clone(&mail));
        let configuration = unsafe { WKWebViewConfiguration::new(mtm) };
        unite_files(&configuration);
        let web = unsafe {
            configuration.setMediaTypesRequiringUserActionForPlayback(WKAudiovisualMediaTypes::None);
            configuration.setAllowsAirPlayForMediaPlayback(false);
            if let Some(id) = store_id(item) {
                configuration.setWebsiteDataStore(&WKWebsiteDataStore::dataStoreForIdentifier(&id, mtm));
            }
            let controller = configuration.userContentController();
            controller.addUserScript(&WKUserScript::initWithSource_injectionTime_forMainFrameOnly(
                WKUserScript::alloc(mtm),
                &NSString::from_str(&format!("{SHIM}\n{start}")),
                WKUserScriptInjectionTime::AtDocumentStart,
                true,
            ));
            controller.addScriptMessageHandler_name(ProtocolObject::from_ref(&*listener), &NSString::from_str(CHANNEL));
            WKWebView::initWithFrame_configuration(WKWebView::alloc(mtm), host.bounds(), &configuration)
        };
        web.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        web.setAlphaValue(0.0);
        draw_unseen(&web, true);
        host.addSubview(&web);
        let (file, grant) = location.urls();
        unsafe {
            web.setNavigationDelegate(Some(ProtocolObject::from_ref(&*listener)));
            web.loadFileURL_allowingReadAccessToURL(&file, &grant);
        }
        return Some(Self { web, folder: location.folder, mail, _listener: listener });
    }

    pub(super) fn folder(&self) -> &Path {
        &self.folder
    }

    pub fn news(&self) -> Vec<News> {
        return self.mail.news.take();
    }

    pub fn show_in(&self, host: &NSView) {
        self.web.setFrame(host.bounds());
        host.addSubview(&self.web);
    }

    pub fn reveal(&self) {
        self.web.setAlphaValue(1.0);
        draw_unseen(&self.web, false);
    }

    // A hidden page draws nothing, and WebKit slows its timers down.
    pub fn hide(&self, hidden: bool) {
        self.web.setHidden(hidden);
    }

    pub fn hush(&self, on: bool) {
        unsafe { self.web.setAllMediaPlaybackSuspended_completionHandler(on, None) };
    }

    // A page sets the volume of its own sound, and nobody sets that of a website inside it.
    pub fn mute(&self, on: bool) {
        if self.web.respondsToSelector(sel!(_setPageMuted:)) {
            let () = unsafe { msg_send![&*self.web, _setPageMuted: NSInteger::from(on)] };
        }
    }

    pub fn clicked(&self) {
        self.mail.clicked.set(Some(Instant::now()));
    }

    pub fn run(&self, script: &str) {
        let mail = Rc::clone(&self.mail);
        mail.unanswered.update(|count| count + 1);
        let done = RcBlock::new(move |_: *mut AnyObject, _: *mut NSError| {
            mail.unanswered.update(|count| count.saturating_sub(1));
        });
        unsafe { self.web.evaluateJavaScript_completionHandler(&NSString::from_str(script), Some(&done)) };
    }

    // A slow page would only fall further behind with every sound and move of the mouse it has to catch up on.
    pub fn keeps_up(&self) -> bool {
        return self.mail.unanswered.get() < MAX_UNANSWERED;
    }

    pub fn shoot(&self) {
        let size = self.web.bounds().size;
        let scale = self.web.window().map_or(1.0, |window| window.backingScaleFactor());
        let reduce = (MAX_SIDE / (size.width.max(size.height).max(1.0) * scale)).min(1.0);
        let settings = unsafe { WKSnapshotConfiguration::new(self.web.mtm()) };
        let mail = Rc::clone(&self.mail);
        let done = RcBlock::new(move |image: *mut NSImage, error: *mut NSError| {
            if let Some(error) = unsafe { error.as_ref() } {
                tracing::warn!(item = %mail.item, error = %error.localizedDescription(), "a page gives no picture");
            }
            mail.tell(News::Shot(picture(image)));
        });
        unsafe {
            settings.setAfterScreenUpdates(false);
            settings.setSnapshotWidth(Some(&NSNumber::new_f64(size.width * reduce)));
            self.web.takeSnapshotWithConfiguration_completionHandler(Some(&settings), &done);
        }
    }
}

impl Drop for PageView {
    fn drop(&mut self) {
        unsafe {
            self.web.setNavigationDelegate(None);
            self.web.stopLoading();
            self.web.configuration().userContentController().removeAllScriptMessageHandlers();
        }
        self.web.removeFromSuperview();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn aliased_page_root_and_file_share_the_canonical_read_grant() {
        use serde_json::json;
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().expect("temporary project");
        let root = dir.path().join("project");
        let nested = root.join("nested");
        let alias = dir.path().join("alias");
        let sibling = dir.path().join("project-other");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::create_dir(&sibling).unwrap();
        std::fs::write(nested.join("index.html"), b"<p>local page</p>").unwrap();
        std::fs::write(sibling.join("index.html"), b"<p>outside page</p>").unwrap();
        symlink(&root, &alias).unwrap();
        symlink(sibling.join("index.html"), root.join("escape.html")).unwrap();

        let location = Location::resolve(&alias, &json!({"file": "nested/index.html"})).unwrap();
        let (file, grant) = location.urls();
        let canonical = root.canonicalize().unwrap();
        assert_eq!(location.folder(), canonical);
        assert!(grant.hasDirectoryPath());
        assert_eq!(Path::new(&grant.path().unwrap().to_string()), canonical);
        assert_eq!(Path::new(&file.path().unwrap().to_string()), canonical.join("nested/index.html"));
        assert!(Location::resolve(&alias, &json!({"file": "escape.html"})).is_none());
        assert!(Location::resolve(&alias, &json!({"file": "../project-other/index.html"})).is_none());
    }

    #[test]
    fn a_page_gets_another_address_of_the_same_folder() {
        let folder = Path::new("/Volumes/Disk/Library/page");
        let text = |mark| marked(folder, mark).into_os_string().into_string().unwrap();
        assert_eq!(text(0), "/Volumes/Disk/Library/page");
        assert_eq!(text(2), "/Volumes/Disk/Library///page");
        let addresses: std::collections::HashSet<_> = (0..MARKS).map(text).collect();
        assert!(addresses.len() == MARKS as usize && text(MARKS) == text(0));
        assert!((0..MARKS).all(|mark| marked(folder, mark) == folder));
    }

    #[test]
    fn pages_are_understood() {
        assert!(matches!(read(r#"{"drawn":true}"#), Some(News::Drawn)));
        assert!(matches!(read(r#"{"listens":true}"#), Some(News::Listens(true))));
        assert!(
            matches!(read(r#"{"grip":[0.1,0.2,0.3,0.4]}"#), Some(News::Grip(Some([_, _, _, bottom]))) if bottom > 0.3)
        );
        assert!(matches!(read(r#"{"grip":null}"#), Some(News::Grip(None))));
        assert!(matches!(read(r#"{"grip":[1]}"#), Some(News::Grip(None))));
        assert!(read("[]").is_none() && read("nonsense").is_none() && read(r#"{"other":1}"#).is_none());
    }
}
