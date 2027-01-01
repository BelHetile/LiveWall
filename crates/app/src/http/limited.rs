//! Anonymous, bounded streaming HTTP requests to Valve and the pinned tool URL.
//!
//! Workshop metadata, previews and the pinned `DepotDownloader` archive share a
//! reusable ephemeral session, but have separate size, time and concurrency budgets.
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use block2::DynBlock;
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::{NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{AnyThread, DefinedClass, define_class, msg_send};
use objc2_foundation::{
    NSData, NSError, NSHTTPURLResponse, NSMutableURLRequest, NSString, NSURL, NSURLRequest, NSURLRequestCachePolicy,
    NSURLResponse, NSURLSession, NSURLSessionConfiguration, NSURLSessionDataDelegate, NSURLSessionDataTask,
    NSURLSessionDelegate, NSURLSessionResponseDisposition, NSURLSessionTask, NSURLSessionTaskDelegate,
};
use tokio::sync::{Semaphore, oneshot};
use workshop::depot::ARCHIVE_URL;
use workshop::search::{BROWSE_URL, DETAILS_URL, is_preview_url};

use super::{AGENT, Answer, FORM};

const MIB: usize = 1024 * 1024;
const MAX_REQUEST_URL: usize = 16 * 1024;
const MAX_FORM: usize = 32 * 1024;
const MAX_REDIRECTS: u8 = 4;
const INVALID_URL: &str = "Steam sent an untrusted Workshop address.";
const INVALID_TYPE: &str = "Steam sent an unexpected Workshop response type.";
const TOO_LARGE: &str = "Steam sent a Workshop response that is too large.";
const TIMED_OUT: &str = "The Workshop request timed out. Try again.";
const CONNECTION: &str = "Couldn’t connect to Steam. Check the internet connection.";
const DROPPED: &str = "The Workshop connection was dropped.";
const NO_RESPONSE: &str = "Steam sent an empty Workshop response.";

static METADATA: Semaphore = Semaphore::const_new(4);
static PREVIEWS: Semaphore = Semaphore::const_new(6);
static ARCHIVES: Semaphore = Semaphore::const_new(1);
static POOL: OnceLock<Pool> = OnceLock::new();

#[derive(Clone, Copy, PartialEq, Eq)]
enum Purpose {
    Browse,
    Details,
    Preview,
    Archive,
}

impl Purpose {
    fn limit(self) -> usize {
        return match self {
            Self::Browse | Self::Preview => 8 * MIB,
            Self::Details => 2 * MIB,
            Self::Archive => 64 * MIB, // the pinned ARM64 ZIP is about 32 MiB
        };
    }

    fn seconds(self) -> u64 {
        return match self {
            Self::Browse => 45,
            Self::Details => 30,
            Self::Preview => 20,
            Self::Archive => 180,
        };
    }

    fn method(self) -> &'static str {
        return if self == Self::Details { "POST" } else { "GET" };
    }

    fn accept(self) -> &'static str {
        return match self {
            Self::Browse => "text/html",
            Self::Details => "application/json",
            Self::Preview => "image/avif,image/webp,image/png,image/jpeg,image/gif",
            Self::Archive => "application/zip,application/octet-stream",
        };
    }

    fn url(self, url: &str) -> bool {
        if url.len() > MAX_REQUEST_URL
            || !url.bytes().all(|byte| byte.is_ascii_graphic() && !matches!(byte, b'\\' | b'#'))
        {
            return false;
        }
        let exact_path = |root: &str| {
            url.strip_prefix(root.trim_end_matches('/'))
                .is_some_and(|tail| tail.is_empty() || tail == "/" || tail.starts_with('?') || tail.starts_with("/?"))
        };
        return match self {
            Self::Browse => exact_path(BROWSE_URL),
            Self::Details => exact_path(DETAILS_URL),
            Self::Preview => is_preview_url(url),
            // GitHub serves pinned release binaries from these public asset
            // origins. The exact initial URL is also checked in Pool::start.
            Self::Archive => {
                url == ARCHIVE_URL
                    || ["https://release-assets.githubusercontent.com/", "https://objects.githubusercontent.com/"]
                        .iter()
                        .any(|host| url.strip_prefix(host).is_some_and(|path| !path.is_empty()))
            }
        };
    }

    fn redirect(self, url: &str, method: Option<&str>, count: u8) -> bool {
        return count < MAX_REDIRECTS && method == Some(self.method()) && self.url(url);
    }

    fn mime(self, mime: &str) -> bool {
        // Foundation supplies the bare MIME type; tolerate parameters in tests
        // and for servers which include them. Never sniff unknown data.
        let mime = mime.split(';').next().unwrap_or_default().trim();
        return match self {
            Self::Browse => mime.eq_ignore_ascii_case("text/html"),
            Self::Details => mime.eq_ignore_ascii_case("application/json"),
            Self::Archive => ["application/zip", "application/octet-stream", "application/x-zip-compressed"]
                .iter()
                .any(|known| mime.eq_ignore_ascii_case(known)),
            Self::Preview => [
                "image/jpeg",
                "image/jpg",
                "image/pjpeg",
                "image/png",
                "image/x-png",
                "image/gif",
                "image/webp",
                "image/avif",
                "image/heic",
                "image/heif",
                "image/tiff",
                "image/bmp",
            ]
            .iter()
            .any(|known| mime.eq_ignore_ascii_case(known)),
        };
    }

    fn check_response(self, url: &str, status: isize, length: i64, mime: Option<&str>) -> Result<(), String> {
        if !self.url(url) {
            return Err(INVALID_URL.into());
        }
        if !(200..300).contains(&status) {
            return Err(format!("the server answered with an error: {status}"));
        }
        if length < -1 {
            return Err(INVALID_TYPE.into());
        }
        if usize::try_from(length).is_ok_and(|length| length > self.limit()) {
            return Err(TOO_LARGE.into());
        }
        if !mime.is_some_and(|mime| self.mime(mime)) {
            return Err(INVALID_TYPE.into());
        }
        return Ok(());
    }

    fn semaphore(self) -> &'static Semaphore {
        return match self {
            Self::Preview => &PREVIEWS,
            Self::Archive => &ARCHIVES,
            Self::Browse | Self::Details => &METADATA,
        };
    }
}

struct Body {
    accepted: bool,
    bytes: Vec<u8>,
    limit: usize,
}

impl Body {
    fn new(limit: usize) -> Self {
        return Self { accepted: false, bytes: Vec::new(), limit };
    }

    fn room(&self, length: usize) -> Result<(), &'static str> {
        if !self.accepted {
            return Err(INVALID_TYPE);
        }
        if length > self.limit.saturating_sub(self.bytes.len()) {
            return Err(TOO_LARGE);
        }
        return Ok(());
    }

    fn append(&mut self, chunk: &[u8]) -> Result<(), &'static str> {
        self.room(chunk.len())?;
        let needed = self.bytes.len() + chunk.len();
        if self.bytes.capacity() < needed {
            let capacity = self.bytes.capacity().saturating_mul(2).max(needed).min(self.limit);
            self.bytes.try_reserve_exact(capacity - self.bytes.len()).map_err(|_| TOO_LARGE)?;
        }
        self.bytes.extend_from_slice(chunk);
        return Ok(());
    }
}

struct Transfer {
    purpose: Purpose,
    body: Body,
    redirects: u8,
    sender: oneshot::Sender<Answer>,
}

type Transfers = Mutex<HashMap<usize, Transfer>>;

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = AnyThread]
    #[ivars = Transfers]
    struct WorkshopSessionDelegate;

    unsafe impl NSObjectProtocol for WorkshopSessionDelegate {}
    unsafe impl NSURLSessionDelegate for WorkshopSessionDelegate {}

    unsafe impl NSURLSessionTaskDelegate for WorkshopSessionDelegate {
        #[unsafe(method(URLSession:task:willPerformHTTPRedirection:newRequest:completionHandler:))]
        unsafe fn redirected(
            &self,
            _session: &NSURLSession,
            task: &NSURLSessionTask,
            _response: &NSHTTPURLResponse,
            request: &NSURLRequest,
            done: &DynBlock<dyn Fn(*mut NSURLRequest)>,
        ) {
            let id = task.taskIdentifier();
            let url = request.URL().and_then(|url| url.absoluteString()).map(|url| url.to_string());
            let method = request.HTTPMethod().map(|method| method.to_string());
            let allowed = self
                .ivars()
                .lock()
                .ok()
                .and_then(|mut requests| {
                    let transfer = requests.get_mut(&id)?;
                    let valid = url
                        .as_deref()
                        .is_some_and(|url| transfer.purpose.redirect(url, method.as_deref(), transfer.redirects));
                    if valid {
                        transfer.redirects += 1;
                    }
                    return Some(valid);
                })
                .unwrap_or(false);
            if allowed {
                done.call((std::ptr::from_ref(request).cast_mut(),));
            } else {
                self.reject(id, INVALID_URL.into());
                done.call((std::ptr::null_mut(),));
                task.cancel();
            }
        }

        #[unsafe(method(URLSession:task:didCompleteWithError:))]
        fn completed(&self, _session: &NSURLSession, task: &NSURLSessionTask, error: Option<&NSError>) {
            if let Some(transfer) = self.remove(task.taskIdentifier()) {
                let answer = if error.is_some() {
                    // Do not leak an NSError containing the remote request URL
                    // or include its untrusted payload in a user-facing error.
                    Err(CONNECTION.into())
                } else if !transfer.body.accepted || transfer.body.bytes.is_empty() {
                    Err(NO_RESPONSE.into())
                } else {
                    Ok(transfer.body.bytes)
                };
                let _ = transfer.sender.send(answer);
            }
        }
    }

    unsafe impl NSURLSessionDataDelegate for WorkshopSessionDelegate {
        #[unsafe(method(URLSession:dataTask:didReceiveResponse:completionHandler:))]
        unsafe fn headers(
            &self,
            _session: &NSURLSession,
            task: &NSURLSessionDataTask,
            response: &NSURLResponse,
            done: &DynBlock<dyn Fn(NSURLSessionResponseDisposition)>,
        ) {
            let id = task.taskIdentifier();
            let result = self.ivars().lock().map_err(|_| DROPPED.to_string()).and_then(|mut requests| {
                let transfer = requests.get_mut(&id).ok_or(DROPPED)?;
                let response = response.downcast_ref::<NSHTTPURLResponse>().ok_or(INVALID_TYPE)?;
                let url = response.URL().and_then(|url| url.absoluteString()).ok_or(INVALID_URL)?;
                let mime = response.MIMEType().map(|mime| mime.to_string());
                transfer.purpose.check_response(
                    &url.to_string(),
                    response.statusCode(),
                    response.expectedContentLength(),
                    mime.as_deref(),
                )?;
                transfer.body.accepted = true;
                return Ok(());
            });
            match result {
                Ok(()) => done.call((NSURLSessionResponseDisposition::Allow,)),
                Err(reason) => {
                    self.reject(id, reason);
                    done.call((NSURLSessionResponseDisposition::Cancel,));
                    task.cancel();
                }
            }
        }

        #[unsafe(method(URLSession:dataTask:didReceiveData:))]
        fn received(&self, _session: &NSURLSession, task: &NSURLSessionDataTask, data: &NSData) {
            let id = task.taskIdentifier();
            let result = self.ivars().lock().map_err(|_| DROPPED).and_then(|mut requests| {
                let transfer = requests.get_mut(&id).ok_or(DROPPED)?;
                // Check the *received/decompressed* chunk length before making
                // any Rust allocation or copy, also for unknown Content-Length.
                transfer.body.room(data.length())?;
                // NSURLSession supplies immutable NSData for this callback.
                return transfer.body.append(unsafe { data.as_bytes_unchecked() });
            });
            if let Err(reason) = result {
                self.reject(id, reason.into());
                task.cancel();
            }
        }
    }
);

impl WorkshopSessionDelegate {
    fn new() -> Retained<Self> {
        let delegate = Self::alloc().set_ivars(Mutex::new(HashMap::new()));
        return unsafe { msg_send![super(delegate), init] };
    }

    fn remove(&self, id: usize) -> Option<Transfer> {
        return self.ivars().lock().ok()?.remove(&id);
    }

    fn reject(&self, id: usize, reason: String) {
        if let Some(transfer) = self.remove(id) {
            let _ = transfer.sender.send(Err(reason));
        }
    }
}

struct Pool {
    session: Retained<NSURLSession>,
    delegate: Retained<WorkshopSessionDelegate>,
}

// Dropping a Tokio future (for example a stale preview generation) releases its
// body buffer immediately and cancels the real URLSession task, not just its UI.
struct Pending {
    task: Retained<NSURLSessionDataTask>,
    delegate: Retained<WorkshopSessionDelegate>,
}

impl Drop for Pending {
    fn drop(&mut self) {
        if self.delegate.remove(self.task.taskIdentifier()).is_some() {
            self.task.cancel();
        }
    }
}

impl Pool {
    fn new() -> Self {
        let config = NSURLSessionConfiguration::ephemeralSessionConfiguration();
        config.setHTTPShouldSetCookies(false);
        config.setHTTPCookieStorage(None);
        config.setURLCredentialStorage(None);
        config.setURLCache(None);
        config.setRequestCachePolicy(NSURLRequestCachePolicy::ReloadIgnoringLocalCacheData);
        config.setTimeoutIntervalForRequest(20.0);
        config.setTimeoutIntervalForResource(180.0); // smaller purposes retain their own outer deadlines
        let delegate = WorkshopSessionDelegate::new();
        // Nil delegate queue creates a serial operation queue. Transfer state is
        // additionally synchronized for cancellation and registration by Tokio.
        let session = unsafe {
            NSURLSession::sessionWithConfiguration_delegate_delegateQueue(
                &config,
                Some(ProtocolObject::from_ref(&*delegate)),
                None,
            )
        };
        return Self { session, delegate };
    }

    fn start(
        &self,
        purpose: Purpose,
        url: &str,
        form: Option<&str>,
    ) -> Result<(Pending, oneshot::Receiver<Answer>), String> {
        if !purpose.url(url)
            || form.is_some() != (purpose == Purpose::Details)
            || (purpose == Purpose::Archive && url != ARCHIVE_URL)
        {
            return Err(INVALID_URL.into());
        }
        if form.is_some_and(|form| form.len() > MAX_FORM) {
            return Err(TOO_LARGE.into());
        }
        let address = NSURL::URLWithString(&NSString::from_str(url)).ok_or(INVALID_URL)?;
        // Validate the resolved native URL as well, not just the input spelling.
        if !address.absoluteString().is_some_and(|value| purpose.url(&value.to_string())) {
            return Err(INVALID_URL.into());
        }
        let request = NSMutableURLRequest::requestWithURL(&address);
        request.setHTTPShouldHandleCookies(false);
        if purpose == Purpose::Archive {
            request.setTimeoutInterval(45.0);
        }
        request.setHTTPMethod(&NSString::from_str(purpose.method()));
        let header = |name: &str, value: &str| {
            request.setValue_forHTTPHeaderField(Some(&NSString::from_str(value)), &NSString::from_str(name));
        };
        header("User-Agent", AGENT);
        header("Accept", purpose.accept());
        if let Some(form) = form {
            header("Content-Type", FORM);
            request.setHTTPBody(Some(&NSData::with_bytes(form.as_bytes())));
        }
        let task = self.session.dataTaskWithRequest(&request);
        let id = task.taskIdentifier();
        let (sender, receiver) = oneshot::channel();
        {
            let mut requests = self.delegate.ivars().lock().map_err(|_| DROPPED)?;
            if requests.contains_key(&id) {
                task.cancel();
                return Err(DROPPED.into());
            }
            requests.insert(id, Transfer { purpose, body: Body::new(purpose.limit()), redirects: 0, sender });
        }
        let pending = Pending { task, delegate: self.delegate.clone() };
        pending.task.resume();
        return Ok((pending, receiver));
    }
}

async fn fetch(purpose: Purpose, url: &str, form: Option<&str>) -> Answer {
    // Includes both waiting for a concurrency slot and receiving the last byte.
    let work = async {
        let _slot = purpose.semaphore().acquire().await.map_err(|_| DROPPED)?;
        let (_pending, receiver) = autoreleasepool(|_| POOL.get_or_init(Pool::new).start(purpose, url, form))?;
        return receiver.await.unwrap_or_else(|_| Err(DROPPED.into()));
    };
    return tokio::time::timeout(Duration::from_secs(purpose.seconds()), work)
        .await
        .unwrap_or_else(|_| Err(TIMED_OUT.into()));
}

pub async fn browse(url: &str) -> Answer {
    return fetch(Purpose::Browse, url, None).await;
}

pub async fn details(form: &str) -> Answer {
    return fetch(Purpose::Details, DETAILS_URL, Some(form)).await;
}

pub async fn preview(url: &str) -> Answer {
    return fetch(Purpose::Preview, url, None).await;
}

pub async fn archive() -> Answer {
    return fetch(Purpose::Archive, ARCHIVE_URL, None).await.map_err(|reason| {
        // Never expose a signed redirect URL, and do not call a tool error a
        // Workshop error. The caller still verifies the exact pinned SHA-256.
        match reason.as_str() {
            INVALID_URL => "the tool download redirected to an untrusted address".into(),
            INVALID_TYPE => "the tool server sent an unexpected file type".into(),
            TOO_LARGE => "the tool archive exceeds the 64 MiB limit".into(),
            TIMED_OUT => "the tool download timed out".into(),
            CONNECTION | DROPPED => "the tool download connection was dropped".into(),
            NO_RESPONSE => "the tool server sent an empty archive".into(),
            _ => reason,
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const IMAGE: &str = "https://images.steamusercontent.com/ugc/123/abc/";

    #[test]
    fn response_policies_enforce_endpoint_and_content_type() {
        let browse = Purpose::Browse;
        assert!(browse.check_response(BROWSE_URL, 200, -1, Some("text/html; charset=utf-8")).is_ok());
        assert_eq!(browse.check_response(IMAGE, 200, 200, Some("text/html")), Err(INVALID_URL.into()));
        assert_eq!(
            browse.check_response(BROWSE_URL, 404, 200, Some("text/html")),
            Err("the server answered with an error: 404".into())
        );
        assert_eq!(
            browse.check_response(BROWSE_URL, 200, i64::try_from(browse.limit()).unwrap() + 1, Some("text/html")),
            Err(TOO_LARGE.into())
        );
        assert_eq!(browse.check_response(BROWSE_URL, 200, 200, Some("application/json")), Err(INVALID_TYPE.into()));
        assert_eq!(browse.check_response(BROWSE_URL, 200, -2, Some("text/html")), Err(INVALID_TYPE.into()));

        let details = Purpose::Details;
        assert!(details.check_response(DETAILS_URL, 200, -1, Some("application/json; charset=UTF-8")).is_ok());
        assert_eq!(
            details.check_response(
                DETAILS_URL,
                200,
                i64::try_from(details.limit()).unwrap() + 1,
                Some("application/json")
            ),
            Err(TOO_LARGE.into())
        );

        let preview = Purpose::Preview;
        assert!(preview.check_response(IMAGE, 200, -1, Some("image/webp")).is_ok());
        for mime in [None, Some("text/html"), Some("image/svg+xml"), Some("application/octet-stream")] {
            assert_eq!(preview.check_response(IMAGE, 200, 100, mime), Err(INVALID_TYPE.into()));
        }
        assert_eq!(
            preview.check_response(IMAGE, 200, i64::try_from(preview.limit()).unwrap() + 1, Some("image/png")),
            Err(TOO_LARGE.into())
        );
    }

    #[test]
    fn pinned_archive_has_an_independent_bound_and_trusted_redirects() {
        let archive = Purpose::Archive;
        let asset = "https://release-assets.githubusercontent.com/github-production-release-asset/123?sig=abc";
        assert!(archive.check_response(ARCHIVE_URL, 200, -1, Some("application/zip")).is_ok());
        assert!(archive.redirect(asset, Some("GET"), 0));
        assert!(archive.check_response(asset, 200, 32 * 1024 * 1024, Some("application/octet-stream")).is_ok());
        assert_eq!(
            archive.check_response(asset, 200, i64::try_from(archive.limit()).unwrap() + 1, Some("application/zip")),
            Err(TOO_LARGE.into())
        );
        for url in [
            "http://release-assets.githubusercontent.com/file",
            "https://release-assets.githubusercontent.com.evil.example/file",
            "https://release-assets.githubusercontent.com@evil.example/file",
            "https://github.com/other/project/releases/file.zip",
            "https://127.0.0.1/file.zip",
        ] {
            assert!(!archive.redirect(url, Some("GET"), 0), "{url}");
        }
        assert!(!archive.redirect(asset, Some("POST"), 0));
        assert!(!archive.redirect(asset, Some("GET"), MAX_REDIRECTS));
        assert_eq!(archive.check_response(asset, 200, 200, Some("text/html")), Err(INVALID_TYPE.into()));
        assert!(!std::ptr::eq(archive.semaphore(), Purpose::Browse.semaphore()));
        assert!(!std::ptr::eq(archive.semaphore(), Purpose::Preview.semaphore()));
    }

    #[test]
    fn redirects_cannot_escape_the_original_purpose() {
        assert!(Purpose::Preview.redirect(IMAGE, Some("GET"), 0));
        assert!(Purpose::Preview.redirect("https://steamuserimages-a.akamaihd.net/ugc/abc", Some("GET"), 1));
        assert!(!Purpose::Preview.redirect(IMAGE, Some("GET"), MAX_REDIRECTS));
        assert!(!Purpose::Preview.redirect(IMAGE, Some("POST"), 0));
        assert!(!Purpose::Preview.redirect("https://127.0.0.1/ugc/abc", Some("GET"), 0));
        assert!(!Purpose::Preview.redirect("https://images.steamusercontent.com@evil.example/ugc/abc", Some("GET"), 0));
        assert!(!Purpose::Browse.redirect("https://steamcommunity.com/login/", Some("GET"), 0));
        assert!(!Purpose::Browse.redirect("https://steamcommunity.com.evil.example/workshop/browse/", Some("GET"), 0));
        assert!(!Purpose::Details.redirect(DETAILS_URL, Some("GET"), 0));
        assert!(!Purpose::Details.redirect(BROWSE_URL, Some("POST"), 0));
        assert!(Purpose::Browse.redirect(&format!("{BROWSE_URL}?appid=431960&p=2"), Some("GET"), 0));
    }

    #[test]
    fn unknown_length_and_decompressed_chunks_never_cross_the_limit() {
        let mut body = Body::new(8);
        assert_eq!(body.append(&[1]), Err(INVALID_TYPE), "headers must be validated first");
        body.accepted = true;
        assert!(body.append(&[1, 2, 3]).is_ok());
        assert!(body.append(&[4, 5, 6, 7, 8]).is_ok());
        assert_eq!(body.bytes, [1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(body.room(usize::MAX), Err(TOO_LARGE));
        assert_eq!(body.append(&[9]), Err(TOO_LARGE));
        assert_eq!(body.bytes.len(), 8, "over-limit chunk is never copied");
        assert!(body.bytes.capacity() <= 8);
    }

    fn suspended_transfer(pool: &Pool) -> (Retained<NSURLSessionDataTask>, oneshot::Receiver<Answer>) {
        // Create but never resume the task: all callbacks below are injected
        // locally and can be verified without a network or Steam account.
        let url = NSURL::URLWithString(&NSString::from_str(IMAGE)).unwrap();
        let request = NSMutableURLRequest::requestWithURL(&url);
        let task = pool.session.dataTaskWithRequest(&request);
        let (sender, receiver) = oneshot::channel();
        let mut body = Body::new(8);
        body.accepted = true;
        pool.delegate
            .ivars()
            .lock()
            .unwrap()
            .insert(task.taskIdentifier(), Transfer { purpose: Purpose::Preview, body, redirects: 0, sender });
        return (task, receiver);
    }

    #[test]
    fn dropping_pending_work_cancels_the_native_task_and_releases_transfer() {
        autoreleasepool(|_| {
            let pool = Pool::new();
            let (task, mut receiver) = suspended_transfer(&pool);
            let id = task.taskIdentifier();
            let pending = Pending { task: task.clone(), delegate: pool.delegate.clone() };
            drop(pending);
            assert!(matches!(receiver.try_recv(), Err(oneshot::error::TryRecvError::Closed)));
            assert!(pool.delegate.remove(id).is_none());
            assert_ne!(task.state(), objc2_foundation::NSURLSessionTaskState::Suspended);
            pool.session.invalidateAndCancel();
        });
    }

    #[test]
    fn oversized_native_data_callback_cancels_without_returning_a_partial_body() {
        autoreleasepool(|_| {
            let pool = Pool::new();
            let (task, mut receiver) = suspended_transfer(&pool);
            let id = task.taskIdentifier();
            let first = NSData::with_bytes(&[1, 2, 3]);
            let too_much = NSData::with_bytes(&[4, 5, 6, 7, 8, 9]);
            // Exercise the real Objective-C delegate method that Foundation
            // calls for streamed (including decompressed) bytes.
            unsafe {
                let (): () =
                    msg_send![&*pool.delegate, URLSession: &*pool.session, dataTask: &*task, didReceiveData: &*first];
                let (): () = msg_send![&*pool.delegate, URLSession: &*pool.session, dataTask: &*task, didReceiveData: &*too_much];
            }
            assert_eq!(receiver.try_recv().expect("early error"), Err(TOO_LARGE.into()));
            assert!(pool.delegate.remove(id).is_none());
            assert_ne!(task.state(), objc2_foundation::NSURLSessionTaskState::Suspended);
            pool.session.invalidateAndCancel();
        });
    }

    #[tokio::test]
    #[ignore = "read-only public Steam metadata; no preview/media or account access"]
    async fn live_workshop_metadata_uses_streaming_transport() {
        let query = workshop::search::Query {
            text: "waterfall".into(),
            category: "Landscape".into(),
            kind: workshop::search::Kind::Video,
            page: 1,
            ..workshop::search::Query::default()
        };
        let html = browse(&query.url()).await.expect("public Steam browse");
        let page = workshop::search::parse(&String::from_utf8_lossy(&html), 1).expect("Steam response");
        let entry = page.entries.first().expect("search results");
        let json = details(&workshop::search::details_body(&[entry.id])).await.expect("public Steam details");
        assert!(
            workshop::search::parse_details(&json).expect("detail response").iter().any(|item| item.id == entry.id)
        );
    }
}
