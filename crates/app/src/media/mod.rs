pub mod apple;
pub mod av;
pub mod ffmpeg;
pub mod optimize;
pub mod orient;
pub mod plan;
pub(crate) mod privacy_transaction;
pub mod probe;
pub mod thumb;
pub(crate) mod transaction;

use std::sync::OnceLock;

use tokio::sync::Semaphore;

const MEDIA_CONCURRENCY: usize = 3;

static LIMITER: OnceLock<Semaphore> = OnceLock::new();

#[derive(Debug, thiserror::Error)]
pub enum TranscodeError {
    #[error("the conversion was canceled")]
    Cancelled,
    #[error("the file has no video track")]
    NoVideo,
    #[error("{0}")]
    Failed(String),
}

pub fn limiter() -> &'static Semaphore {
    return LIMITER.get_or_init(|| Semaphore::new(MEDIA_CONCURRENCY));
}
