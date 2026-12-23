//! Where the fixed-width columns that a row value starts with are, by which of them are null.

use super::block::Walk;

/// The fixed-width columns a row value starts with: at most 8, so their
/// nulls are one bitmap byte, and each of the 256 bytes has its offsets.
#[derive(Debug, Default)]
pub(super) struct Prefix {
    /// Whether it was made, of however few columns.
    pub(super) made: bool,
    /// How many columns.
    pub(super) cols: usize,
    /// How many of them are wanted.
    pub(super) found: usize,
    /// For each null byte (the prefix's bits), each wanted column's
    /// offset, `u32::MAX` where it is null, then the prefix's length: `found + 1` entries.
    pub(super) offsets: Vec<u32>,
}

impl Prefix {
    /// How many columns it has at most.
    pub(super) const MOST: usize = 8;

    pub(super) fn new(walks: &[Walk]) -> Prefix {
        let fixed = walks.iter().take(Prefix::MOST).take_while(|w| w.width > 0);
        let fixed: Vec<Walk> = fixed.copied().collect();
        let mut prefix = Prefix {
            made: true,
            cols: fixed.len(),
            found: fixed.iter().filter(|w| w.is_wanted()).count(),
            offsets: Vec::new(),
        };
        if fixed.is_empty() {
            return prefix;
        }
        let masks = 1usize << fixed.len();
        prefix.offsets.reserve_exact(masks * (prefix.found + 1));
        for mask in 0..masks {
            let mut at = 0;
            for (i, w) in fixed.iter().enumerate() {
                let null = mask >> i & 1 == 1;
                if w.is_wanted() {
                    prefix.offsets.push(if null { u32::MAX } else { at });
                }
                if !null {
                    at += w.width;
                }
            }
            prefix.offsets.push(at);
        }
        prefix
    }
}
