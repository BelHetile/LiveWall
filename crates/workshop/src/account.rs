use std::io::{Read, Write};

use flate2::Compression;
use flate2::read::DeflateDecoder;
use flate2::write::DeflateEncoder;

pub const FILE: &str = "account.config";
const LOGIN_TOKENS: u64 = 4;
const GUARD_DATA: u64 = 5;
const TEXT: u64 = 2;
const LARGEST: u64 = 1 << 20;

struct Field<'a> {
    number: u64,
    content: &'a [u8],
    whole: &'a [u8],
}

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
    type Item = Field<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        let before = self.0;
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
        return Some(Field { number: key >> 3, content, whole: &before[..before.len() - self.0.len()] });
    }
}

fn plain(stored: &[u8]) -> Option<Vec<u8>> {
    let mut plain = Vec::new();
    DeflateDecoder::new(stored).take(LARGEST).read_to_end(&mut plain).ok()?;
    return Some(plain);
}

fn owner(entry: &[u8]) -> Option<String> {
    let name = Fields(entry).find(|field| field.number == 1)?;
    return String::from_utf8(name.content.to_vec()).ok().filter(|name| !name.is_empty());
}

pub fn names(stored: &[u8]) -> Vec<String> {
    let plain = plain(stored).unwrap_or_default();
    return Fields(&plain)
        .filter(|field| field.number == LOGIN_TOKENS)
        .filter_map(|field| owner(field.content))
        .collect();
}

pub fn without(stored: &[u8], name: &str) -> Option<Vec<u8>> {
    let plain = plain(stored)?;
    let foreign = |field: &Field<'_>| {
        let personal = field.number == LOGIN_TOKENS || field.number == GUARD_DATA;
        return !personal || owner(field.content).is_none_or(|owner| !owner.eq_ignore_ascii_case(name));
    };
    let kept: Vec<u8> = Fields(&plain).filter(foreign).flat_map(|field| field.whole.to_vec()).collect();
    let mut encoder = DeflateEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(&kept).ok()?;
    return encoder.finish().ok();
}

#[cfg(test)]
mod tests {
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
    fn signing_out_removes_one_account_and_keeps_the_rest() {
        let penalty = [&[2 << 3 | 2, 5][..], &text(1, b"a"), &[2 << 3, 1]].concat();
        let mine = [pair(4, "Someone", "token"), pair(5, "someone", "guard")].concat();
        let theirs = [pair(4, "friend", "token"), pair(5, "friend", "guard")].concat();
        let left = without(&stored(&[penalty.clone(), mine, theirs.clone()].concat()), "someone").expect("rewritten");
        assert_eq!(names(&left), ["friend"]);
        assert_eq!(plain(&left).expect("plain"), [penalty, theirs].concat());
        assert_eq!(without(b"not deflate", "someone"), None);
    }

    #[test]
    fn damaged_files_name_nobody() {
        assert!(names(b"").is_empty() && names(b"not deflate").is_empty());
        let whole = pair(4, "someone", "token");
        assert!(names(&stored(&whole[..whole.len() - 3])).is_empty());
        assert!(names(&stored(&[0xFF; 40])).is_empty());
    }
}
