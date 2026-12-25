use std::io::Read;

use flate2::read::DeflateDecoder;

pub const FILE: &str = "account.config";
const LOGIN_TOKENS: u64 = 4;
const TEXT: u64 = 2;
const LARGEST: u64 = 1 << 20;

struct Fields<'a>(&'a [u8]);

impl<'a> Fields<'a> {
    fn number(&mut self) -> Option<u64> {
        let mut value = 0;
        for shift in (0..64).step_by(7) {
            let (byte, rest) = self.0.split_first()?;
            self.0 = rest;
            value |= u64::from(byte & 0x7F) << shift;
            if byte & 0x80 == 0 {
                return Some(value);
            }
        }
        return None;
    }

    fn take(&mut self, length: usize) -> Option<&'a [u8]> {
        let (part, rest) = self.0.split_at_checked(length)?;
        self.0 = rest;
        return Some(part);
    }
}

impl<'a> Iterator for Fields<'a> {
    type Item = (u64, &'a [u8]);

    fn next(&mut self) -> Option<Self::Item> {
        let key = self.number()?;
        let content = match key & 7 {
            0 => {
                self.number()?;
                &[]
            }
            1 => self.take(8)?,
            TEXT => {
                let length = usize::try_from(self.number()?).ok()?;
                self.take(length)?
            }
            5 => self.take(4)?,
            _ => return None,
        };
        return Some((key >> 3, content));
    }
}

pub fn names(stored: &[u8]) -> Vec<String> {
    let mut plain = Vec::new();
    if DeflateDecoder::new(stored).take(LARGEST).read_to_end(&mut plain).is_err() {
        return Vec::new();
    }
    let name = |entry: &[u8]| {
        let (_, name) = Fields(entry).find(|(field, _)| *field == 1)?;
        return String::from_utf8(name.to_vec()).ok().filter(|name| !name.is_empty());
    };
    return Fields(&plain).filter(|(field, _)| *field == LOGIN_TOKENS).filter_map(|(_, entry)| name(entry)).collect();
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use flate2::Compression;
    use flate2::write::DeflateEncoder;

    use super::*;

    fn text(field: u8, content: &[u8]) -> Vec<u8> {
        let length = u8::try_from(content.len()).expect("short");
        return [&[field << 3 | 2, length][..], content].concat();
    }

    fn stored(plain: &[u8]) -> Vec<u8> {
        let mut encoder = DeflateEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(plain).expect("write");
        return encoder.finish().expect("finish");
    }

    fn pair(field: u8, key: &str, value: &str) -> Vec<u8> {
        return text(field, &[text(1, key.as_bytes()), text(2, value.as_bytes())].concat());
    }

    #[test]
    fn the_account_with_a_saved_login_is_found() {
        let penalty = [&[2 << 3 | 2, 5][..], &text(1, b"a"), &[2 << 3, 1]].concat();
        let plain = [penalty, pair(4, "someone", "token"), pair(5, "other", "guard")].concat();
        assert_eq!(names(&stored(&plain)), ["someone"]);
    }

    #[test]
    fn damaged_files_name_nobody() {
        assert!(names(b"").is_empty() && names(b"not deflate").is_empty());
        let whole = pair(4, "someone", "token");
        assert!(names(&stored(&whole[..whole.len() - 3])).is_empty());
        assert!(names(&stored(&[0xFF; 40])).is_empty());
    }
}
