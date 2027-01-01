use crate::error::{Error, Result};
use std::time::Duration;

pub const PUBLIC_BODY_LIMIT: usize = 8 * 1024 * 1024;
pub const DETAILS_BODY_LIMIT: usize = 4 * 1024 * 1024;
pub const ITEM_PAGE_BODY_LIMIT: usize = 2 * 1024 * 1024;

#[derive(Clone)]
pub struct Http {
    client: reqwest::Client,
}

impl Http {
    pub fn new() -> Result<Self> {
        steamroom::tls::ensure_crypto_provider();
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(15))
            .timeout(Duration::from_secs(30))
            .read_timeout(Duration::from_secs(30))
            .redirect(reqwest::redirect::Policy::limited(5))
            .user_agent("LiveWall Workshop/2.1 (+https://github.com/BelHetile/LiveWall)")
            .build()?;
        return Ok(Self { client });
    }

    pub async fn get_limited(&self, url: &str, limit: usize) -> Result<String> {
        let bytes = self.get_bytes(url, limit).await?;
        return Ok(String::from_utf8_lossy(&bytes).into_owned());
    }

    pub async fn get(&self, url: &str) -> Result<String> {
        return self.get_limited(url, PUBLIC_BODY_LIMIT).await;
    }

    pub async fn get_bytes(&self, url: &str, limit: usize) -> Result<Vec<u8>> {
        let response = self.client.get(url).send().await?;
        return read_body(url, response, limit).await;
    }

    pub async fn post_form(&self, url: &str, form: &[(String, String)]) -> Result<String> {
        let body = form_encode(form);
        let response = self
            .client
            .post(url)
            .header(
                reqwest::header::CONTENT_TYPE,
                "application/x-www-form-urlencoded",
            )
            .body(body)
            .send()
            .await?;
        let bytes = read_body(url, response, DETAILS_BODY_LIMIT).await?;
        return Ok(String::from_utf8_lossy(&bytes).into_owned());
    }
}

fn form_encode(form: &[(String, String)]) -> String {
    let mut out = String::new();
    for (key, value) in form {
        if !out.is_empty() {
            out.push('&');
        }
        push_form(&mut out, key);
        out.push('=');
        push_form(&mut out, value);
    }
    return out;
}

fn push_form(out: &mut String, value: &str) {
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'*' => {
                out.push(char::from(byte));
            }
            b' ' => out.push('+'),
            other => {
                out.push('%');
                let _ = std::fmt::Write::write_fmt(out, format_args!("{other:02X}"));
            }
        }
    }
}

async fn read_body(url: &str, mut response: reqwest::Response, limit: usize) -> Result<Vec<u8>> {
    let status = response.status();
    if !status.is_success() {
        return Err(Error::Status {
            url: url.to_string(),
            status: status.as_u16(),
        });
    }
    if let Some(length) = response.content_length()
        && length > limit as u64
    {
        return Err(Error::TooLargeBody {
            url: url.to_string(),
            limit,
        });
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        if bytes.len().saturating_add(chunk.len()) > limit {
            return Err(Error::TooLargeBody {
                url: url.to_string(),
                limit,
            });
        }
        bytes.extend_from_slice(&chunk);
    }
    return Ok(bytes);
}
