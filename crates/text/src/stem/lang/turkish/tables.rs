// Written by scripts/snowball.py from Snowball 2.2.0's turkish.sbl.
use super::*;
use crate::stem::env::{Table, w};

#[rustfmt::skip]
pub(super) static A_0: Table<Context> = Table::new(&[
    w("m", -1, -1), w("n", -1, -1), w("miz", -1, -1), w("niz", -1, -1), w("muz", -1, -1), w("nuz", -1, -1),
    w("mız", -1, -1), w("nız", -1, -1), w("müz", -1, -1), w("nüz", -1, -1),
]);

#[rustfmt::skip]
pub(super) static A_1: Table<Context> = Table::new(&[
    w("leri", -1, -1), w("ları", -1, -1),
]);

#[rustfmt::skip]
pub(super) static A_2: Table<Context> = Table::new(&[
    w("ni", -1, -1), w("nu", -1, -1), w("nı", -1, -1), w("nü", -1, -1),
]);

#[rustfmt::skip]
pub(super) static A_3: Table<Context> = Table::new(&[
    w("in", -1, -1), w("un", -1, -1), w("ın", -1, -1), w("ün", -1, -1),
]);

#[rustfmt::skip]
pub(super) static A_4: Table<Context> = Table::new(&[
    w("a", -1, -1), w("e", -1, -1),
]);

#[rustfmt::skip]
pub(super) static A_5: Table<Context> = Table::new(&[
    w("na", -1, -1), w("ne", -1, -1),
]);

#[rustfmt::skip]
pub(super) static A_6: Table<Context> = Table::new(&[
    w("da", -1, -1), w("ta", -1, -1), w("de", -1, -1), w("te", -1, -1),
]);

#[rustfmt::skip]
pub(super) static A_7: Table<Context> = Table::new(&[
    w("nda", -1, -1), w("nde", -1, -1),
]);

#[rustfmt::skip]
pub(super) static A_8: Table<Context> = Table::new(&[
    w("dan", -1, -1), w("tan", -1, -1), w("den", -1, -1), w("ten", -1, -1),
]);

#[rustfmt::skip]
pub(super) static A_9: Table<Context> = Table::new(&[
    w("ndan", -1, -1), w("nden", -1, -1),
]);

#[rustfmt::skip]
pub(super) static A_10: Table<Context> = Table::new(&[
    w("la", -1, -1), w("le", -1, -1),
]);

#[rustfmt::skip]
pub(super) static A_11: Table<Context> = Table::new(&[
    w("ca", -1, -1), w("ce", -1, -1),
]);

#[rustfmt::skip]
pub(super) static A_12: Table<Context> = Table::new(&[
    w("im", -1, -1), w("um", -1, -1), w("ım", -1, -1), w("üm", -1, -1),
]);

#[rustfmt::skip]
pub(super) static A_13: Table<Context> = Table::new(&[
    w("sin", -1, -1), w("sun", -1, -1), w("sın", -1, -1), w("sün", -1, -1),
]);

#[rustfmt::skip]
pub(super) static A_14: Table<Context> = Table::new(&[
    w("iz", -1, -1), w("uz", -1, -1), w("ız", -1, -1), w("üz", -1, -1),
]);

#[rustfmt::skip]
pub(super) static A_15: Table<Context> = Table::new(&[
    w("siniz", -1, -1), w("sunuz", -1, -1), w("sınız", -1, -1), w("sünüz", -1, -1),
]);

#[rustfmt::skip]
pub(super) static A_16: Table<Context> = Table::new(&[
    w("lar", -1, -1), w("ler", -1, -1),
]);

#[rustfmt::skip]
pub(super) static A_17: Table<Context> = Table::new(&[
    w("niz", -1, -1), w("nuz", -1, -1), w("nız", -1, -1), w("nüz", -1, -1),
]);

#[rustfmt::skip]
pub(super) static A_18: Table<Context> = Table::new(&[
    w("dir", -1, -1), w("tir", -1, -1), w("dur", -1, -1), w("tur", -1, -1), w("dır", -1, -1), w("tır", -1, -1),
    w("dür", -1, -1), w("tür", -1, -1),
]);

#[rustfmt::skip]
pub(super) static A_19: Table<Context> = Table::new(&[
    w("casına", -1, -1), w("cesine", -1, -1),
]);

#[rustfmt::skip]
pub(super) static A_20: Table<Context> = Table::new(&[
    w("di", -1, -1), w("ti", -1, -1), w("dik", -1, -1), w("tik", -1, -1), w("duk", -1, -1), w("tuk", -1, -1),
    w("dık", -1, -1), w("tık", -1, -1), w("dük", -1, -1), w("tük", -1, -1), w("dim", -1, -1), w("tim", -1, -1),
    w("dum", -1, -1), w("tum", -1, -1), w("dım", -1, -1), w("tım", -1, -1), w("düm", -1, -1), w("tüm", -1, -1),
    w("din", -1, -1), w("tin", -1, -1), w("dun", -1, -1), w("tun", -1, -1), w("dın", -1, -1), w("tın", -1, -1),
    w("dün", -1, -1), w("tün", -1, -1), w("du", -1, -1), w("tu", -1, -1), w("dı", -1, -1), w("tı", -1, -1),
    w("dü", -1, -1), w("tü", -1, -1),
]);

#[rustfmt::skip]
pub(super) static A_21: Table<Context> = Table::new(&[
    w("sa", -1, -1), w("se", -1, -1), w("sak", -1, -1), w("sek", -1, -1), w("sam", -1, -1), w("sem", -1, -1),
    w("san", -1, -1), w("sen", -1, -1),
]);

#[rustfmt::skip]
pub(super) static A_22: Table<Context> = Table::new(&[
    w("miş", -1, -1), w("muş", -1, -1), w("mış", -1, -1), w("müş", -1, -1),
]);

#[rustfmt::skip]
pub(super) static A_23: Table<Context> = Table::new(&[
    w("b", -1, 1), w("c", -1, 2), w("d", -1, 3), w("ğ", -1, 4),
]);

#[rustfmt::skip]
pub(super) static G_VOWEL: &[u8] = &[
    17, 65, 16, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 32, 8, 0, 0, 0, 0, 0, 0, 1,
];

#[rustfmt::skip]
pub(super) static G_U: &[u8] = &[
    1, 16, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 8, 0, 0, 0, 0, 0, 0, 1,
];

#[rustfmt::skip]
pub(super) static G_VOWEL1: &[u8] = &[
    1, 64, 16, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1,
];

#[rustfmt::skip]
pub(super) static G_VOWEL2: &[u8] = &[
    17, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 130,
];

#[rustfmt::skip]
pub(super) static G_VOWEL3: &[u8] = &[
    1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1,
];

#[rustfmt::skip]
pub(super) static G_VOWEL4: &[u8] = &[
    17,
];

#[rustfmt::skip]
pub(super) static G_VOWEL5: &[u8] = &[
    65,
];

#[rustfmt::skip]
pub(super) static G_VOWEL6: &[u8] = &[
    65,
];
