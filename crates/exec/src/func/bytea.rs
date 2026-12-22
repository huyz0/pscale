//! The `bytea` half of `varlena.c`, and `encode.c`.

use memchr::memmem;

use super::kernel::{Bytea, Float4, Float8, Int4, Int8, Out, Text};
use super::string::{bits, put, slice};
use super::table;
use crate::error::{ExecError, Result, SqlState};
use crate::scalar::bytes::{HEX, char_at, decode_escape, decode_hex};
use crate::scalar::ops::int_out_of_range;
use crate::types::TypeKind;

table! {
    6163 "bit_count" (b: Bytea) -> Int8 = Ok(b.iter().map(|x| i64::from(x.count_ones())).sum());
    1810 "bit_length" (b: Bytea) -> Int4 = bits(b.len());
    2015 "btrim" (b: Bytea, set: Bytea) -> Bytea |out| = put(trim(b, set, true, true), out);
    1947 "decode" (s: Text, format: Text) -> Bytea |out| = decode(s, format, out);
    1946 "encode" (b: Bytea, format: Text) -> Text |out| = encode(b, format, out);
    2425 "float4send" (x: Float4) -> Bytea |out| = put(&x.to_be_bytes(), out);
    2427 "float8send" (x: Float8) -> Bytea |out| = put(&x.to_be_bytes(), out);
    723 "get_bit" (b: Bytea, n: Int8) -> Int4 = bit(b, n).map(|(i, k)| i32::from(b[i] >> k & 1));
    721 "get_byte" (b: Bytea, n: Int4) -> Int4 = index(b.len() as i64, n.into()).map(|i| b[i].into());
    2010 "length" (b: Bytea) -> Int4 = Ok(b.len() as i32);
    6195 "ltrim" (b: Bytea, set: Bytea) -> Bytea |out| = put(trim(b, set, true, false), out);
    720 "octet_length" (b: Bytea) -> Int4 = Ok(b.len() as i32);
    749 "overlay" (b: Bytea, with: Bytea, from: Int4, n: Int4) -> Bytea |out| = overlay(b, with, from, n, out);
    752 "overlay" (b: Bytea, with: Bytea, from: Int4) -> Bytea |out| = overlay(b, with, from, with.len() as i32, out);
    2014 "position" (b: Bytea, find: Bytea) -> Int4 = Ok(memmem::find(b, find).map_or(0, |at| at as i32 + 1));
    6196 "rtrim" (b: Bytea, set: Bytea) -> Bytea |out| = put(trim(b, set, false, true), out);
    724 "set_bit" (b: Bytea, n: Int8, to: Int4) -> Bytea |out| = set_bit(b, n, to, out);
    1845 "to_ascii" (_s: Text) -> Text |_out| = Err(not_ascii());
    722 "set_byte" (b: Bytea, n: Int4, to: Int4) -> Bytea |out| = set_byte(b, n, to, out);
    2085 "substr" (b: Bytea, from: Int4, n: Int4) -> Bytea |out| = put(part(b, from, Some(n))?, out);
    2086 "substr" (b: Bytea, from: Int4) -> Bytea |out| = put(part(b, from, None)?, out);
    2012 "substring" (b: Bytea, from: Int4, n: Int4) -> Bytea |out| = put(part(b, from, Some(n))?, out);
    2013 "substring" (b: Bytea, from: Int4) -> Bytea |out| = put(part(b, from, None)?, out);
}

fn invalid(message: impl Into<String>) -> ExecError {
    ExecError::new(SqlState::InvalidParameterValue, message)
}

/// It reads LATIN1 and three more, which no database here is.
fn not_ascii() -> ExecError {
    let message = "encoding conversion from UTF8 to ASCII not supported";
    ExecError::new(SqlState::FeatureNotSupported, message)
}

/// `n`, if there are more than `n` places.
fn index(places: i64, n: i64) -> Result<usize> {
    if !(0..places).contains(&n) {
        return Err(ExecError::new(
            SqlState::ArraySubscriptError,
            format!("index {n} out of valid range, 0..{}", places - 1),
        ));
    }
    Ok(n as usize)
}

/// The byte bit `n` is in and its place there, from the lowest.
fn bit(b: &[u8], n: i64) -> Result<(usize, usize)> {
    let n = index(b.len() as i64 * 8, n)?;
    Ok((n / 8, n % 8))
}

fn set_byte(b: &[u8], n: i32, to: i32, out: &mut Out<'_>) -> Result<()> {
    let i = index(b.len() as i64, n.into())?;
    out.put(b)?;
    out.written()[i] = to as u8;
    Ok(())
}

fn set_bit(b: &[u8], n: i64, to: i32, out: &mut Out<'_>) -> Result<()> {
    let (i, k) = bit(b, n)?;
    if !(0..=1).contains(&to) {
        return Err(invalid("new bit must be 0 or 1"));
    }
    out.put(b)?;
    let byte = &mut out.written()[i];
    *byte = *byte & !(1 << k) | (to as u8) << k;
    Ok(())
}

fn part(b: &[u8], from: i32, count: Option<i32>) -> Result<&[u8]> {
    let (start, take) = slice(from, count)?;
    let b = &b[start.min(b.len())..];
    Ok(&b[..take.unwrap_or(b.len()).min(b.len())])
}

fn overlay(b: &[u8], with: &[u8], from: i32, n: i32, out: &mut Out<'_>) -> Result<()> {
    if from <= 0 {
        return Err(ExecError::new(
            SqlState::SubstringError,
            "negative substring length not allowed",
        ));
    }
    let after = from
        .checked_add(n)
        .ok_or_else(|| int_out_of_range(TypeKind::Int4))?;
    out.put(part(b, 1, Some(from - 1))?)?;
    out.put(with)?;
    put(part(b, after, None)?, out)
}

fn trim<'a>(b: &'a [u8], set: &[u8], start: bool, end: bool) -> &'a [u8] {
    let kept = |x: &u8| !set.contains(x);
    let from = if start {
        b.iter().position(kept).unwrap_or(b.len())
    } else {
        0
    };
    let b = &b[from..];
    let to = if end {
        b.iter().rposition(kept).map_or(0, |i| i + 1)
    } else {
        b.len()
    };
    &b[..to]
}

/// The formats of `encode` and `decode`.
enum Format {
    Hex,
    Base64,
    Escape,
}

impl Format {
    fn named(name: &[u8]) -> Result<Format> {
        Ok(match name {
            n if n.eq_ignore_ascii_case(b"hex") => Format::Hex,
            n if n.eq_ignore_ascii_case(b"base64") => Format::Base64,
            n if n.eq_ignore_ascii_case(b"escape") => Format::Escape,
            n => {
                let n = String::from_utf8_lossy(n);
                return Err(invalid(format!("unrecognized encoding: \"{n}\"")));
            }
        })
    }
}

fn encode(b: &[u8], format: &[u8], out: &mut Out<'_>) -> Result<()> {
    match Format::named(format)? {
        Format::Hex => {
            out.reserve(2 * b.len())?;
            let to = out.buffer();
            let from = to.len();
            to.resize(from + 2 * b.len(), 0);
            for (d, x) in to[from..].as_chunks_mut::<2>().0.iter_mut().zip(b) {
                *d = [HEX[usize::from(x >> 4)], HEX[usize::from(x & 15)]];
            }
        }
        Format::Base64 => encode_base64(b, out)?,
        Format::Escape => {
            out.reserve(b.len())?;
            for &x in b {
                match x {
                    b'\\' => out.put(b"\\\\")?,
                    1..=127 => out.byte(x)?,
                    _ => out.put(&[b'\\', b'0' + (x >> 6), b'0' + (x >> 3 & 7), b'0' + (x & 7)])?,
                }
            }
        }
    }
    Ok(())
}

fn decode(s: &[u8], format: &[u8], out: &mut Out<'_>) -> Result<()> {
    let format = Format::named(format)?;
    out.reserve(s.len())?;
    match format {
        Format::Hex => decode_hex(s, out.buffer()),
        Format::Base64 => decode_base64(s, out),
        Format::Escape => decode_escape(s, out.buffer()),
    }
}

const BASE64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
/// Bytes on a line of 76 characters.
const LINE: usize = 57;

fn encode_base64(b: &[u8], out: &mut Out<'_>) -> Result<()> {
    out.reserve(b.len().div_ceil(3) * 4 + b.len() / LINE)?;
    let digits = |n: u32| [18, 12, 6, 0].map(|k| BASE64[(n >> k & 63) as usize]);
    for line in b.chunks(LINE) {
        let (threes, rest) = line.as_chunks::<3>();
        let to = out.buffer();
        let from = to.len();
        to.resize(from + 4 * threes.len(), 0);
        for (d, &[a, b, c]) in to[from..].as_chunks_mut::<4>().0.iter_mut().zip(threes) {
            *d = digits(u32::from_be_bytes([0, a, b, c]));
        }
        match *rest {
            [a] => {
                let [x, y, ..] = digits(u32::from(a) << 16);
                out.put(&[x, y, b'=', b'='])?;
            }
            [a, b] => {
                let [x, y, z, _] = digits(u32::from(a) << 16 | u32::from(b) << 8);
                out.put(&[x, y, z, b'='])?;
            }
            _ => {}
        }
        // Also after a last line that is full.
        if line.len() == LINE {
            out.byte(b'\n')?;
        }
    }
    Ok(())
}

/// Each byte's value as a base 64 digit, or 255.
const VALUES: [u8; 256] = {
    let mut t = [255; 256];
    let mut i = 0;
    while i < 64 {
        t[BASE64[i] as usize] = i as u8;
        i += 1;
    }
    t
};

fn decode_base64(s: &[u8], out: &mut Out<'_>) -> Result<()> {
    let (mut buf, mut count) = (0u32, 0);
    // How many digits a group cut short by `=` had.
    let mut end = 0;
    for (i, &c) in s.iter().enumerate() {
        let value = match c {
            b' ' | b'\t' | b'\n' | b'\r' => continue,
            b'=' => {
                if end == 0 {
                    if count < 2 {
                        return Err(invalid("unexpected \"=\" while decoding base64 sequence"));
                    }
                    end = count;
                }
                0
            }
            _ => match VALUES[usize::from(c)] {
                255 => {
                    let c = char_at(s, i);
                    return Err(invalid(format!(
                        "invalid symbol \"{c}\" found while decoding base64 sequence"
                    )));
                }
                v => v,
            },
        };
        buf = buf << 6 | u32::from(value);
        count += 1;
        if count == 4 {
            let [_, bytes @ ..] = buf.to_be_bytes();
            out.put(&bytes[..if end == 0 { 3 } else { end - 1 }])?;
            (buf, count) = (0, 0);
        }
    }
    if count != 0 {
        return Err(invalid("invalid base64 end sequence")
            .with_hint("Input data is missing padding, is truncated, or is otherwise corrupted."));
    }
    Ok(())
}
