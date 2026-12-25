//! The length of a text in one byte, as Lucene keeps it (`SmallFloat.intToByte4`): exact up to 40,
//! and with four significant bits beyond.

/// Lengths below it are their own byte.
const FREE: u32 = 24;

/// The byte for a length.
pub fn encode(length: u32) -> u8 {
    let length = length.min(i32::MAX as u32);
    let Some(over) = length.checked_sub(FREE) else {
        return length as u8;
    };
    let bits = u32::BITS - over.leading_zeros();
    let code = match bits.checked_sub(4) {
        None => over,
        Some(shift) => over >> shift & 7 | (shift + 1) << 3,
    };
    (FREE + code) as u8
}

/// The length that a byte stands for.
pub fn decode(byte: u8) -> u32 {
    let Some(code) = u32::from(byte).checked_sub(FREE) else {
        return byte.into();
    };
    FREE + match (code >> 3).checked_sub(1) {
        None => code,
        Some(shift) => (code & 7 | 8) << shift,
    }
}
