use crate::Error;

const TAG_LENGTH: usize = 9;

pub struct Reader<'a> {
    bytes: &'a [u8],
    position: usize,
}

impl<'a> Reader<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        return Self { bytes, position: 0 };
    }

    pub fn position(&self) -> usize {
        return self.position;
    }

    pub fn rest(&self) -> usize {
        return self.bytes.len().saturating_sub(self.position);
    }

    pub fn seek(&mut self, position: usize) {
        self.position = position.min(self.bytes.len());
    }

    pub fn find(&mut self, name: &str) -> bool {
        let rest = self.bytes.get(self.position..).unwrap_or_default();
        let place = rest.windows(TAG_LENGTH).position(|tag| {
            return tag.starts_with(name.as_bytes()) && tag[4..8].iter().all(u8::is_ascii_digit) && tag[8] == 0;
        });
        self.position += place.unwrap_or(0);
        return place.is_some();
    }

    pub fn take(&mut self, length: usize) -> Result<&'a [u8], Error> {
        let end = self.position.checked_add(length).ok_or(Error::Truncated)?;
        let slice = self.bytes.get(self.position..end).ok_or(Error::Truncated)?;
        self.position = end;
        return Ok(slice);
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N], Error> {
        let mut out = [0; N];
        out.copy_from_slice(self.take(N)?);
        return Ok(out);
    }

    pub fn u16(&mut self) -> Result<u16, Error> {
        return Ok(u16::from_le_bytes(self.array()?));
    }

    pub fn u32(&mut self) -> Result<u32, Error> {
        return Ok(u32::from_le_bytes(self.array()?));
    }

    pub fn i32(&mut self) -> Result<i32, Error> {
        return Ok(i32::from_le_bytes(self.array()?));
    }

    pub fn f32(&mut self) -> Result<f32, Error> {
        return Ok(f32::from_le_bytes(self.array()?));
    }

    pub fn floats<const N: usize>(&mut self) -> Result<[f32; N], Error> {
        let mut out = [0.0; N];
        for slot in &mut out {
            *slot = self.f32()?;
        }
        return Ok(out);
    }

    pub fn size(&mut self) -> Result<usize, Error> {
        return usize::try_from(self.u32()?).map_err(|_| Error::Truncated);
    }

    pub fn count(&mut self, limit: usize) -> Result<usize, Error> {
        let count = self.size()?;
        if count > limit {
            return Err(Error::Format("the file lists too many entries"));
        }
        return Ok(count);
    }

    pub fn string(&mut self) -> Result<String, Error> {
        let length = self.size()?;
        return Ok(String::from_utf8_lossy(self.take(length)?).into_owned());
    }

    pub fn word(&mut self) -> Result<&'a str, Error> {
        let rest = self.bytes.get(self.position..).unwrap_or_default();
        let length = rest.iter().position(|byte| *byte == 0).ok_or(Error::Truncated)?;
        let text = std::str::from_utf8(self.take(length)?).map_err(|_| Error::Format("unreadable name"))?;
        self.take(1)?;
        return Ok(text);
    }

    pub fn tag(&mut self) -> Result<&'a str, Error> {
        let bytes = self.take(TAG_LENGTH)?;
        return std::str::from_utf8(&bytes[..TAG_LENGTH - 1]).map_err(|_| Error::Format("unreadable section header"));
    }
}
