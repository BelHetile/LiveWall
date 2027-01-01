use std::fmt;

use steamroom::enums::EResultError;
use steamroom::error::ConnectionError;
use steamroom_client::login::LoginError;
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FailureKind {
    Offline,
    NotOwned,
    SignInRequired,
    NotFound,
    InvalidPassword,
    InvalidGuardCode,
    TooManyAttempts,
    SignInFailed,
    Message(String),
}

impl fmt::Display for FailureKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        return match self {
            Self::Offline => formatter.write_str("couldn’t reach Steam"),
            Self::NotOwned => formatter.write_str("this account does not own Wallpaper Engine"),
            Self::SignInRequired => formatter.write_str("sign in required"),
            Self::NotFound => formatter.write_str("not found"),
            Self::InvalidPassword => formatter.write_str("invalid account name or password"),
            Self::InvalidGuardCode => formatter.write_str("invalid Steam Guard code"),
            Self::TooManyAttempts => formatter.write_str("too many attempts"),
            Self::SignInFailed => formatter.write_str("Steam sign-in failed"),
            Self::Message(message) => formatter.write_str(message),
        };
    }
}

#[derive(Debug, Error)]
pub enum Error {
    #[error("http: {0}")]
    Http(#[from] reqwest::Error),
    #[error("steam returned {status} for {url}")]
    Status { url: String, status: u16 },
    #[error("response from {url} is larger than {limit} bytes")]
    TooLargeBody { url: String, limit: usize },
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
    #[error("protobuf: {0}")]
    Decode(#[from] prost::DecodeError),
    #[error("unexpected steam response: {0}")]
    Parse(String),
    #[error("workshop item {0} was not found")]
    NotFound(u64),
    #[error("this account does not own Wallpaper Engine")]
    NotOwned,
    #[error("this needs a Steam Community web session")]
    SignInRequired,
    #[error("unsafe path: {0}")]
    UnsafePath(String),
    #[error("item is {size} bytes, over the {limit} byte limit")]
    ItemTooLarge { size: u64, limit: u64 },
    #[error("item has {count} files, over the {limit} file limit")]
    TooManyFiles { count: usize, limit: usize },
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("steam: {0}")]
    Steam(#[from] steamroom::Error),
    #[error("login: {0}")]
    Login(#[from] steamroom_client::login::LoginError),
    #[error("saved Steam login: {0}")]
    SavedLogin(&'static str),
    #[error("invalid input: {0}")]
    InvalidInput(String),
    #[error("download failed: {0}")]
    Download(String),
    #[error("nothing to download for item {0}")]
    NoContent(u64),
    #[error("{0} timed out")]
    Timeout(&'static str),
}

const INVALID_EMAIL_CODE: i32 = 65;
const EXPIRED_EMAIL_CODE: i32 = 71;

impl Error {
    fn refusal(&self) -> Option<EResultError> {
        let connection = match self {
            Self::Login(LoginError::LogonFailed(result)) => return Some(*result),
            Self::Steam(steamroom::Error::Connection(error))
            | Self::Login(LoginError::Transport(steamroom::Error::Connection(error))) => error,
            _ => return None,
        };
        return match connection {
            ConnectionError::ServiceMethodFailed(result) | ConnectionError::LogonFailed(result) => {
                Some(*result)
            }
            _ => None,
        };
    }

    fn refusal_kind(&self, result: EResultError) -> FailureKind {
        return match result {
            EResultError::NoConnection
            | EResultError::Busy
            | EResultError::Timeout
            | EResultError::ServiceUnavailable => FailureKind::Offline,
            EResultError::InvalidPassword => FailureKind::InvalidPassword,
            EResultError::RateLimitExceeded | EResultError::LoginDeniedThrottle => {
                FailureKind::TooManyAttempts
            }
            EResultError::TwoFactorCodeMismatch
            | EResultError::Unknown(INVALID_EMAIL_CODE | EXPIRED_EMAIL_CODE) => {
                FailureKind::InvalidGuardCode
            }
            _ if matches!(self, Self::Login(_)) => FailureKind::SignInFailed,
            _ => FailureKind::Message(self.to_string()),
        };
    }

    pub fn is_invalid_guard_code(&self) -> bool {
        return self.failure() == FailureKind::InvalidGuardCode;
    }

    pub fn failure(&self) -> FailureKind {
        if let Some(result) = self.refusal() {
            return self.refusal_kind(result);
        }
        return match self {
            Self::NotOwned => FailureKind::NotOwned,
            Self::SignInRequired => FailureKind::SignInRequired,
            Self::NotFound(_) => FailureKind::NotFound,
            Self::Http(_)
            | Self::Timeout(_)
            | Self::Status { .. }
            | Self::Login(LoginError::Transport(_))
            | Self::Steam(steamroom::Error::Connection(_)) => FailureKind::Offline,
            Self::Login(LoginError::InvalidPassword) => FailureKind::InvalidPassword,
            Self::Login(LoginError::InvalidGuardCode) => FailureKind::InvalidGuardCode,
            Self::Login(_) => FailureKind::SignInFailed,
            other => FailureKind::Message(other.to_string()),
        };
    }
}

pub type Result<T> = std::result::Result<T, Error>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failures_keep_their_typed_meaning() {
        assert_eq!(
            Error::Login(LoginError::InvalidPassword).failure(),
            FailureKind::InvalidPassword
        );
        assert_eq!(
            Error::Login(LoginError::MissingField("client_id")).failure(),
            FailureKind::SignInFailed
        );
        assert_eq!(
            Error::Login(LoginError::InvalidGuardCode).failure(),
            FailureKind::InvalidGuardCode
        );
        assert!(Error::Login(LoginError::InvalidGuardCode).is_invalid_guard_code());
        assert!(!Error::Login(LoginError::InvalidPassword).is_invalid_guard_code());
        let connection = || {
            return steamroom::Error::Connection(
                steamroom::error::ConnectionError::DnsResolutionFailed,
            );
        };
        assert_eq!(Error::Steam(connection()).failure(), FailureKind::Offline);
        assert_eq!(
            Error::Login(LoginError::Transport(connection())).failure(),
            FailureKind::Offline
        );
        let other = Error::Steam(steamroom::Error::Connection(
            steamroom::error::ConnectionError::RequestFailed,
        ));
        assert_eq!(other.failure(), FailureKind::Offline);
        let refused = |result| {
            return Error::Login(LoginError::Transport(steamroom::Error::Connection(
                ConnectionError::ServiceMethodFailed(result),
            )));
        };
        assert!(refused(EResultError::Unknown(65)).is_invalid_guard_code());
        assert_eq!(
            refused(EResultError::RateLimitExceeded).failure(),
            FailureKind::TooManyAttempts
        );
        assert_eq!(
            refused(EResultError::Expired).failure(),
            FailureKind::SignInFailed
        );
        let parse = Error::Steam(steamroom::Error::Parse(
            steamroom::error::ParseError::UnexpectedEof,
        ));
        assert!(matches!(parse.failure(), FailureKind::Message(_)));
        assert_eq!(Error::NotOwned.failure(), FailureKind::NotOwned);
        assert_eq!(Error::SignInRequired.failure(), FailureKind::SignInRequired);
        assert_eq!(Error::NotFound(7).failure(), FailureKind::NotFound);
    }
}
