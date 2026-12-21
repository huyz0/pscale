//! SASLprep (RFC 4013) as Postgres 17's `pg_saslprep` applies it to a
//! password before SCRAM (`src/common/saslprep.c`), ported step for step:
//! ASCII passes unchanged; otherwise map, normalise to NFKC, and refuse
//! prohibited, unassigned or badly mixed bidirectional code points. Postgres
//! checks the mapped input, not the normalised output, and so does this.
//! NFKC comes from `unicode-normalization`; Postgres 17 carries Unicode 15.1
//! tables of its own, so a code point assigned after 15.1 may normalise
//! differently.

mod tables;

use unicode_normalization::UnicodeNormalization;

use tables::{
    COMMONLY_MAPPED_TO_NOTHING_RANGES, LCAT_CODEPOINT_RANGES, NON_ASCII_SPACE_RANGES,
    PROHIBITED_OUTPUT_RANGES, RANDALCAT_CODEPOINT_RANGES, UNASSIGNED_CODEPOINT_RANGES,
};

/// Why a password is used as it is, unprepared.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Refused {
    /// Not UTF-8 (`SASLPREP_INVALID_UTF8`).
    InvalidUtf8,
    /// Empty after mapping, or holding a prohibited code point (`SASLPREP_PROHIBITED`).
    Prohibited,
}

fn in_table(code: u32, table: &[(u32, u32)]) -> bool {
    table
        .binary_search_by(|&(lo, hi)| {
            if hi < code {
                std::cmp::Ordering::Less
            } else if lo > code {
                std::cmp::Ordering::Greater
            } else {
                std::cmp::Ordering::Equal
            }
        })
        .is_ok()
}

/// `pg_saslprep`: the prepared password, or why there is none.
pub fn saslprep(input: &[u8]) -> Result<Vec<u8>, Refused> {
    if input.is_ascii() {
        return Ok(input.to_vec());
    }
    let text = std::str::from_utf8(input).map_err(|_| Refused::InvalidUtf8)?;
    // 1) Map: non-ASCII spaces to a space, "commonly mapped to nothing" removed.
    let mapped: Vec<char> = text
        .chars()
        .filter(|&c| !in_table(u32::from(c), &COMMONLY_MAPPED_TO_NOTHING_RANGES))
        .map(|c| {
            if in_table(u32::from(c), &NON_ASCII_SPACE_RANGES) {
                ' '
            } else {
                c
            }
        })
        .collect();
    if mapped.is_empty() {
        return Err(Refused::Prohibited);
    }
    // 2) Normalize.
    let normalized: String = mapped.iter().copied().nfkc().collect();
    // 3) Prohibit, over the mapped input as Postgres checks it.
    let codes: Vec<u32> = mapped.iter().map(|&c| u32::from(c)).collect();
    if codes.iter().any(|&c| {
        in_table(c, &PROHIBITED_OUTPUT_RANGES) || in_table(c, &UNASSIGNED_CODEPOINT_RANGES)
    }) {
        return Err(Refused::Prohibited);
    }
    // 4) Bidi: with any RandALCat, no LCat, and RandALCat first and last.
    if codes
        .iter()
        .any(|&c| in_table(c, &RANDALCAT_CODEPOINT_RANGES))
    {
        let ends = [codes[0], codes[codes.len() - 1]];
        if codes.iter().any(|&c| in_table(c, &LCAT_CODEPOINT_RANGES))
            || !ends
                .iter()
                .all(|&c| in_table(c, &RANDALCAT_CODEPOINT_RANGES))
        {
            return Err(Refused::Prohibited);
        }
    }
    Ok(normalized.into_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tables_are_sorted_disjoint_ranges() {
        for table in [
            &NON_ASCII_SPACE_RANGES[..],
            &COMMONLY_MAPPED_TO_NOTHING_RANGES,
            &PROHIBITED_OUTPUT_RANGES,
            &UNASSIGNED_CODEPOINT_RANGES,
            &RANDALCAT_CODEPOINT_RANGES,
            &LCAT_CODEPOINT_RANGES,
        ] {
            assert!(table.iter().all(|&(lo, hi)| lo <= hi));
            assert!(table.windows(2).all(|w| w[0].1 < w[1].0));
        }
    }

    /// RFC 4013 section 3's examples, which Postgres's `saslprep.c` follows.
    #[test]
    fn rfc_4013_examples() {
        assert_eq!(saslprep("I\u{ad}X".as_bytes()), Ok(b"IX".to_vec()));
        assert_eq!(saslprep(b"user"), Ok(b"user".to_vec()));
        assert_eq!(saslprep(b"USER"), Ok(b"USER".to_vec()));
        assert_eq!(saslprep("\u{aa}".as_bytes()), Ok(b"a".to_vec()));
        assert_eq!(saslprep("\u{2168}".as_bytes()), Ok(b"IX".to_vec()));
        assert_eq!(
            saslprep("a\u{7}\u{e9}".as_bytes()),
            Err(Refused::Prohibited)
        );
        assert_eq!(saslprep("\u{627}1".as_bytes()), Err(Refused::Prohibited));
    }

    #[test]
    fn what_postgres_refuses_or_keeps() {
        assert_eq!(saslprep(b"\xff\xfe"), Err(Refused::InvalidUtf8));
        assert_eq!(saslprep("\u{ad}".as_bytes()), Err(Refused::Prohibited));
        assert_eq!(
            saslprep("a\u{a0}b\u{e9}".as_bytes()),
            Ok("a b\u{e9}".as_bytes().to_vec())
        );
        // RandALCat first and last, no LCat: kept.
        assert_eq!(
            saslprep("\u{627}1\u{628}".as_bytes()),
            Ok("\u{627}1\u{628}".as_bytes().to_vec())
        );
        // Unassigned in Unicode 3.2 (stringprep's table A.1).
        assert_eq!(saslprep("a\u{221}".as_bytes()), Err(Refused::Prohibited));
    }
}
