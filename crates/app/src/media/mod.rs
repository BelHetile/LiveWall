pub mod apple;
pub mod av;
pub mod ffmpeg;
pub mod optimize;
pub mod orient;
pub mod plan;
pub mod probe;
pub mod thumb;

use std::io;
use std::sync::OnceLock;

use objc2_core_foundation::{CFMutableData, CFRetained, CFString};
use objc2_core_graphics::CGImage;
use objc2_image_io::CGImageDestination;
use tokio::sync::Semaphore;

const MEDIA_CONCURRENCY: usize = 3;

static LIMITER: OnceLock<Semaphore> = OnceLock::new();

#[derive(Debug, thiserror::Error)]
pub enum TranscodeError {
    #[error("optimize cancelled")]
    Cancelled,
    #[error("the file has no video track")]
    NoVideo,
    #[error("{0}")]
    Failed(String),
}

fn limiter() -> &'static Semaphore {
    return LIMITER.get_or_init(|| Semaphore::new(MEDIA_CONCURRENCY));
}

pub fn encode_image(image: &CFRetained<CGImage>, kind: &str, label: &str) -> io::Result<Vec<u8>> {
    let data = CFMutableData::new(None, 0)
        .ok_or_else(|| io::Error::other(format!("cannot allocate {label} data")))?;
    let kind = CFString::from_str(kind);
    let destination = unsafe { CGImageDestination::with_data(&data, &kind, 1, None) }
        .ok_or_else(|| io::Error::other("cannot create image destination"))?;
    unsafe { destination.add_image(image, None) };
    if !unsafe { destination.finalize() } {
        return Err(io::Error::other(format!("cannot finalize {label}")));
    }
    let bytes = unsafe {
        std::slice::from_raw_parts(data.byte_ptr(), usize::try_from(data.length()).unwrap_or(0))
    };
    return Ok(bytes.to_vec());
}
