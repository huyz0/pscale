//! The text form of a vector, and the binary one that clients see.

use super::{MAX_BYTES, MAX_PLACES, Place, Vector, Weight, Writer};
use crate::dictionary::MAX_LEXEME;
use crate::message::Message;
use crate::qsort::qsort;
use crate::refused::{INTERNAL, Refused, refused};
use std::io::Write;

/// Appends the text form.
pub fn print(vector: Vector<'_>, out: &mut Vec<u8>) {
    for (n, (lexeme, places)) in vector.iter().enumerate() {
        if n > 0 {
            out.push(b' ');
        }
        quote(lexeme, out);
        for (n, place) in places.iter().enumerate() {
            out.push(if n == 0 { b':' } else { b',' });
            // Writing to memory does not fail.
            let _ = write!(out, "{}", place.at());
            if place.weight() != Weight::D {
                out.push(place.weight().letter());
            }
        }
    }
}

/// Appends a lexeme in quotes.
pub(crate) fn quote(lexeme: &[u8], out: &mut Vec<u8>) {
    out.push(b'\'');
    for &byte in lexeme {
        if matches!(byte, b'\'' | b'\\') {
            out.push(byte);
        }
        out.push(byte);
    }
    out.push(b'\'');
}

/// Appends the binary form.
pub fn send(vector: Vector<'_>, out: &mut Vec<u8>) {
    out.extend((vector.len() as u32).to_be_bytes());
    for (lexeme, places) in vector.iter() {
        out.extend_from_slice(lexeme);
        out.push(0);
        out.extend((places.len() as u16).to_be_bytes());
        out.extend(places.iter().flat_map(|place| place.0.to_be_bytes()));
    }
}

/// Reads the binary form, and appends the value to `out`.
pub fn receive(message: &mut Message<'_>, out: &mut Vec<u8>) -> Result<(), Refused> {
    let bad = |what: &str| Err(refused(INTERNAL, what));
    let count = message.u32()? as usize;
    if count > MAX_BYTES {
        return bad("invalid size of tsvector");
    }
    let mut words: Vec<(&[u8], std::ops::Range<usize>)> = vec![];
    let (mut places, mut bytes) = (Vec::<Place>::new(), 0usize);
    for _ in 0..count {
        let lexeme = message.string()?;
        let len = usize::from(message.u16()?);
        if lexeme.is_empty() {
            return bad("invalid tsvector: empty lexeme");
        }
        if lexeme.len() > MAX_LEXEME {
            return bad("invalid tsvector: lexeme too long");
        }
        if bytes > MAX_BYTES {
            return bad("invalid tsvector: maximum total lexeme length exceeded");
        }
        if len > MAX_PLACES {
            return bad("unexpected number of tsvector positions");
        }
        bytes += lexeme.len();
        let first = places.len();
        for n in 0..len {
            let place = Place(message.u16()?);
            if n > 0 && places.last().is_some_and(|last| place.at() <= last.at()) {
                return bad("position information is misordered");
            }
            places.push(place);
        }
        if len > 0 {
            bytes = bytes.next_multiple_of(2) + 2 + 2 * len;
        }
        words.push((lexeme.as_bytes(), first..places.len()));
    }
    if bytes > MAX_BYTES {
        return bad("invalid tsvector: maximum total lexeme length exceeded");
    }
    // Lexemes that are there twice stay, in the order that Postgres gives them.
    qsort(&mut words, &|a, b| a.0.cmp(b.0));
    let mut writer = Writer::new(out, words.len(), bytes + words.len());
    for (lexeme, of) in words {
        writer.push(lexeme, places[of].iter().copied());
    }
    writer.finish()
}
