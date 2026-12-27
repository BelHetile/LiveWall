pub mod account;
pub mod depot;
pub mod link;
pub mod search;

pub const APP: u32 = 431_960;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("Steam sent a page LiveWall can’t read")]
    Unreadable,
    #[error("Steam couldn't complete this Workshop request. Try again.")]
    Unavailable,
}
