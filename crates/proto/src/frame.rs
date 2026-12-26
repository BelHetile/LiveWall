use std::path::PathBuf;

use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::MAX_LINE;
use crate::response::Response;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("frame exceeds {MAX_LINE} bytes")]
    TooLong,
    #[error("malformed frame: {0}")]
    Malformed(#[from] serde_json::Error),
}

pub fn encode<T: Serialize>(value: &T) -> Vec<u8> {
    let mut bytes = serde_json::to_vec(value).unwrap_or_default();
    bytes.push(b'\n');
    return bytes;
}

pub fn decode<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, Error> {
    let trimmed = trim(bytes);
    if trimmed.len() > MAX_LINE {
        return Err(Error::TooLong);
    }
    return Ok(serde_json::from_slice(trimmed)?);
}

pub fn decode_response(bytes: &[u8]) -> Result<Response, Error> {
    return Ok(serde_json::from_slice(trim(bytes))?);
}

pub fn socket_path() -> PathBuf {
    if let Some(path) = std::env::var_os("LIVEWALL_SOCKET") {
        return PathBuf::from(path);
    }
    let mut path = std::env::home_dir().unwrap_or_default();
    path.push("Library/Application Support/LiveWall");
    path.push("control.sock");
    return path;
}

fn trim(mut bytes: &[u8]) -> &[u8] {
    while let [first, rest @ ..] = bytes {
        if !first.is_ascii_whitespace() {
            break;
        }
        bytes = rest;
    }
    while let [rest @ .., last] = bytes {
        if !last.is_ascii_whitespace() {
            break;
        }
        bytes = rest;
    }
    return bytes;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::request::Request;

    #[test]
    fn rejects_oversize() {
        let mut bytes = vec![b'"'; MAX_LINE + 16];
        bytes.push(b'\n');
        assert!(matches!(decode::<Request>(&bytes), Err(Error::TooLong)));
    }

    #[test]
    fn rejects_malformed() {
        assert!(matches!(
            decode::<Request>(b"not json\n"),
            Err(Error::Malformed(_))
        ));
        assert!(matches!(decode::<Request>(b"\n"), Err(Error::Malformed(_))));
        assert!(matches!(
            decode::<Request>(b"{\"cmd\":\"bogus\"}\n"),
            Err(Error::Malformed(_))
        ));
    }
}
