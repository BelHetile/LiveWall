use std::collections::BTreeMap;
use std::fs;
use std::future::Future;
use std::io;
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use proto::{Error, ErrorCode, Request, RequestEnvelope, Response, ResponseBody};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, oneshot};
use tokio::time::timeout;

use crate::app::{Event, post};

const ACCEPT_RETRY_DELAY: Duration = Duration::from_millis(50);
const SOCKET_MODE: u32 = 0o600;
const MAX_CONNECTIONS: usize = 64;
const EXPENSIVE_REQUESTS: usize = 2;
const WAITING_IMPORTS: usize = 8;
const IMPORT_QUEUE_TIMEOUT: Duration = Duration::from_secs(30);
const IO_DEADLINE: Duration = Duration::from_mins(1);

#[derive(Clone, Copy, PartialEq, Eq)]
struct SocketIdentity {
    device: u64,
    inode: u64,
}

// Only the process which actually bound a socket may remove it at exit.
// This also makes the AppKit termination callback and the post-run cleanup idempotent.
static OWNED: Mutex<BTreeMap<PathBuf, SocketIdentity>> = Mutex::new(BTreeMap::new());

pub enum BindOutcome {
    Bound(std::os::unix::net::UnixListener),
    AlreadyRunning,
}

fn socket_identity(path: &Path) -> io::Result<Option<SocketIdentity>> {
    // Never follow a symlink or treat an arbitrary file as a stale socket.
    return match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_socket() => {
            Ok(Some(SocketIdentity { device: metadata.dev(), inode: metadata.ino() }))
        }
        Ok(_) => Err(io::Error::new(io::ErrorKind::AlreadyExists, "socket path is not a Unix socket")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    };
}

fn unlink_same_socket(path: &Path, expected: SocketIdentity) -> io::Result<bool> {
    if socket_identity(path)? != Some(expected) {
        return Ok(false);
    }
    return match fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    };
}

pub fn prepare(path: &Path) -> io::Result<BindOutcome> {
    if let Some(stale) = socket_identity(path)? {
        match std::os::unix::net::UnixStream::connect(path) {
            Ok(_) => return Ok(BindOutcome::AlreadyRunning),
            // A permission error, full listen backlog, or other failure is not
            // proof that nobody owns the socket. Only replace a refused endpoint.
            Err(error) if error.kind() == io::ErrorKind::ConnectionRefused => {
                if !unlink_same_socket(path, stale)? && socket_identity(path)?.is_some() {
                    return Err(io::Error::new(io::ErrorKind::AddrInUse, "socket changed during startup"));
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    let listener = std::os::unix::net::UnixListener::bind(path)?;
    let owned = socket_identity(path)?.ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "socket disappeared"))?;
    let configured = listener.set_nonblocking(true).and_then(|()| {
        if socket_identity(path)? != Some(owned) {
            return Err(io::Error::new(io::ErrorKind::AddrInUse, "socket changed during startup"));
        }
        return fs::set_permissions(path, fs::Permissions::from_mode(SOCKET_MODE));
    });
    if let Err(error) = configured {
        let _ = unlink_same_socket(path, owned);
        return Err(error);
    }
    OWNED.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(path.to_path_buf(), owned);
    return Ok(BindOutcome::Bound(listener));
}

pub fn cleanup(path: &Path) {
    let owned = OWNED.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(path);
    if let Some(owned) = owned {
        let _ = unlink_same_socket(path, owned);
    }
}

// Keep large projections and expensive preparation from multiplying with the
// full connection count. Status, cancellation, and quit never need these
// permits. Only imports wait, in a bounded FIFO queue.
struct Admission {
    large: Arc<Semaphore>,
    work: Arc<Semaphore>,
    waiting_imports: Semaphore,
}

impl Admission {
    fn new(limit: usize) -> Self {
        Self {
            large: Arc::new(Semaphore::new(limit)),
            work: Arc::new(Semaphore::new(limit)),
            waiting_imports: Semaphore::new(WAITING_IMPORTS),
        }
    }

    async fn take(&self, request: &Request) -> Result<Option<OwnedSemaphorePermit>, Response> {
        let pool = match request {
            Request::LibraryList
            | Request::PlaylistList
            | Request::SettingsGet
            | Request::Properties { .. }
            | Request::Downloads
            | Request::Rules => &self.large,
            Request::LibraryAdd { .. }
            | Request::LibraryMakeManaged { .. }
            | Request::LibraryRelink { .. }
            | Request::StoragePlan { .. }
            | Request::Probe { .. }
            | Request::Rotate { .. }
            | Request::Tools
            | Request::ToolsInstall { .. }
            | Request::Download { .. }
            | Request::WorkshopSearch { .. }
            | Request::WorkshopDownload { .. }
            | Request::WorkshopFiles { .. } => &self.work,
            _ => return Ok(None),
        };
        if let Ok(permit) = Arc::clone(pool).try_acquire_owned() {
            return Ok(Some(permit));
        }
        let busy = || {
            Response::err(ErrorCode::Busy, "Too many concurrent IPC operations of this kind; retry after they finish.")
        };
        if !matches!(request, Request::LibraryAdd { .. }) {
            return Err(busy());
        }
        let _waiting = self.waiting_imports.try_acquire().map_err(|_| busy())?;
        match timeout(IMPORT_QUEUE_TIMEOUT, Arc::clone(pool).acquire_owned()).await {
            Ok(Ok(permit)) => Ok(Some(permit)),
            _ => Err(busy()),
        }
    }
}

fn response_bytes(response: &Response) -> Vec<u8> {
    return response_bytes_with(response, proto::encode_response);
}

fn response_bytes_with(response: &Response, encode: impl FnOnce(&Response) -> Result<Vec<u8>, Error>) -> Vec<u8> {
    match encode(response) {
        Ok(bytes) => bytes,
        Err(error) => {
            let message = if matches!(error, Error::ResponseTooLong) {
                "IPC response exceeds the 256 MiB limit; reduce the result size. Nothing was truncated."
            } else {
                "Cannot encode IPC response."
            };
            // Fixed, small fallback after the capped writer refused the frame.
            proto::encode(&Response::err(ErrorCode::Internal, message))
        }
    }
}

pub async fn serve(listener: UnixListener) {
    serve_limited(listener, MAX_CONNECTIONS, IO_DEADLINE).await;
}

async fn serve_limited(listener: UnixListener, limit: usize, deadline: Duration) {
    let slots = Arc::new(Semaphore::new(limit));
    let admission = Arc::new(Admission::new(EXPENSIVE_REQUESTS));
    loop {
        match listener.accept().await {
            Ok((stream, _address)) => {
                if let Ok(slot) = Arc::clone(&slots).try_acquire_owned() {
                    let admission = Arc::clone(&admission);
                    tokio::spawn(async move {
                        let _slot = slot;
                        handle(stream, deadline, &admission, app_response).await;
                    });
                } else {
                    // Best effort: never spawn unbounded tasks to tell slow clients the server is busy.
                    let response = Response::err(ErrorCode::Busy, "too many IPC connections");
                    let _ = stream.try_write(&proto::encode(&response));
                }
            }
            Err(_) => {
                tokio::time::sleep(ACCEPT_RETRY_DELAY).await;
            }
        }
    }
}

async fn app_response(request: Request) -> Response {
    let (sender, receiver) = oneshot::channel();
    post(Event::Request(request, sender));
    return match receiver.await {
        Ok(response) => response,
        Err(_) => Response::err(ErrorCode::Internal, "request dropped"),
    };
}

async fn handle<F, Fut>(stream: UnixStream, deadline: Duration, admission: &Admission, dispatch: F)
where
    F: Fn(Request) -> Fut,
    Fut: Future<Output = Response>,
{
    let (read_half, mut write_half) = stream.into_split();
    let mut reader = BufReader::new(read_half);
    loop {
        // Bound each complete frame, not each byte: an idle or slowly dripping
        // client must eventually free its slot. Real imports/requests may take
        // longer; keep their permit until the result (or disconnect on write).
        match timeout(deadline, read_frame(&mut reader)).await {
            Ok(Ok(Some(frame))) => {
                let (response, is_quit, permit) = handle_frame(&frame, admission, &dispatch).await;
                let bytes = if permit.is_some() {
                    // A large JSON serialization must not occupy a Tokio I/O
                    // worker needed for other clients. The permit remains held
                    // until this blocking task and socket write both finish.
                    match tokio::task::spawn_blocking(move || response_bytes(&response)).await {
                        Ok(bytes) => bytes,
                        Err(_) => proto::encode(&Response::err(ErrorCode::Internal, "Cannot encode IPC response.")),
                    }
                } else {
                    response_bytes(&response)
                };
                let sent = matches!(timeout(deadline, write_half.write_all(&bytes)).await, Ok(Ok(())));
                drop(bytes);
                drop(permit);
                if !sent {
                    break;
                }
                if is_quit {
                    post(Event::Quit);
                    break;
                }
            }
            Ok(Ok(None)) | Err(_) => break,
            Ok(Err(_)) => {
                let response = Response::err(ErrorCode::Malformed, "frame exceeds the line limit or is incomplete");
                let _ = timeout(deadline, write_half.write_all(&proto::encode(&response))).await;
                break;
            }
        }
    }
}

async fn handle_frame<F, Fut>(
    frame: &[u8],
    admission: &Admission,
    dispatch: &F,
) -> (Response, bool, Option<OwnedSemaphorePermit>)
where
    F: Fn(Request) -> Fut,
    Fut: Future<Output = Response>,
{
    let request = match proto::decode::<RequestEnvelope>(frame) {
        Ok(envelope) if envelope.v == proto::PROTOCOL_VERSION => envelope.request,
        Ok(_) => return (Response::err(ErrorCode::Invalid, "unsupported protocol version"), false, None),
        Err(Error::TooLong | Error::ResponseTooLong) => {
            return (Response::err(ErrorCode::Malformed, "line too long"), false, None);
        }
        Err(Error::Malformed(_)) => return (Response::err(ErrorCode::Malformed, "malformed request"), false, None),
    };
    if let Err(message) = request.validate_ipc() {
        return (Response::err(ErrorCode::Invalid, message), false, None);
    }
    let permit = match admission.take(&request).await {
        Ok(permit) => permit,
        Err(response) => return (response, false, None),
    };
    let wants_quit = matches!(request, Request::Quit);
    let response = dispatch(request).await;
    let is_quit = wants_quit && matches!(&response.body, ResponseBody::Ok { .. });
    return (response, is_quit, permit);
}

async fn read_frame<R: AsyncBufRead + Unpin>(reader: &mut R) -> io::Result<Option<Vec<u8>>> {
    let mut frame = Vec::new();
    let read = (&mut *reader).take(proto::MAX_LINE as u64).read_until(b'\n', &mut frame).await?;
    if read == 0 {
        return Ok(None);
    }
    if frame.last() != Some(&b'\n') {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "frame exceeds the line limit or is incomplete"));
    }
    return Ok(Some(frame));
}

#[cfg(test)]
mod tests {
    use super::*;
    use proto::{Request, encode};

    async fn test_handler(stream: UnixStream, deadline: Duration) {
        let admission = Admission::new(EXPENSIVE_REQUESTS);
        handle(stream, deadline, &admission, app_response).await;
    }

    async fn test_frame(frame: &[u8]) -> (Response, bool, Option<OwnedSemaphorePermit>) {
        let admission = Admission::new(EXPENSIVE_REQUESTS);
        return handle_frame(frame, &admission, &app_response).await;
    }

    fn socket_fixture() -> tempfile::TempDir {
        return tempfile::Builder::new().prefix("lw-ipc-").tempdir_in("/tmp").expect("short socket path");
    }

    #[test]
    fn prepare_never_unlinks_a_regular_file_or_symlink() {
        let fixture = socket_fixture();
        let file = fixture.path().join("data");
        fs::write(&file, b"keep me").expect("fixture");
        assert!(prepare(&file).is_err());
        cleanup(&file);
        assert_eq!(fs::read(&file).expect("data kept"), b"keep me");
        let link = fixture.path().join("link");
        std::os::unix::fs::symlink(&file, &link).expect("symlink");
        assert!(prepare(&link).is_err());
        cleanup(&link);
        assert!(fs::symlink_metadata(&link).expect("link kept").file_type().is_symlink());
        assert_eq!(fs::read(&file).expect("target kept"), b"keep me");
    }

    #[test]
    fn prepare_reclaims_a_stale_socket_but_not_a_listener() {
        let fixture = socket_fixture();
        let path = fixture.path().join("ipc.sock");
        drop(std::os::unix::net::UnixListener::bind(&path).expect("stale socket"));
        let BindOutcome::Bound(listener) = prepare(&path).expect("reclaim") else { panic!("expected stale socket") };
        assert!(matches!(prepare(&path).expect("second bind"), BindOutcome::AlreadyRunning));
        cleanup(&path);
        assert!(!path.exists());
        drop(listener);
    }

    #[test]
    fn cleanup_preserves_a_replaced_path_and_is_idempotent() {
        let fixture = socket_fixture();
        let path = fixture.path().join("ipc.sock");
        let old_path = fixture.path().join("old.sock");
        let BindOutcome::Bound(listener) = prepare(&path).expect("bind") else { panic!("expected socket") };
        fs::rename(&path, &old_path).expect("keep old inode distinct");
        let replacement = std::os::unix::net::UnixListener::bind(&path).expect("replacement");
        cleanup(&path);
        assert!(fs::symlink_metadata(&path).expect("replacement kept").file_type().is_socket());
        cleanup(&path);
        assert!(path.exists());
        drop((listener, replacement));
    }

    #[test]
    fn cleanup_preserves_a_regular_file_replacing_our_socket() {
        let fixture = socket_fixture();
        let path = fixture.path().join("ipc.sock");
        let old_path = fixture.path().join("old.sock");
        let BindOutcome::Bound(listener) = prepare(&path).expect("bind") else { panic!("expected socket") };
        fs::rename(&path, &old_path).expect("move socket");
        fs::write(&path, b"replacement data").expect("fixture");
        cleanup(&path);
        assert_eq!(fs::read(&path).expect("replacement kept"), b"replacement data");
        drop(listener);
    }

    #[tokio::test]
    async fn excess_connections_cannot_starve_the_accepted_client() {
        let fixture = socket_fixture();
        let path = fixture.path().join("ipc.sock");
        let listener = UnixListener::bind(&path).expect("socket");
        let server = tokio::spawn(serve_limited(listener, 1, Duration::from_secs(10)));
        let client = UnixStream::connect(&path).await.expect("accepted client");
        let (reader, mut writer) = client.into_split();
        let mut reader = BufReader::new(reader);
        let mut response = Vec::new();
        writer.write_all(b"bad request\n").await.expect("request");
        assert!(
            timeout(Duration::from_secs(2), reader.read_until(b'\n', &mut response))
                .await
                .expect("reply")
                .expect("read")
                > 0
        );
        // The first reply proves its permit is held before connecting the excess client.
        let mut excess = UnixStream::connect(&path).await.expect("connect excess");
        let mut rejected = Vec::new();
        let _ =
            timeout(Duration::from_secs(2), excess.read_to_end(&mut rejected)).await.expect("excess closed promptly");
        response.clear();
        writer.write_all(b"bad request\n").await.expect("still connected");
        assert!(
            timeout(Duration::from_secs(2), reader.read_until(b'\n', &mut response))
                .await
                .expect("second reply")
                .expect("read")
                > 0
        );
        server.abort();
    }

    #[tokio::test]
    async fn an_incomplete_frame_cannot_hold_an_ipc_slot_forever() {
        let (server, mut client) = UnixStream::pair().expect("socket pair");
        let handler = tokio::spawn(test_handler(server, Duration::from_millis(25)));
        client.write_all(b"partial frame").await.expect("incomplete request");
        timeout(Duration::from_secs(2), handler).await.expect("read timed out").expect("handler");
    }

    #[tokio::test]
    async fn rejects_malformed_frame() {
        let (response, _, _) = test_frame(b"garbage\n").await;
        match response.body {
            ResponseBody::Err(body) => assert_eq!(body.code, ErrorCode::Malformed),
            ResponseBody::Ok { .. } => panic!("expected error"),
        }
    }

    #[tokio::test]
    async fn rejects_wrong_protocol_version() {
        let mut frame = encode(&RequestEnvelope::new(Request::Status));
        let text = String::from_utf8(frame.clone()).expect("utf8");
        frame = text.replace("\"v\":1", "\"v\":99").into_bytes();
        let (response, _, _) = test_frame(&frame).await;
        match response.body {
            ResponseBody::Err(body) => assert_eq!(body.code, ErrorCode::Invalid),
            ResponseBody::Ok { .. } => panic!("expected error"),
        }
    }

    #[tokio::test]
    async fn read_frame_rejects_oversize() {
        let mut input = vec![b'a'; proto::MAX_LINE + 8];
        input.push(b'\n');
        let mut reader = BufReader::new(&input[..]);
        assert!(read_frame(&mut reader).await.is_err());
    }

    #[tokio::test]
    async fn exact_frame_limit_keeps_the_following_frame_intact() {
        for size in [proto::MAX_LINE - 1, proto::MAX_LINE, proto::MAX_LINE + 1] {
            let mut input = vec![b'a'; size - 1];
            input.extend_from_slice(b"\nnext\n");
            let mut reader = BufReader::with_capacity(4096, &input[..]);
            if size > proto::MAX_LINE {
                assert!(read_frame(&mut reader).await.is_err());
            } else {
                let frame = read_frame(&mut reader).await.unwrap().unwrap();
                assert_eq!(frame, input[..size]);
                assert_eq!(read_frame(&mut reader).await.unwrap().unwrap(), b"next\n");
                assert!(read_frame(&mut reader).await.unwrap().is_none());
            }
        }
    }

    #[tokio::test]
    async fn fragmented_crlf_and_empty_frames_are_not_merged_with_partial_eof() {
        let mut reader = BufReader::with_capacity(2, &b"first\r\n\nlast\nunterminated"[..]);
        assert_eq!(read_frame(&mut reader).await.unwrap().unwrap(), b"first\r\n");
        assert_eq!(read_frame(&mut reader).await.unwrap().unwrap(), b"\n");
        assert_eq!(read_frame(&mut reader).await.unwrap().unwrap(), b"last\n");
        assert_eq!(read_frame(&mut reader).await.unwrap_err().kind(), io::ErrorKind::InvalidData);
    }

    async fn response_code<R: AsyncBufRead + Unpin>(reader: &mut R) -> ErrorCode {
        let mut line = Vec::new();
        assert!(reader.read_until(b'\n', &mut line).await.unwrap() > 0);
        let response = proto::decode_response(&line).expect("response JSON");
        assert_eq!(response.v, proto::PROTOCOL_VERSION);
        match response.body {
            ResponseBody::Err(body) => body.code,
            ResponseBody::Ok { .. } => panic!("expected response error"),
        }
    }

    #[tokio::test]
    async fn rapid_bad_and_wrong_version_frames_do_not_poison_the_next_request() {
        let (server, client) = UnixStream::pair().expect("socket pair");
        let handler = tokio::spawn(test_handler(server, Duration::from_secs(2)));
        let (reader, mut writer) = client.into_split();
        let mut reader = BufReader::new(reader);
        let sending = async {
            for _ in 0..128 {
                // Both paths reject in IPC, before posting to the AppKit event loop.
                writer.write_all(b"not-json\n{\"v\":99,\"cmd\":\"status\"}\n").await.unwrap();
            }
            writer.shutdown().await.unwrap();
        };
        let receiving = async {
            for _ in 0..128 {
                assert_eq!(response_code(&mut reader).await, ErrorCode::Malformed);
                assert_eq!(response_code(&mut reader).await, ErrorCode::Invalid);
            }
            assert!(read_frame(&mut reader).await.unwrap().is_none());
        };
        timeout(Duration::from_secs(5), async {
            tokio::join!(sending, receiving);
        })
        .await
        .expect("bounded stress");
        handler.await.expect("handler exits after EOF");
    }

    #[tokio::test]
    async fn timed_out_incomplete_connection_releases_its_server_permit() {
        let fixture = socket_fixture();
        let path = fixture.path().join("ipc.sock");
        let listener = UnixListener::bind(&path).expect("socket");
        let server = tokio::spawn(serve_limited(listener, 1, Duration::from_millis(50)));
        let mut stalled = UnixStream::connect(&path).await.unwrap();
        stalled.write_all(b"unfinished").await.unwrap();
        let mut reply = Vec::new();
        timeout(Duration::from_secs(2), stalled.read_to_end(&mut reply)).await.expect("timeout closes client").unwrap();
        assert!(reply.is_empty());
        // The timed-out handler must have released its slot, not just its socket.
        let mut next = UnixStream::connect(&path).await.unwrap();
        next.write_all(b"malformed\n").await.unwrap();
        let mut reader = BufReader::new(next);
        assert_eq!(timeout(Duration::from_secs(2), response_code(&mut reader)).await.unwrap(), ErrorCode::Malformed);
        server.abort();
    }

    #[test]
    fn response_cap_sends_one_complete_error_frame_without_payload_or_truncation() {
        let response = Response::ok(serde_json::json!({"private-fixture":"must-not-leak"}));
        let bytes = response_bytes_with(&response, |_| Err(Error::ResponseTooLong));
        assert_eq!(bytes.last(), Some(&b'\n'));
        assert!(!String::from_utf8_lossy(&bytes).contains("must-not-leak"));
        assert!(
            matches!(proto::decode_response(&bytes).unwrap().body, ResponseBody::Err(body) if body.code==ErrorCode::Internal && body.message.contains("256 MiB"))
        );
    }

    #[tokio::test]
    async fn oversized_workload_and_failed_quit_never_reach_unintended_dispatch() {
        let admission = Admission::new(1);
        let refuse_dispatch =
            |_: Request| -> std::future::Ready<Response> { panic!("invalid workload was dispatched") };
        let frame = encode(&RequestEnvelope::new(Request::LibraryAdd {
            paths: vec!["a.png".into(); proto::MAX_IMPORT_PATHS + 1],
            folder: None,
        }));
        let (response, quit, permit) = handle_frame(&frame, &admission, &refuse_dispatch).await;
        assert!(matches!(response.body, ResponseBody::Err(body) if body.code == ErrorCode::Invalid));
        assert!(!quit && permit.is_none());
        let refuse_quit = |_: Request| async { Response::err(ErrorCode::Busy, "not ready") };
        let (response, quit, permit) =
            handle_frame(&encode(&RequestEnvelope::new(Request::Quit)), &admission, &refuse_quit).await;
        assert!(matches!(response.body, ResponseBody::Err(body) if body.code == ErrorCode::Busy));
        assert!(!quit && permit.is_none());
    }

    #[tokio::test]
    async fn expensive_admission_is_shared_and_kept_until_response_send_completion() {
        let admission = Admission::new(1);
        let accept = |_: Request| async { Response::ok(serde_json::json!({"fixture":true})) };
        let deny_dispatch = |_: Request| -> std::future::Ready<Response> { panic!("saturated request was dispatched") };
        let frame = encode(&RequestEnvelope::new(Request::LibraryList));
        let (response, _, large) = handle_frame(&frame, &admission, &accept).await;
        assert!(matches!(response.body, ResponseBody::Ok { .. }));
        assert!(large.is_some());
        let (response, _, rejected) = handle_frame(&frame, &admission, &deny_dispatch).await;
        assert!(matches!(response.body, ResponseBody::Err(body) if body.code == ErrorCode::Busy));
        assert!(rejected.is_none());
        let add = encode(&RequestEnvelope::new(Request::LibraryAdd { paths: vec!["a.png".into()], folder: None }));
        let (_, _, work) = handle_frame(&add, &admission, &accept).await;
        assert!(work.is_some());
        assert!(matches!(
            handle_frame(&encode(&RequestEnvelope::new(Request::Probe { path: "a.png".into() })), &admission, &deny_dispatch).await.0.body,
            ResponseBody::Err(body) if body.code == ErrorCode::Busy
        ));
        for request in [Request::Status, Request::DownloadCancel { id: "job".into() }, Request::Quit] {
            let (response, _, permit) =
                handle_frame(&encode(&RequestEnvelope::new(request)), &admission, &accept).await;
            assert!(matches!(response.body, ResponseBody::Ok { .. }));
            assert!(permit.is_none());
        }
        drop((large, work));
        assert!(handle_frame(&frame, &admission, &accept).await.2.is_some());
        assert!(handle_frame(&add, &admission, &accept).await.2.is_some());
    }

    #[tokio::test]
    async fn excess_imports_wait_in_order_without_reserving_every_connection() {
        let admission = Admission::new(1);
        let add = Request::LibraryAdd { paths: vec!["a.png".into()], folder: None };
        let first = admission.take(&add).await.unwrap();
        let mut queued = Vec::new();
        for _ in 0..WAITING_IMPORTS {
            let mut future = Box::pin(admission.take(&add));
            tokio::select! {
                biased;
                result = &mut future => panic!("unexpected admission: {result:?}"),
                () = std::future::ready(()) => {}
            }
            queued.push(future);
        }
        assert!(admission.take(&add).await.is_err());
        assert!(admission.take(&Request::Status).await.unwrap().is_none());
        drop(first);
        for pending in queued {
            assert!(timeout(Duration::from_secs(1), pending).await.unwrap().unwrap().is_some());
        }
    }

    #[tokio::test]
    async fn slow_large_reply_does_not_block_status_and_disconnect_releases_admission() {
        let admission = Arc::new(Admission::new(1));
        let (large_server, mut stalled) = UnixStream::pair().unwrap();
        let dispatched = Arc::new(tokio::sync::Notify::new());
        let large_handler = {
            let admission = Arc::clone(&admission);
            let dispatched = Arc::clone(&dispatched);
            tokio::spawn(async move {
                handle(large_server, Duration::from_secs(5), &admission, move |_| {
                    dispatched.notify_one();
                    std::future::ready(Response::ok(serde_json::json!({"fixture":"x".repeat(4 * proto::MAX_LINE)})))
                })
                .await;
            })
        };
        stalled.write_all(&encode(&RequestEnvelope::new(Request::LibraryList))).await.unwrap();
        timeout(Duration::from_secs(2), dispatched.notified()).await.unwrap();
        assert_eq!(admission.large.available_permits(), 0);
        let (small_server, client) = UnixStream::pair().unwrap();
        let small_handler = {
            let admission = Arc::clone(&admission);
            tokio::spawn(async move {
                handle(small_server, Duration::from_secs(5), &admission, |request| {
                    assert!(matches!(request, Request::Status));
                    std::future::ready(Response::ok(serde_json::json!({"ready":true})))
                })
                .await;
            })
        };
        let mut reader = BufReader::new(client);
        reader.get_mut().write_all(&encode(&RequestEnvelope::new(Request::LibraryList))).await.unwrap();
        assert_eq!(timeout(Duration::from_secs(2), response_code(&mut reader)).await.unwrap(), ErrorCode::Busy);
        reader.get_mut().write_all(&encode(&RequestEnvelope::new(Request::Status))).await.unwrap();
        let reply = timeout(Duration::from_secs(2), read_frame(&mut reader)).await.unwrap().unwrap().unwrap();
        assert!(
            matches!(proto::decode_response(&reply).unwrap().body, ResponseBody::Ok { data } if data["ready"]==true)
        );
        drop(stalled);
        timeout(Duration::from_secs(2), large_handler).await.unwrap().unwrap();
        assert_eq!(admission.large.available_permits(), 1);
        drop(reader);
        timeout(Duration::from_secs(2), small_handler).await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn read_frame_returns_none_on_eof() {
        let mut reader = BufReader::new(&b""[..]);
        assert!(matches!(read_frame(&mut reader).await, Ok(None)));
    }
}
