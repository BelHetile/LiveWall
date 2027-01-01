use std::collections::HashMap;
use std::fs::File;
use std::io::{BufReader, Read, Seek};
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};

use crate::Error;
use crate::project::inside;

const MAX_MAGIC: u32 = 32;
const MAX_NAME: u32 = 4096;
const MAX_ENTRIES: u32 = 100_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Span {
    offset: u64,
    len: u32,
}

#[derive(Debug)]
pub struct Package {
    file: File,
    entries: HashMap<String, Span>,
}

impl Package {
    pub fn open(path: &Path) -> Result<Self, Error> {
        let file = File::open(path)?;
        let size = file.metadata()?.len();
        let mut reader = BufReader::new(&file);
        if !text(&mut reader, MAX_MAGIC)?.starts_with("PKGV") {
            return Err(Error::Package("unknown format"));
        }
        let count = number(&mut reader)?;
        if count > MAX_ENTRIES {
            return Err(Error::Package("too many files"));
        }
        let mut entries = HashMap::new();
        for _ in 0..count {
            let name = text(&mut reader, MAX_NAME)?;
            let offset = u64::from(number(&mut reader)?);
            let len = number(&mut reader)?;
            entries.insert(normal(&name), Span { offset, len });
        }
        let base = reader.stream_position()?;
        for span in entries.values_mut() {
            span.offset += base;
            if span.offset + u64::from(span.len) > size {
                return Err(Error::Package("a file is cut off"));
            }
        }
        return Ok(Self { file, entries });
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        return self.entries.keys().map(String::as_str);
    }

    pub fn contains(&self, name: &str) -> bool {
        return self.entries.contains_key(&normal(name));
    }

    pub fn read(&self, name: &str) -> Result<Vec<u8>, Error> {
        let span = self
            .entries
            .get(&normal(name))
            .ok_or_else(|| Error::Missing(name.to_string()))?;
        let mut bytes = vec![0; span.len as usize];
        self.file.read_exact_at(&mut bytes, span.offset)?;
        return Ok(bytes);
    }
}

pub fn find(dir: &Path, file: &str) -> Option<PathBuf> {
    return [Path::new(file).with_extension("pkg"), "scene.pkg".into()]
        .iter()
        .filter_map(|name| inside(dir, name.to_str()?).ok())
        .find(|path| path.is_file());
}

fn normal(name: &str) -> String {
    let name = name.replace('\\', "/");
    return name
        .trim_start_matches("./")
        .trim_start_matches('/')
        .to_ascii_lowercase();
}

fn number(reader: &mut impl Read) -> Result<u32, Error> {
    let mut bytes = [0; 4];
    reader
        .read_exact(&mut bytes)
        .map_err(|_| Error::Package("the file list is cut off"))?;
    return Ok(u32::from_le_bytes(bytes));
}

fn text(reader: &mut impl Read, max: u32) -> Result<String, Error> {
    let len = number(reader)?;
    if len > max {
        return Err(Error::Package("a name is too long"));
    }
    let mut bytes = vec![0; len as usize];
    reader
        .read_exact(&mut bytes)
        .map_err(|_| Error::Package("the file list is cut off"))?;
    return Ok(String::from_utf8_lossy(&bytes).into_owned());
}

#[cfg(test)]
pub fn build(files: &[(&str, &[u8])]) -> Vec<u8> {
    let size = |len: usize| u32::try_from(len).expect("small").to_le_bytes();
    let mut out = Vec::new();
    out.extend(size(8));
    out.extend(b"PKGV0001");
    out.extend(size(files.len()));
    let mut offset = 0;
    for (name, data) in files {
        out.extend(size(name.len()));
        out.extend(name.as_bytes());
        out.extend(size(offset));
        out.extend(size(data.len()));
        offset += data.len();
    }
    for (_, data) in files {
        out.extend(*data);
    }
    return out;
}

#[cfg(test)]
pub fn stored(files: &[(&str, &[u8])]) -> Package {
    let file = tempfile::NamedTempFile::new().expect("file");
    std::fs::write(file.path(), build(files)).expect("write");
    return Package::open(file.path()).expect("package");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn saved(bytes: &[u8]) -> tempfile::NamedTempFile {
        let file = tempfile::NamedTempFile::new().expect("file");
        std::fs::write(file.path(), bytes).expect("write");
        return file;
    }

    #[test]
    fn reads_files_by_name() {
        let file = saved(&build(&[
            ("scene.json", b"{}"),
            ("materials/A.tex", b"abc"),
        ]));
        let package = Package::open(file.path()).expect("open");
        assert_eq!(package.names().count(), 2);
        assert_eq!(package.read("materials\\a.tex").expect("read"), b"abc");
        assert_eq!(package.read("./scene.json").expect("read"), b"{}");
        assert!(matches!(package.read("gone"), Err(Error::Missing(_))));
    }

    #[test]
    fn every_cut_is_an_error() {
        let whole = build(&[("scene.json", b"{}"), ("a", b"abc")]);
        for len in 0..whole.len() {
            assert!(Package::open(saved(&whole[..len]).path()).is_err(), "{len}");
        }
    }

    #[test]
    fn huge_counts_are_refused_before_reading() {
        let mut bytes = build(&[]);
        bytes.truncate(12);
        bytes.extend(u32::MAX.to_le_bytes());
        assert!(matches!(
            Package::open(saved(&bytes).path()),
            Err(Error::Package("too many files"))
        ));
    }
}
