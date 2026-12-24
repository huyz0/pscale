//! Vectors made of vectors.

use super::{LAST_PLACE, MAX_PLACES, Place, Places, Vector, Weight, Writer, word_too_long};
use crate::dictionary::MAX_LEXEME;
use crate::refused::{Refused, refused};
use std::cmp::Ordering;

/// Without places.
pub fn strip(vector: Vector<'_>, out: &mut Vec<u8>) {
    let mut writer = Writer::new(out, vector.len(), vector.data.len());
    for (lexeme, _) in vector.iter() {
        writer.copy(lexeme, Places::default());
    }
    // What is shorter than a vector is not too long.
    let _ = writer.finish();
}

/// With this weight at each place; of the lexemes for which `chosen` is, if it
/// is given.
pub fn weigh(vector: Vector<'_>, weight: Weight, chosen: Option<&[bool]>, out: &mut Vec<u8>) {
    let count = vector.len() as u32;
    out.reserve(4 + 4 * vector.len() + vector.data.len());
    out.extend(count.to_le_bytes());
    out.extend_from_slice(vector.entries.as_flattened());
    let data = out.len();
    out.extend_from_slice(vector.data);
    let data = &mut out[data..];
    let bits = (weight as u8) << 6;
    for n in 0..vector.len() {
        if chosen.is_none_or(|chosen| chosen[n]) {
            for [_, high] in data[vector.places_at(n)].as_chunks_mut().0 {
                *high = *high & 0x3f | bits;
            }
        }
    }
}

/// Which lexemes of a vector are among these.
pub fn choose<'l>(vector: Vector<'_>, lexemes: impl IntoIterator<Item = &'l [u8]>) -> Vec<bool> {
    let mut chosen = vec![false; vector.len()];
    for lexeme in lexemes {
        if let Ok(n) = vector.find(lexeme) {
            chosen[n] = true;
        }
    }
    chosen
}

/// Without the lexemes that were chosen.
pub fn delete(vector: Vector<'_>, chosen: &[bool], out: &mut Vec<u8>) -> Result<(), Refused> {
    let mut writer = Writer::new(out, vector.len(), vector.data.len());
    for (n, (lexeme, places)) in vector.iter().enumerate() {
        if !chosen[n] {
            writer.copy(lexeme, places);
        }
    }
    writer.finish()
}

/// With only the places of these weights, and the lexemes that have any.
pub fn filter(vector: Vector<'_>, weights: &[Weight], out: &mut Vec<u8>) {
    let mut writer = Writer::new(out, vector.len(), vector.data.len());
    let kept = |place: &Place| weights.contains(&place.weight());
    for (lexeme, places) in vector.iter() {
        if places.iter().any(|place| kept(&place)) {
            writer.push(lexeme, places.iter().filter(kept));
        }
    }
    let _ = writer.finish();
}

/// Of the lexemes in an array, in any order and without places.
pub fn of_lexemes(array: &[Option<&[u8]>], out: &mut Vec<u8>) -> Result<(), Refused> {
    let mut lexemes = Vec::with_capacity(array.len());
    for lexeme in array {
        match lexeme {
            None => return Err(refused("22004", "lexeme array may not contain nulls")),
            Some([]) => {
                let what = "lexeme array may not contain empty strings";
                return Err(refused("2200F", what));
            }
            Some(long) if long.len() > MAX_LEXEME => return Err(word_too_long(long.len())),
            Some(lexeme) => lexemes.push(*lexeme),
        }
    }
    lexemes.sort_unstable();
    lexemes.dedup();
    let bytes = lexemes.iter().map(|lexeme| lexeme.len()).sum();
    let mut writer = Writer::new(out, lexemes.len(), bytes);
    for lexeme in lexemes {
        writer.push(lexeme, []);
    }
    writer.finish()
}

/// The places of the second vector's lexeme after `before` of the first one's,
/// moved by `by`.
fn moved(places: Places<'_>, before: Places<'_>, by: u16) -> impl Iterator<Item = Place> {
    let room = MAX_PLACES.saturating_sub(before.len());
    let mut full = before
        .iter()
        .next_back()
        .is_some_and(|last| last.at() == LAST_PLACE);
    places.iter().take(room).map_while(move |place| {
        if full {
            return None;
        }
        let to = Place::new(u32::from(place.at()) + u32::from(by));
        full = to.at() == LAST_PLACE;
        Some(to.weighing(place.weight()))
    })
}

/// The first vector and then the second, whose places follow those of the
/// first.
pub fn join(first: Vector<'_>, second: Vector<'_>, out: &mut Vec<u8>) -> Result<(), Refused> {
    let by = (0..first.len())
        .filter_map(|n| first.places(n).iter().next_back().map(Place::at))
        .max()
        .unwrap_or(0);
    let (room, bytes) = (
        first.len() + second.len(),
        first.data.len() + second.data.len(),
    );
    let mut writer = Writer::new(out, room, bytes + room);
    let (mut a, mut b) = (0, 0);
    while a < first.len() || b < second.len() {
        let order = match (a < first.len(), b < second.len()) {
            (true, true) => first.lexeme(a).cmp(second.lexeme(b)),
            (true, false) => Ordering::Less,
            _ => Ordering::Greater,
        };
        let lexeme = if order.is_le() {
            first.lexeme(a)
        } else {
            second.lexeme(b)
        };
        let (mut left, mut right) = (Places::default(), Places::default());
        if order.is_le() {
            left = first.places(a);
            a += 1;
        }
        if order.is_ge() {
            right = second.places(b);
            b += 1;
        }
        if left.is_empty() {
            writer.push(lexeme, moved(right, left, by));
        } else {
            writer.join(lexeme, left, moved(right, left, by));
        }
    }
    writer.finish()
}
