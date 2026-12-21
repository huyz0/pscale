//! The nesting depth of an encoded parse tree, measured without recursion.
//!
//! The grammar's own stack does not bound a left-associative chain: `1 + 1 + ...` parses at any
//! length into a tree as deep as the chain, and decoding that tree recurses once per nested
//! message. So the encoded tree is measured first, with an explicit stack of frame ends, and a
//! tree deeper than the limit is refused with Postgres's `54001` before it is decoded.
//!
//! Without the schema a length-delimited field may be a string or a message. It is entered as a
//! message when its first bytes read as a field of one; if its contents then fail to read as
//! one, the scan skips to its end. That over-counts only a string whose bytes look like nested
//! messages, which can only refuse its own statement; every byte is read at most once.

/// Reads a varint at `*p`, before `end`.
fn varint(b: &[u8], p: &mut usize, end: usize) -> Option<u64> {
    let mut v = 0u64;
    for shift in (0..64).step_by(7) {
        let byte = *b.get(*p).filter(|_| *p < end)?;
        *p += 1;
        v |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Some(v);
        }
    }
    None
}

/// Whether `b[start..end]` opens with a well-formed field: a tag with a field number and a wire
/// type of 0, 1, 2 or 5 whose value fits before `end`.
fn opens_message(b: &[u8], start: usize, end: usize) -> bool {
    let mut p = start;
    let Some(tag) = varint(b, &mut p, end) else {
        return false;
    };
    if tag >> 3 == 0 {
        return false;
    }
    match tag & 7 {
        0 => varint(b, &mut p, end).is_some(),
        1 => p + 8 <= end,
        5 => p + 4 <= end,
        2 => varint(b, &mut p, end).is_some_and(|len| (len as usize) <= end - p),
        _ => false,
    }
}

/// Whether the message in `b` nests deeper than `limit` messages.
pub(crate) fn exceeds(b: &[u8], limit: usize) -> bool {
    // Ends of the frames entered, innermost last; the whole buffer is the outermost frame.
    let mut ends: Vec<usize> = Vec::new();
    let mut end = b.len();
    let mut p = 0usize;
    loop {
        while p >= end {
            match ends.pop() {
                Some(e) => {
                    p = end;
                    end = e;
                }
                None => return false,
            }
        }
        let Some(tag) = varint(b, &mut p, end) else {
            // Not a message after all: skip the rest of this frame.
            p = end;
            continue;
        };
        let ok = match tag & 7 {
            0 => varint(b, &mut p, end).is_some(),
            1 => {
                p += 8;
                p <= end
            }
            5 => {
                p += 4;
                p <= end
            }
            2 => match varint(b, &mut p, end) {
                Some(len) if (len as usize) <= end - p => {
                    let inner_end = p + len as usize;
                    if len > 0 && opens_message(b, p, inner_end) {
                        if ends.len() + 1 >= limit {
                            return true;
                        }
                        ends.push(end);
                        end = inner_end;
                    } else {
                        p = inner_end;
                    }
                    true
                }
                _ => false,
            },
            _ => false,
        };
        if !ok {
            p = end;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `depth` messages, each holding the next as field 1.
    fn nested(depth: usize) -> Vec<u8> {
        let mut m = vec![0x08, 0x01]; // field 1, varint 1
        for _ in 1..depth {
            let mut outer = vec![0x0a];
            let mut len = m.len();
            while len >= 0x80 {
                outer.push((len as u8 & 0x7f) | 0x80);
                len >>= 7;
            }
            outer.push(len as u8);
            outer.extend_from_slice(&m);
            m = outer;
        }
        m
    }

    #[test]
    fn counts_nesting_and_stops_at_the_limit() {
        let m = nested(50);
        assert!(!exceeds(&m, 50));
        assert!(exceeds(&m, 49));
        assert!(!exceeds(&[], 1));
    }

    #[test]
    fn strings_and_malformed_bytes_do_not_nest() {
        // field 2: a 3-byte string "abc", then field 3 fixed64 and field 4 fixed32.
        let m = [
            0x12, 3, b'a', b'b', b'c', 0x19, 0, 0, 0, 0, 0, 0, 0, 0, 0x25, 0, 0, 0, 0,
        ];
        assert!(!exceeds(&m, 1));
        // A length past the end, a truncated varint and wire type 7 stop the scan quietly.
        assert!(!exceeds(&[0x0a, 0x7f, 1], 1));
        assert!(!exceeds(&[0x08, 0x80], 1));
        assert!(!exceeds(&[0x0f], 1));
        assert!(!exceeds(&[0x0a, 0x02, 0x00, 0x00], 1));
    }

    #[test]
    fn a_frame_that_fails_inside_is_skipped_to_its_end() {
        // field 1 holds [field 1 varint, then wire type 7]; after it, field 1 holds a message.
        let mut m = vec![0x0a, 0x03, 0x08, 0x01, 0x0f];
        m.extend_from_slice(&[0x0a, 0x02, 0x08, 0x01]);
        assert!(!exceeds(&m, 2));
        assert!(exceeds(&m, 1));
    }
}
