use serde::de::DeserializeOwned;

pub fn parse<T: DeserializeOwned>(bytes: &[u8]) -> serde_json::Result<T> {
    return match serde_json::from_slice(bytes) {
        Ok(value) => Ok(value),
        Err(_) => serde_json::from_slice(&strict(bytes)),
    };
}

fn strict(bytes: &[u8]) -> Vec<u8> {
    let source = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    let mut out: Vec<u8> = Vec::with_capacity(source.len());
    let mut comma = None;
    let mut index = 0;
    while let Some(&byte) = source.get(index) {
        match byte {
            b'"' => {
                comma = None;
                let end = string_end(source, index);
                out.extend_from_slice(&source[index..end]);
                index = end;
                continue;
            }
            b'/' if source.get(index + 1) == Some(&b'/') => {
                index += source[index..]
                    .iter()
                    .position(|byte| *byte == b'\n')
                    .unwrap_or(source.len() - index);
                continue;
            }
            b'/' if source.get(index + 1) == Some(&b'*') => {
                index += source[index + 2..]
                    .windows(2)
                    .position(|pair| pair == b"*/")
                    .map_or(source.len() - index, |at| at + 4);
                continue;
            }
            b',' => comma = Some(out.len()),
            b'}' | b']' => {
                if let Some(at) = comma.take() {
                    out[at] = b' ';
                }
            }
            _ if byte.is_ascii_whitespace() => {}
            _ => comma = None,
        }
        out.push(byte);
        index += 1;
    }
    return out;
}

fn string_end(source: &[u8], start: usize) -> usize {
    let mut index = start + 1;
    while let Some(&byte) = source.get(index) {
        match byte {
            b'\\' => index += 2,
            b'"' => return index + 1,
            _ => index += 1,
        }
    }
    return source.len();
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    #[test]
    fn accepts_comments_trailing_commas_and_a_byte_order_mark() {
        let text = "\u{feff}{ // one\n \"url\": \"http://a/*b*/\", /* two */ \"list\": [1, 2, ], \"x\": \"a, }\\\"\", }";
        let value: Value = parse(text.as_bytes()).expect("lenient");
        assert_eq!(
            value,
            json!({ "url": "http://a/*b*/", "list": [1, 2], "x": "a, }\"" })
        );
    }

    #[test]
    fn broken_input_is_an_error() {
        for text in ["", "{", "\"open", "/*", "{\"a\": \"\\", "//"] {
            assert!(parse::<Value>(text.as_bytes()).is_err(), "{text}");
        }
    }
}
