use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::PROTOCOL_VERSION;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ErrorCode {
    NotImplemented,
    Malformed,
    NotFound,
    Invalid,
    Busy,
    Internal,
    ConsentRequired,
    ToolMissing,
    Media,
    Locked,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorBody {
    pub code: ErrorCode,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Response {
    pub v: u32,
    #[serde(flatten)]
    pub body: ResponseBody,
}

impl Response {
    pub fn ok(data: Value) -> Self {
        return Self {
            v: PROTOCOL_VERSION,
            body: ResponseBody::Ok { data },
        };
    }

    pub fn err(code: ErrorCode, message: impl Into<String>) -> Self {
        return Self {
            v: PROTOCOL_VERSION,
            body: ResponseBody::Err(ErrorBody {
                code,
                message: message.into(),
            }),
        };
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "kebab-case")]
pub enum ResponseBody {
    Ok { data: Value },
    Err(ErrorBody),
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::{decode, encode};
    use serde_json::json;

    #[test]
    fn round_trip_ok_response() {
        let response = Response::ok(json!({ "paused": true }));
        let encoded = encode(&response);
        let decoded: Response = decode(&encoded).expect("decode");
        assert_eq!(decoded, response);
        let text = String::from_utf8(encoded).expect("utf8");
        assert!(text.contains("\"status\":\"ok\""), "{text}");
    }

    #[test]
    fn round_trip_error_frame() {
        let response = Response::err(ErrorCode::NotFound, "no such item");
        let encoded = encode(&response);
        let text = String::from_utf8(encoded.clone()).expect("utf8");
        assert!(text.contains("\"status\":\"err\""), "{text}");
        assert!(text.contains("\"code\":\"NOT_FOUND\""), "{text}");
        let decoded: Response = decode(&encoded).expect("decode");
        assert_eq!(decoded, response);
    }

    #[test]
    fn locked_error_code_uses_screaming_snake_wire_name() {
        let encoded = encode(&Response::err(ErrorCode::Locked, "locked"));
        let text = String::from_utf8(encoded).expect("utf8");
        assert!(text.contains("\"code\":\"LOCKED\""), "{text}");
    }
}
