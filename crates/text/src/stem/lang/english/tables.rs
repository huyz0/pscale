// Written by scripts/snowball.py from Snowball 2.2.0's english.sbl.
use super::*;
use crate::stem::env::{Table, w};

#[rustfmt::skip]
pub(super) static A_0: Table<Context> = Table::new(&[
    w("arsen", -1, -1), w("commun", -1, -1), w("gener", -1, -1),
]);

#[rustfmt::skip]
pub(super) static A_1: Table<Context> = Table::new(&[
    w("'", -1, 1), w("'s'", 0, 1), w("'s", -1, 1),
]);

#[rustfmt::skip]
pub(super) static A_2: Table<Context> = Table::new(&[
    w("ied", -1, 2), w("s", -1, 3), w("ies", 1, 2), w("sses", 1, 1), w("ss", 1, -1), w("us", 1, -1),
]);

#[rustfmt::skip]
pub(super) static A_3: Table<Context> = Table::new(&[
    w("", -1, 3), w("bb", 0, 2), w("dd", 0, 2), w("ff", 0, 2), w("gg", 0, 2), w("bl", 0, 1), w("mm", 0, 2),
    w("nn", 0, 2), w("pp", 0, 2), w("rr", 0, 2), w("at", 0, 1), w("tt", 0, 2), w("iz", 0, 1),
]);

#[rustfmt::skip]
pub(super) static A_4: Table<Context> = Table::new(&[
    w("ed", -1, 2), w("eed", 0, 1), w("ing", -1, 2), w("edly", -1, 2), w("eedly", 3, 1), w("ingly", -1, 2),
]);

#[rustfmt::skip]
pub(super) static A_5: Table<Context> = Table::new(&[
    w("anci", -1, 3), w("enci", -1, 2), w("ogi", -1, 13), w("li", -1, 15), w("bli", 3, 12), w("abli", 4, 4),
    w("alli", 3, 8), w("fulli", 3, 9), w("lessli", 3, 14), w("ousli", 3, 10), w("entli", 3, 5), w("aliti", -1, 8),
    w("biliti", -1, 12), w("iviti", -1, 11), w("tional", -1, 1), w("ational", 14, 7), w("alism", -1, 8),
    w("ation", -1, 7), w("ization", 17, 6), w("izer", -1, 6), w("ator", -1, 7), w("iveness", -1, 11),
    w("fulness", -1, 9), w("ousness", -1, 10),
]);

#[rustfmt::skip]
pub(super) static A_6: Table<Context> = Table::new(&[
    w("icate", -1, 4), w("ative", -1, 6), w("alize", -1, 3), w("iciti", -1, 4), w("ical", -1, 4), w("tional", -1, 1),
    w("ational", 5, 2), w("ful", -1, 5), w("ness", -1, 5),
]);

#[rustfmt::skip]
pub(super) static A_7: Table<Context> = Table::new(&[
    w("ic", -1, 1), w("ance", -1, 1), w("ence", -1, 1), w("able", -1, 1), w("ible", -1, 1), w("ate", -1, 1),
    w("ive", -1, 1), w("ize", -1, 1), w("iti", -1, 1), w("al", -1, 1), w("ism", -1, 1), w("ion", -1, 2), w("er", -1, 1),
    w("ous", -1, 1), w("ant", -1, 1), w("ent", -1, 1), w("ment", 15, 1), w("ement", 16, 1),
]);

#[rustfmt::skip]
pub(super) static A_8: Table<Context> = Table::new(&[
    w("e", -1, 1), w("l", -1, 2),
]);

#[rustfmt::skip]
pub(super) static A_9: Table<Context> = Table::new(&[
    w("succeed", -1, -1), w("proceed", -1, -1), w("exceed", -1, -1), w("canning", -1, -1), w("inning", -1, -1),
    w("earring", -1, -1), w("herring", -1, -1), w("outing", -1, -1),
]);

#[rustfmt::skip]
pub(super) static A_10: Table<Context> = Table::new(&[
    w("andes", -1, -1), w("atlas", -1, -1), w("bias", -1, -1), w("cosmos", -1, -1), w("dying", -1, 3),
    w("early", -1, 9), w("gently", -1, 7), w("howe", -1, -1), w("idly", -1, 6), w("lying", -1, 4), w("news", -1, -1),
    w("only", -1, 10), w("singly", -1, 11), w("skies", -1, 2), w("skis", -1, 1), w("sky", -1, -1), w("tying", -1, 5),
    w("ugly", -1, 8),
]);

#[rustfmt::skip]
pub(super) static G_V: &[u8] = &[
    17, 65, 16, 1,
];

#[rustfmt::skip]
pub(super) static G_V_WXY: &[u8] = &[
    1, 17, 65, 208, 1,
];

#[rustfmt::skip]
pub(super) static G_VALID_LI: &[u8] = &[
    55, 141, 2,
];
