//! Where the fixed-width columns that a row value starts with are, by which of them are null.

use super::{Step, width};

/// The fixed-width columns a row value starts with: at most 8, so their
/// nulls are one bitmap byte, and each of the 256 bytes has its offsets.
#[derive(Debug, Default)]
pub(super) struct Prefix {
    /// How many columns.
    pub(super) cols: usize,
    /// `(column, step)` of each wanted one.
    pub(super) wanted: Vec<(usize, Step)>,
    /// For each null byte (the prefix's bits), each wanted column's
    /// offset, then the prefix's length: `wanted.len() + 1` entries.
    pub(super) offsets: Vec<u32>,
}

impl Prefix {
    pub(super) fn new(steps: &[Step]) -> Prefix {
        let widths: Vec<usize> = steps.iter().take(8).map_while(|&s| width(s)).collect();
        let mut prefix = Prefix {
            cols: widths.len(),
            ..Prefix::default()
        };
        if widths.is_empty() {
            return prefix;
        }
        for (i, &step) in steps.iter().enumerate().take(prefix.cols) {
            if !matches!(step, Step::Skip(_)) {
                prefix.wanted.push((i, step));
            }
        }
        let per = prefix.wanted.len() + 1;
        prefix.offsets.reserve_exact(256 * per);
        for mask in 0..256usize {
            let mut at = 0;
            let mut wanted = prefix.wanted.iter().map(|&(i, _)| i).peekable();
            for (i, &w) in widths.iter().enumerate() {
                if wanted.next_if_eq(&i).is_some() {
                    prefix.offsets.push(at as u32);
                }
                if mask >> i & 1 == 0 {
                    at += w;
                }
            }
            prefix.offsets.push(at as u32);
        }
        prefix
    }
}
