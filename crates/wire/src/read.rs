//! A cursor over one message body: the field readers every decoder uses.
//! Ported from `pgprox-proto`'s `read.rs` (OQ-51). Every read checks the
//! remaining length first, so a truncated or lying body is an error, never a
//! panic or an out-of-bounds slice.

/// Why a field could not be read.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FieldError {
    /// The body ended before the field did.
    Truncated,
    /// A string had no terminating NUL.
    Unterminated,
    /// A string was not UTF-8.
    NotUtf8,
    /// A count or length was negative where Postgres requires otherwise.
    Negative,
}

/// Reads fields front to back from a borrowed body.
#[derive(Clone, Copy, Debug)]
pub struct Reader<'a> {
    rest: &'a [u8],
}

impl<'a> Reader<'a> {
    /// A reader at the start of `body`.
    pub fn new(body: &'a [u8]) -> Self {
        Self { rest: body }
    }

    /// The bytes not yet read.
    pub fn rest(&self) -> &'a [u8] {
        self.rest
    }

    /// True when every byte has been read.
    pub fn is_empty(&self) -> bool {
        self.rest.is_empty()
    }

    /// One byte.
    pub fn u8(&mut self) -> Result<u8, FieldError> {
        let (&b, rest) = self.rest.split_first().ok_or(FieldError::Truncated)?;
        self.rest = rest;
        Ok(b)
    }

    /// A big-endian `i16`.
    pub fn i16(&mut self) -> Result<i16, FieldError> {
        Ok(i16::from_be_bytes(self.array()?))
    }

    /// A big-endian `u16`.
    pub fn u16(&mut self) -> Result<u16, FieldError> {
        Ok(u16::from_be_bytes(self.array()?))
    }

    /// A big-endian `i32`.
    pub fn i32(&mut self) -> Result<i32, FieldError> {
        Ok(i32::from_be_bytes(self.array()?))
    }

    /// A big-endian `u32`.
    pub fn u32(&mut self) -> Result<u32, FieldError> {
        Ok(u32::from_be_bytes(self.array()?))
    }

    /// A count as Postgres sends it: an `i16` that must not be negative.
    pub fn count16(&mut self) -> Result<usize, FieldError> {
        usize::try_from(self.i16()?).map_err(|_| FieldError::Negative)
    }

    /// `n` raw bytes.
    pub fn bytes(&mut self, n: usize) -> Result<&'a [u8], FieldError> {
        if self.rest.len() < n {
            return Err(FieldError::Truncated);
        }
        let (head, rest) = self.rest.split_at(n);
        self.rest = rest;
        Ok(head)
    }

    /// A NUL-terminated string, without its NUL.
    pub fn cstr(&mut self) -> Result<&'a str, FieldError> {
        let bytes = self.cbytes()?;
        std::str::from_utf8(bytes).map_err(|_| FieldError::NotUtf8)
    }

    /// A NUL-terminated byte string, without its NUL.
    pub fn cbytes(&mut self) -> Result<&'a [u8], FieldError> {
        let end = memchr::memchr(0, self.rest).ok_or(FieldError::Unterminated)?;
        let s = &self.rest[..end];
        self.rest = &self.rest[end + 1..];
        Ok(s)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N], FieldError> {
        let b = self.bytes(N)?;
        let mut a = [0u8; N];
        a.copy_from_slice(b);
        Ok(a)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_every_field_kind_and_refuses_truncation() {
        let body = [
            0x01, 0x00, 0x02, 0x00, 0x00, 0x00, 0x03, b'h', b'i', 0, 0xff, 0xfe,
        ];
        let mut r = Reader::new(&body);
        assert_eq!(r.u8(), Ok(1));
        assert_eq!(r.i16(), Ok(2));
        assert_eq!(r.i32(), Ok(3));
        assert_eq!(r.cstr(), Ok("hi"));
        assert_eq!(r.rest(), &[0xff, 0xfe]);
        assert_eq!(r.i32(), Err(FieldError::Truncated));
        assert_eq!(r.bytes(2), Ok(&[0xff, 0xfe][..]));
        assert!(r.is_empty());
        assert_eq!(r.u8(), Err(FieldError::Truncated));
        assert_eq!(r.cstr(), Err(FieldError::Unterminated));
    }

    #[test]
    fn refuses_negative_counts_and_bad_utf8() {
        assert_eq!(
            Reader::new(&[0xff, 0xff]).count16(),
            Err(FieldError::Negative)
        );
        assert_eq!(Reader::new(&[0x00, 0x05]).count16(), Ok(5));
        assert_eq!(
            Reader::new(&[0xc3, 0x28, 0]).cstr(),
            Err(FieldError::NotUtf8)
        );
        assert_eq!(Reader::new(&[0, 0, 0, 7]).u32(), Ok(7));
        assert_eq!(Reader::new(&[0xff, 0xfe]).u16(), Ok(0xfffe));
    }
}
