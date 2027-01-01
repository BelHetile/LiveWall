use std::cell::RefCell;
use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::time::SystemTime;

use crate::Error;
use crate::files::{MAX_PREVIEW_BYTES, open_regular, read_limited, read_regular};
use crate::reader::Reader;

const MAGIC: &str = "PKGV";
const WRITTEN_VERSION: &str = "PKGV0001";
const MAX_ENTRIES: usize = 65_536;
const MAX_NAME: usize = 4096;
const MAX_HEADER: usize = 16 * 1024 * 1024;
const HEAD: usize = 64 * 1024;
// Bound both the on-disk scene reader and the fully resident editor/importer.
pub(crate) const MAX_PACKAGE_BYTES: usize = 512 * 1024 * 1024;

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

fn name(reader: &mut Reader<'_>, limit: usize) -> Result<String, Error> {
    let length = reader.size()?;
    if length > limit {
        return Err(Error::Format("the scene package name is too long"));
    }
    return Ok(String::from_utf8_lossy(reader.take(length)?).into_owned());
}

fn entries(bytes: &[u8]) -> Result<Vec<Entry>, Error> {
    let mut reader = Reader::new(bytes);
    if !name(&mut reader, 32)?.starts_with(MAGIC) {
        return Err(Error::Format("not a Wallpaper Engine package"));
    }
    let mut listed = Vec::new();
    for _ in 0..reader.count(MAX_ENTRIES)? {
        listed.push((name(&mut reader, MAX_NAME)?, reader.size()?, reader.size()?));
        if reader.position() > MAX_HEADER {
            return Err(Error::Format("the scene package header exceeds the 16 MiB limit"));
        }
    }
    let base = reader.position();
    let entry = |(name, offset, length): (String, usize, usize)| {
        let start = base.checked_add(offset).ok_or(Error::Truncated)?;
        return Ok(Entry { name, start, end: start.checked_add(length).ok_or(Error::Truncated)? });
    };
    return listed.into_iter().map(entry).collect();
}

pub fn read_one(path: &Path, name: &str) -> Result<Vec<u8>, Error> {
    return read_one_bounded(path, name, MAX_HEADER, MAX_PREVIEW_BYTES);
}

pub(crate) fn read_document(path: &Path, name: &str) -> Result<Vec<u8>, Error> {
    return read_one_bounded(path, name, MAX_HEADER, crate::files::MAX_DOCUMENT_BYTES);
}

fn read_one_bounded(path: &Path, name: &str, header_limit: usize, entry_limit: usize) -> Result<Vec<u8>, Error> {
    let mut file = open_regular(path)?;
    let total = file.metadata()?.len();
    let entries = read_index(&mut file, header_limit)?;
    let wanted = key(name);
    let entry = entries.iter().rfind(|entry| key(&entry.name) == wanted);
    let entry = entry.ok_or_else(|| Error::Missing(name.to_string()))?;
    let length = entry.end - entry.start;
    if length > entry_limit {
        return Err(Error::Format("the scene package member exceeds its size limit"));
    }
    if entry.end as u64 > total {
        return Err(Error::Truncated);
    }
    file.seek(SeekFrom::Start(entry.start as u64))?;
    let bytes = read_limited(file.take(length as u64), length)?;
    return if bytes.len() == length { Ok(bytes) } else { Err(Error::Truncated) };
}

fn read_index(file: &mut File, header_limit: usize) -> Result<Vec<Entry>, Error> {
    let mut head = Vec::new();
    loop {
        // Exponential reads are bounded independently of a large, damaged package.
        let room = header_limit.saturating_sub(head.len());
        if room == 0 {
            return Err(Error::Format("the scene package header exceeds its size limit"));
        }
        let more = file.by_ref().take(HEAD.max(head.len()).min(room) as u64).read_to_end(&mut head)?;
        match entries(&head) {
            Err(Error::Truncated) if more > 0 => {}
            found => return found,
        }
    }
}

// Keep the original open file for the lifetime of the scene. A rename must not switch it to an unrelated package.
pub(crate) struct OnDisk {
    file: RefCell<File>,
    entries: Vec<Entry>,
    index: HashMap<String, usize>,
    length: u64,
    modified: SystemTime,
    #[cfg(unix)]
    changed: (i64, i64),
}

#[cfg(unix)]
fn changed(metadata: &std::fs::Metadata) -> (i64, i64) {
    use std::os::unix::fs::MetadataExt;
    (metadata.ctime(), metadata.ctime_nsec())
}

impl OnDisk {
    pub fn open(path: &Path) -> Result<Self, Error> {
        let mut file = open_regular(path)?;
        let metadata = file.metadata()?;
        let (length, modified) = (metadata.len(), metadata.modified()?);
        if length > MAX_PACKAGE_BYTES as u64 {
            return Err(Error::Format("the scene package exceeds the 512 MiB limit"));
        }
        let entries = read_index(&mut file, MAX_HEADER)?;
        if entries.iter().any(|entry| entry.end as u64 > length) {
            return Err(Error::Truncated);
        }
        let index = entries.iter().enumerate().map(|(index, entry)| (key(&entry.name), index)).collect();
        let package = Self {
            file: RefCell::new(file),
            entries,
            index,
            length,
            modified,
            #[cfg(unix)]
            changed: changed(&metadata),
        };
        package.verify(&package.file.borrow())?;
        return Ok(package);
    }

    fn verify(&self, file: &File) -> Result<(), Error> {
        let metadata = file.metadata()?;
        #[cfg(unix)]
        if changed(&metadata) != self.changed {
            return Err(Error::Format("the open scene package changed"));
        }
        if metadata.len() != self.length || metadata.modified()? != self.modified {
            return Err(Error::Format("the open scene package changed"));
        }
        return Ok(());
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        return self.entries.iter().map(|entry| entry.name.as_str());
    }

    pub fn contains(&self, name: &str) -> bool {
        return self.index.contains_key(&key(name));
    }

    pub fn read(&self, name: &str, limit: usize) -> Result<Option<Vec<u8>>, Error> {
        let Some(index) = self.index.get(&key(name)) else { return Ok(None) };
        let entry = &self.entries[*index];
        let length = entry.end - entry.start;
        if length > limit {
            return Err(Error::Format("the scene member exceeds its size limit"));
        }
        let mut file = self.file.borrow_mut();
        self.verify(&file)?;
        file.seek(SeekFrom::Start(entry.start as u64))?;
        let bytes = read_limited((&mut *file).take(length as u64), length)?;
        self.verify(&file)?;
        if bytes.len() != length {
            return Err(Error::Truncated);
        }
        return Ok(Some(bytes));
    }
}

impl Package {
    pub fn open(path: &Path) -> Result<Self, Error> {
        return Self::parse(read_regular(path, MAX_PACKAGE_BYTES)?);
    }

    pub fn parse(bytes: Vec<u8>) -> Result<Self, Error> {
        if bytes.len() > MAX_PACKAGE_BYTES {
            return Err(Error::Format("the scene package exceeds the 512 MiB limit"));
        }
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
        // Preserve the effective last-wins name lookup without replicating
        // earlier duplicates (a crafted package can alias a large data range).
        let kept = self.entries.iter().enumerate().filter(|(index, entry)| {
            let name = key(&entry.name);
            self.index.get(&name) == Some(index) && !replaced.contains(&name)
        });
        let mut files: Vec<(&str, &[u8])> = kept
            .filter_map(|(_, entry)| Some((entry.name.as_str(), self.bytes.get(entry.start..entry.end)?)))
            .collect();
        files.extend_from_slice(extra);
        return pack(&files);
    }
}

pub fn pack(files: &[(&str, &[u8])]) -> Result<Vec<u8>, Error> {
    return pack_with_limit(files, MAX_PACKAGE_BYTES);
}

pub(crate) fn pack_with_limit(files: &[(&str, &[u8])], limit: usize) -> Result<Vec<u8>, Error> {
    if files.len() > MAX_ENTRIES {
        return Err(Error::Format("the scene package has too many members"));
    }
    let mut header = 8 + WRITTEN_VERSION.len();
    let mut payload = 0usize;
    for (name, data) in files {
        if name.len() > MAX_NAME {
            return Err(Error::Format("the scene package name is too long"));
        }
        header = header.checked_add(12 + name.len()).ok_or(Error::Format("the scene package header is too large"))?;
        payload = payload.checked_add(data.len()).ok_or(Error::Format("the scene package is too large"))?;
        if header > MAX_HEADER {
            return Err(Error::Format("the scene package header exceeds the 16 MiB limit"));
        }
        if header.checked_add(payload).is_none_or(|total| total > limit) {
            return Err(Error::Format("the scene package exceeds its size limit"));
        }
    }
    let total = header
        .checked_add(payload)
        .filter(|total| *total <= limit)
        .ok_or(Error::Format("the scene package exceeds its size limit"))?;
    let mut out = Vec::new();
    out.try_reserve_exact(total).map_err(|_| Error::Format("not enough memory for the scene package"))?;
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

    // A changed file may still have the same size and saved mtime. Prefer a reload over mixing assets from two revisions.
    #[cfg(unix)]
    #[test]
    fn a_changed_unix_stamp_invalidates_even_an_otherwise_identical_open_package() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("scene.pkg");
        std::fs::write(&path, sample()).unwrap();
        let mut opened = OnDisk::open(&path).unwrap();
        assert_eq!(opened.read("scene.json", 10).unwrap().as_deref(), Some(b"{}".as_slice()));
        // Model the prior observation without a sleep or filesystem timestamp-resolution assumption.
        opened.changed.0 = opened.changed.0.wrapping_sub(1);
        assert!(matches!(opened.read("scene.json", 10), Err(Error::Format("the open scene package changed"))));
        let fresh = OnDisk::open(&path).unwrap();
        assert_eq!(fresh.read("scene.json", 10).unwrap().as_deref(), Some(b"{}".as_slice()));
    }

    #[test]
    fn package_bounds_are_checked_before_allocating_or_seeking() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("scene.pkg");
        std::fs::write(&path, sample()).unwrap();
        assert!(read_one_bounded(&path, "materials/sky.tex", 24, 16).is_err());
        assert!(read_one_bounded(&path, "materials/sky.tex", 256, 5).is_err());
        assert_eq!(read_one_bounded(&path, "materials/sky.tex", 256, 6).unwrap(), b"pixels");
        let data = [1; 32];
        assert!(pack_with_limit(&[("a", &data), ("b", &data)], 96).is_err());
        assert!(pack_with_limit(&[], 3).is_err());
        assert!(pack(&[(&"x".repeat(MAX_NAME + 1), b"")]).is_err());
        assert!(Package::open(dir.path()).is_err());
    }

    #[test]
    fn repacking_keeps_effective_duplicate_names_once() {
        let packed = Package::parse(pack(&[("a", b"old"), ("A", b"new")]).unwrap()).unwrap();
        let repacked = Package::parse(packed.extended(&[("project.json", b"{}")]).unwrap()).unwrap();
        assert_eq!(repacked.get("a"), Some(&b"new"[..]));
        assert_eq!(repacked.names().count(), 2);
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
