use super::{EncodingError, EncodingLimits, bound};

pub(super) struct Writer {
    data: Vec<u8>,
    limits: EncodingLimits,
    items: usize,
}

impl Writer {
    pub fn new(limits: EncodingLimits) -> Self {
        Self {
            data: Vec::new(),
            limits,
            items: 0,
        }
    }
    pub fn finish(self) -> Vec<u8> {
        self.data
    }
    fn item(&mut self) -> Result<(), EncodingError> {
        if self.items >= self.limits.max_items {
            return Err(EncodingError::Limit {
                resource: "items",
                limit: self.limits.max_items,
            });
        }
        self.items += 1;
        Ok(())
    }
    pub fn raw(&mut self, data: &[u8]) -> Result<(), EncodingError> {
        if data.len() > self.limits.max_bytes.saturating_sub(self.data.len()) {
            return Err(EncodingError::Limit {
                resource: "bytes",
                limit: self.limits.max_bytes,
            });
        }
        self.data.extend_from_slice(data);
        Ok(())
    }
    pub fn head(&mut self, major: u8, value: u64) -> Result<(), EncodingError> {
        self.item()?;
        let prefix = major << 5;
        match value {
            0..=23 => self.raw(&[prefix | value as u8]),
            24..=255 => self.raw(&[prefix | 24, value as u8]),
            256..=65535 => {
                self.raw(&[prefix | 25])?;
                self.raw(&(value as u16).to_be_bytes())
            }
            65536..=4294967295 => {
                self.raw(&[prefix | 26])?;
                self.raw(&(value as u32).to_be_bytes())
            }
            _ => {
                self.raw(&[prefix | 27])?;
                self.raw(&value.to_be_bytes())
            }
        }
    }
    pub fn uint(&mut self, value: u64) -> Result<(), EncodingError> {
        self.head(0, value)
    }
    pub fn signed(&mut self, value: i64) -> Result<(), EncodingError> {
        if value >= 0 {
            self.uint(value as u64)
        } else {
            self.head(1, value.unsigned_abs() - 1)
        }
    }
    pub fn array(&mut self, len: usize) -> Result<(), EncodingError> {
        bound(len, self.limits.max_array_len, "array length")?;
        self.head(4, len as u64)
    }
    pub fn text(&mut self, text: &str) -> Result<(), EncodingError> {
        bound(text.len(), self.limits.max_string_bytes, "string bytes")?;
        self.head(3, text.len() as u64)?;
        self.raw(text.as_bytes())
    }
    pub fn bytes(&mut self, bytes: &[u8]) -> Result<(), EncodingError> {
        self.head(2, bytes.len() as u64)?;
        self.raw(bytes)
    }
    pub fn simple(&mut self, byte: u8) -> Result<(), EncodingError> {
        self.item()?;
        self.raw(&[byte])
    }
}

pub(super) struct Reader<'a> {
    data: &'a [u8],
    pub offset: usize,
    limits: EncodingLimits,
    items: usize,
}

impl<'a> Reader<'a> {
    pub fn new(data: &'a [u8], limits: EncodingLimits) -> Result<Self, EncodingError> {
        bound(data.len(), limits.max_bytes, "bytes")?;
        Ok(Self {
            data,
            offset: 0,
            limits,
            items: 0,
        })
    }
    pub fn error(&self, reason: &'static str) -> EncodingError {
        EncodingError::Malformed {
            offset: self.offset,
            reason,
        }
    }
    pub fn finish(&self) -> Result<(), EncodingError> {
        if self.offset != self.data.len() {
            return Err(self.error("trailing bytes"));
        }
        Ok(())
    }
    pub fn raw(&mut self, len: usize) -> Result<&'a [u8], EncodingError> {
        let end = self
            .offset
            .checked_add(len)
            .filter(|end| *end <= self.data.len())
            .ok_or_else(|| self.error("truncated input"))?;
        let bytes = &self.data[self.offset..end];
        self.offset = end;
        Ok(bytes)
    }
    pub fn peek(&self) -> Result<u8, EncodingError> {
        self.data
            .get(self.offset)
            .copied()
            .ok_or_else(|| self.error("truncated input"))
    }
    pub fn simple(&mut self) -> Result<u8, EncodingError> {
        if self.items >= self.limits.max_items {
            return Err(EncodingError::Limit {
                resource: "items",
                limit: self.limits.max_items,
            });
        }
        self.items += 1;
        Ok(self.raw(1)?[0])
    }
    pub fn head(&mut self, major: u8) -> Result<u64, EncodingError> {
        let first = self.simple()?;
        if first >> 5 != major {
            return Err(self.error("unexpected CBOR major type"));
        }
        let additional = first & 31;
        let (value, minimum) = match additional {
            0..=23 => return Ok(u64::from(additional)),
            24 => (u64::from(self.raw(1)?[0]), 24),
            25 => (
                u64::from(u16::from_be_bytes(
                    self.raw(2)?
                        .try_into()
                        .map_err(|_| self.error("truncated integer"))?,
                )),
                256,
            ),
            26 => (
                u64::from(u32::from_be_bytes(
                    self.raw(4)?
                        .try_into()
                        .map_err(|_| self.error("truncated integer"))?,
                )),
                65536,
            ),
            27 => (
                u64::from_be_bytes(
                    self.raw(8)?
                        .try_into()
                        .map_err(|_| self.error("truncated integer"))?,
                ),
                4294967296,
            ),
            _ => return Err(self.error("indefinite or reserved length")),
        };
        if value < minimum {
            return Err(self.error("nonminimal integer or length"));
        }
        Ok(value)
    }
    pub fn uint(&mut self) -> Result<u64, EncodingError> {
        self.head(0)
    }
    pub fn signed(&mut self) -> Result<i64, EncodingError> {
        let major = self.peek()? >> 5;
        if major > 1 {
            return Err(self.error("expected signed integer"));
        }
        let value = i64::try_from(self.head(major)?)
            .map_err(|_| self.error("signed integer out of range"))?;
        Ok(if major == 0 { value } else { -1 - value })
    }
    pub fn array(&mut self) -> Result<usize, EncodingError> {
        let len =
            usize::try_from(self.head(4)?).map_err(|_| self.error("array length out of range"))?;
        bound(len, self.limits.max_array_len, "array length")?;
        if len > self.data.len() - self.offset {
            return Err(self.error("truncated array"));
        }
        Ok(len)
    }
    pub fn bytes(&mut self) -> Result<&'a [u8], EncodingError> {
        let len =
            usize::try_from(self.head(2)?).map_err(|_| self.error("byte length out of range"))?;
        self.raw(len)
    }
    pub fn text(&mut self) -> Result<&'a str, EncodingError> {
        let len =
            usize::try_from(self.head(3)?).map_err(|_| self.error("text length out of range"))?;
        bound(len, self.limits.max_string_bytes, "string bytes")?;
        std::str::from_utf8(self.raw(len)?).map_err(|_| self.error("invalid UTF-8"))
    }
}
