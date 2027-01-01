use crate::format::error::{PkgError, Result};

pub(crate) struct BinReader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> BinReader<'a> {
    pub const fn new(data: &'a [u8]) -> Self {
        return Self { data, pos: 0 };
    }

    pub const fn position(&self) -> usize {
        return self.pos;
    }

    pub const fn remaining(&self) -> usize {
        return self.data.len().saturating_sub(self.pos);
    }

    pub fn seek(&mut self, offset: usize, context: &'static str) -> Result<()> {
        if offset > self.data.len() {
            return Err(PkgError::UnexpectedEof {
                context,
                offset: self.pos,
            });
        }
        self.pos = offset;
        return Ok(());
    }

    pub fn read_u8(&mut self, context: &'static str) -> Result<u8> {
        let b = self.read_exact(1, context)?;
        return Ok(b[0]);
    }

    pub fn peek_slice(&self, len: usize) -> Option<&'a [u8]> {
        let end = self.pos.checked_add(len)?;
        return self.data.get(self.pos..end);
    }

    pub fn read_exact(&mut self, len: usize, context: &'static str) -> Result<&'a [u8]> {
        let end = self.pos.checked_add(len).ok_or(PkgError::UnexpectedEof {
            context,
            offset: self.pos,
        })?;
        let slice = self
            .data
            .get(self.pos..end)
            .ok_or(PkgError::UnexpectedEof {
                context,
                offset: self.pos,
            })?;
        self.pos = end;
        return Ok(slice);
    }

    pub fn read_u16(&mut self, context: &'static str) -> Result<u16> {
        let b = self.read_exact(2, context)?;
        return Ok(u16::from_le_bytes([b[0], b[1]]));
    }

    pub fn read_u32(&mut self, context: &'static str) -> Result<u32> {
        let b = self.read_exact(4, context)?;
        return Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    }

    pub fn read_i32(&mut self, context: &'static str) -> Result<i32> {
        let b = self.read_exact(4, context)?;
        return Ok(i32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    }

    pub fn read_f32(&mut self, context: &'static str) -> Result<f32> {
        let b = self.read_exact(4, context)?;
        return Ok(f32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    }

    pub fn read_nul_string(&mut self, max_len: usize, context: &'static str) -> Result<String> {
        let rest = &self.data[self.pos..];
        let search_limit = rest.len().min(max_len.saturating_add(1));
        let nul_idx = rest[..search_limit]
            .iter()
            .position(|&b| b == 0)
            .ok_or_else(|| {
                if rest.len() > max_len {
                    return PkgError::OutOfBounds {
                        context: format!("{context} missing NUL terminator within {max_len} bytes"),
                    };
                }
                return PkgError::UnexpectedEof {
                    context,
                    offset: self.pos,
                };
            })?;
        let slice = &rest[..nul_idx];
        self.pos += nul_idx + 1;
        let s = std::str::from_utf8(slice).map_err(|_| PkgError::InvalidUtf8 { context })?;
        return Ok(s.to_string());
    }
}
