use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use crate::Error;
use crate::reader::Reader;

const MAGIC: &str = "PKGV";
const WRITTEN_VERSION: &str = "PKGV0001";
const MAX_ENTRIES: usize = 65_536;
const HEAD: u64 = 64 * 1024;

#[derive(Debug)]
struct Entry {
    name: String,
    start: usize,
    end: usize,
}

#[derive(Debug)]
pub struct Package {
    entries: Vec<Entry>,
    index: HashMap<String, usize>,
    bytes: Vec<u8>,
}

fn entries(bytes: &[u8]) -> Result<Vec<Entry>, Error> {
    let mut reader = Reader::new(bytes);
    if !reader.string()?.starts_with(MAGIC) {
        return Err(Error::Format("not a Wallpaper Engine package"));
    }
    let mut listed = Vec::new();
    for _ in 0..reader.count(MAX_ENTRIES)? {
        listed.push((reader.string()?, reader.size()?, reader.size()?));
    }
    let base = reader.position();
    let entry = |(name, offset, length): (String, usize, usize)| {
        let start = base.checked_add(offset).ok_or(Error::Truncated)?;
        return Ok(Entry { name, start, end: start.checked_add(length).ok_or(Error::Truncated)? });
    };
    return listed.into_iter().map(entry).collect();
}

pub fn read_one(path: &Path, name: &str) -> Result<Vec<u8>, Error> {
    let mut file = File::open(path)?;
    let mut head = Vec::new();
    let entries = loop {
        // Twice as much every time: a damaged list may go on to the end of a large file.
        let more = file.by_ref().take(HEAD.max(head.len() as u64)).read_to_end(&mut head)?;
        match entries(&head) {
            Err(Error::Truncated) if more > 0 => {}
            found => break found?,
        }
    };
    let wanted = key(name);
    let entry = entries.iter().rfind(|entry| key(&entry.name) == wanted);
    let entry = entry.ok_or_else(|| Error::Missing(name.to_string()))?;
    let length = entry.end - entry.start;
    file.seek(SeekFrom::Start(entry.start as u64))?;
    let mut bytes = Vec::new();
    file.take(length as u64).read_to_end(&mut bytes)?;
    return if bytes.len() == length { Ok(bytes) } else { Err(Error::Truncated) };
}

impl Package {
    pub fn open(path: &Path) -> Result<Self, Error> {
        return Self::parse(std::fs::read(path)?);
    }

    pub fn parse(bytes: Vec<u8>) -> Result<Self, Error> {
        let entries = entries(&bytes)?;
        if entries.iter().any(|entry| entry.end > bytes.len()) {
            return Err(Error::Truncated);
        }
        let index = entries.iter().enumerate().map(|(index, entry)| (key(&entry.name), index)).collect();
        return Ok(Self { entries, index, bytes });
    }

    pub fn into_bytes(self) -> Vec<u8> {
        return self.bytes;
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        return self.entries.iter().map(|entry| entry.name.as_str());
    }

    pub fn get(&self, name: &str) -> Option<&[u8]> {
        let entry = &self.entries[*self.index.get(&key(name))?];
        return self.bytes.get(entry.start..entry.end);
    }

    pub fn extended(&self, extra: &[(&str, &[u8])]) -> Result<Vec<u8>, Error> {
        let replaced: Vec<String> = extra.iter().map(|(name, _)| key(name)).collect();
        let kept = self.names().filter(|name| !replaced.contains(&key(name)));
        let mut files: Vec<(&str, &[u8])> = kept.filter_map(|name| Some((name, self.get(name)?))).collect();
        files.extend_from_slice(extra);
        return pack(&files);
    }
}

pub fn pack(files: &[(&str, &[u8])]) -> Result<Vec<u8>, Error> {
    let mut out = Vec::new();
    put_string(&mut out, WRITTEN_VERSION)?;
    put_size(&mut out, files.len())?;
    let mut offset = 0;
    for (name, data) in files {
        put_string(&mut out, name)?;
        put_size(&mut out, offset)?;
        put_size(&mut out, data.len())?;
        offset += data.len();
    }
    for (_, data) in files {
        out.extend_from_slice(data);
    }
    return Ok(out);
}

fn key(name: &str) -> String {
    return name.replace('\\', "/").to_ascii_lowercase();
}

fn put_size(out: &mut Vec<u8>, size: usize) -> Result<(), Error> {
    let size = u32::try_from(size).map_err(|_| Error::Format("the scene is too large"))?;
    out.extend_from_slice(&size.to_le_bytes());
    return Ok(());
}

fn put_string(out: &mut Vec<u8>, text: &str) -> Result<(), Error> {
    put_size(out, text.len())?;
    out.extend_from_slice(text.as_bytes());
    return Ok(());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Vec<u8> {
        return pack(&[("scene.json", b"{}"), ("materials/Sky.tex", b"pixels"), ("empty.txt", b"")]).expect("pack");
    }

    #[test]
    fn files_survive_a_round_trip() {
        let package = Package::parse(sample()).expect("parse");
        assert_eq!(package.names().collect::<Vec<_>>(), ["scene.json", "materials/Sky.tex", "empty.txt"]);
        assert_eq!(package.get("scene.json"), Some(&b"{}"[..]));
        assert_eq!(package.get("materials/Sky.tex"), Some(&b"pixels"[..]));
        assert_eq!(package.get("empty.txt"), Some(&b""[..]));
        assert_eq!(package.get("missing"), None);
    }

    #[test]
    fn names_match_like_windows_paths() {
        let package = Package::parse(sample()).expect("parse");
        assert_eq!(package.get("MATERIALS\\sky.TEX"), Some(&b"pixels"[..]));
    }

    #[test]
    fn extending_replaces_files_and_keeps_the_rest() {
        let package = Package::parse(sample()).expect("parse");
        let bytes = package.extended(&[("Scene.json", b"[1]"), ("project.json", b"{\"a\":1}")]).expect("extend");
        let extended = Package::parse(bytes).expect("parse again");
        assert_eq!(extended.names().count(), 4);
        assert_eq!(extended.get("scene.json"), Some(&b"[1]"[..]));
        assert_eq!(extended.get("project.json"), Some(&b"{\"a\":1}"[..]));
        assert_eq!(extended.get("materials/sky.tex"), Some(&b"pixels"[..]));
    }

    #[test]
    fn one_file_is_read_without_the_rest() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("scene.pkg");
        std::fs::write(&path, sample()).expect("write");
        assert_eq!(read_one(&path, "materials/sky.tex").expect("read"), b"pixels");
        assert_eq!(read_one(&path, "empty.txt").expect("read"), b"");
        assert!(matches!(read_one(&path, "gone"), Err(Error::Missing(_))));
        let names: Vec<String> = (0..4000).map(|index| format!("materials/{index:040}.tex")).collect();
        let many: Vec<(&str, &[u8])> = names.iter().map(|name| (name.as_str(), &b"x"[..])).collect();
        std::fs::write(&path, pack(&many).expect("pack")).expect("write");
        assert_eq!(read_one(&path, &names[3999]).expect("a long list"), b"x");
        std::fs::write(&path, &sample()[..60]).expect("write");
        assert!(read_one(&path, "materials/sky.tex").is_err());
    }

    #[test]
    fn damaged_packages_are_refused() {
        let bytes = sample();
        for length in 0..bytes.len() {
            assert!(Package::parse(bytes[..length].to_vec()).is_err(), "cut at {length}");
        }
        assert!(Package::parse(b"\x04\0\0\0RIFF\0\0\0\0".to_vec()).is_err());
        assert!(Package::parse(b"\x08\0\0\0PKGV0001\xff\xff\xff\xff".to_vec()).is_err());
    }
}
