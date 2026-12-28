use std::io::Write;

use flate2::write::DeflateEncoder;
use flate2::{Compression, Decompress, FlushDecompress, Status};

pub const FILE: &str = "account.config";
const LOGIN_TOKENS: u64 = 4;
const GUARD_DATA: u64 = 5;
const TEXT: u64 = 2;
const LARGEST: usize = 1 << 20;
pub const MAX_STORED: usize = 2 * LARGEST;

struct Field<'a> {
    number: u64,
    wire: u64,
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
            if shift == 63 && *byte > 1 {
                return None;
            }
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
        let number = key >> 3;
        if number == 0 || number >= (1 << 29) {
            return None;
        }
        let wire = key & 7;
        let content = match wire {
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
        return Some(Field { number, wire, content, whole: &before[..before.len() - self.0.len()] });
    }
}

fn plain(stored: &[u8]) -> Option<Vec<u8>> {
    return plain_with_limit(stored, LARGEST);
}

fn plain_with_limit(stored: &[u8], limit: usize) -> Option<Vec<u8>> {
    if stored.len() > MAX_STORED {
        return None;
    }
    let mut decoder = Decompress::new(false);
    let mut plain = Vec::new();
    let mut chunk = [0; 8192];
    loop {
        let input = usize::try_from(decoder.total_in()).ok()?;
        let output = decoder.total_out();
        let status = decoder.decompress(stored.get(input..)?, &mut chunk, FlushDecompress::None).ok()?;
        let count = usize::try_from(decoder.total_out().checked_sub(output)?).ok()?;
        if count > limit.saturating_sub(plain.len()) {
            return None;
        }
        plain.extend_from_slice(chunk.get(..count)?);
        if status == Status::StreamEnd {
            return (usize::try_from(decoder.total_in()).ok()? == stored.len()).then_some(plain);
        }
        if count == 0 && usize::try_from(decoder.total_in()).ok()? == input {
            return None; // truncated stream, not a successfully decoded prefix
        }
    }
}

fn complete_fields(bytes: &[u8]) -> Option<Vec<Field<'_>>> {
    let mut fields = Fields(bytes);
    let mut complete = Vec::new();
    while !fields.0.is_empty() {
        complete.push(fields.next()?);
    }
    return Some(complete);
}

// A valid unknown record may have no account name; malformed or ambiguous
// records must cause sign-out to leave the entire config untouched.
enum Owner<'a> {
    Missing,
    Named(&'a str),
}

fn owner<'a>(field: &Field<'a>) -> Option<Owner<'a>> {
    if field.wire != TEXT {
        return None;
    }
    let nested = complete_fields(field.content)?;
    let mut names = nested.iter().filter(|field| field.number == 1);
    let Some(name) = names.next() else { return Some(Owner::Missing) };
    if name.wire != TEXT || names.next().is_some() {
        return None;
    }
    let name = std::str::from_utf8(name.content).ok()?;
    return Some(if name.is_empty() { Owner::Missing } else { Owner::Named(name) });
}

pub fn names(stored: &[u8]) -> Vec<String> {
    let Some(plain) = plain(stored) else { return Vec::new() };
    let Some(fields) = complete_fields(&plain) else { return Vec::new() };
    let mut names = Vec::new();
    for field in &fields {
        if field.number == LOGIN_TOKENS || field.number == GUARD_DATA {
            let Some(name) = owner(field) else { return Vec::new() };
            if field.number == LOGIN_TOKENS
                && let Owner::Named(name) = name
            {
                names.push(name.to_string());
            }
        }
    }
    return names;
}

pub fn without(stored: &[u8], name: &str) -> Option<Vec<u8>> {
    let plain = plain(stored)?;
    let fields = complete_fields(&plain)?;
    let mut kept = Vec::new();
    let mut removed = false;
    for field in &fields {
        let personal = field.number == LOGIN_TOKENS || field.number == GUARD_DATA;
        if personal && matches!(owner(field)?, Owner::Named(owner) if owner.eq_ignore_ascii_case(name)) {
            removed = true;
        } else {
            kept.extend_from_slice(field.whole);
        }
    }
    if !removed {
        return None; // do not rewrite configs not containing this account
    }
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
    fn signout_refuses_truncated_oversized_and_malformed_configs_wholly() {
        let mine = pair(4, "mine", "token");
        let theirs = pair(4, "other", "token");
        let whole = [mine.clone(), theirs.clone()].concat();
        let valid = stored(&whole);
        assert_eq!(names(&valid), ["mine", "other"]);
        assert!(plain_with_limit(&valid, whole.len() - 1).is_none());
        assert_eq!(plain_with_limit(&valid, whole.len()), Some(whole.clone()));
        assert!(without(&valid, "absent").is_none());
        for cut in 0..valid.len() {
            assert!(without(&valid[..cut], "mine").is_none(), "compressed cut at {cut}");
        }
        let bad_tail = stored(&[mine.clone(), vec![0xFF; 11]].concat());
        assert!(without(&bad_tail, "mine").is_none());
        assert!(names(&bad_tail).is_empty());
        let nested = stored(&[mine, text(4, &[0x0A, 4, b'a'])].concat());
        assert!(without(&nested, "mine").is_none());
        let trailing = [valid, vec![0]].concat();
        assert!(without(&trailing, "mine").is_none());
        assert_eq!(plain(&without(&stored(&whole), "mine").unwrap()).unwrap(), theirs);
    }

    #[test]
    fn damaged_files_name_nobody() {
        assert!(names(b"").is_empty() && names(b"not deflate").is_empty());
        let whole = pair(4, "someone", "token");
        assert!(names(&stored(&whole[..whole.len() - 3])).is_empty());
        assert!(names(&stored(&[0xFF; 40])).is_empty());
    }
}
