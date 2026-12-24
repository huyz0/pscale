// Written by scripts/snowball.py from Snowball 2.2.0's dutch.sbl.
use super::*;
use crate::stem::env::{Table, w};

#[rustfmt::skip]
pub(super) static A_0: Table<Context> = Table::new(&[
    w("", -1, 6), w("á", 0, 1), w("ä", 0, 1), w("é", 0, 2), w("ë", 0, 2), w("í", 0, 3), w("ï", 0, 3), w("ó", 0, 4),
    w("ö", 0, 4), w("ú", 0, 5), w("ü", 0, 5),
]);

#[rustfmt::skip]
pub(super) static A_1: Table<Context> = Table::new(&[
    w("", -1, 3), w("I", 0, 2), w("Y", 0, 1),
]);

#[rustfmt::skip]
pub(super) static A_2: Table<Context> = Table::new(&[
    w("dd", -1, -1), w("kk", -1, -1), w("tt", -1, -1),
]);

#[rustfmt::skip]
pub(super) static A_3: Table<Context> = Table::new(&[
    w("ene", -1, 2), w("se", -1, 3), w("en", -1, 2), w("heden", 2, 1), w("s", -1, 3),
]);

#[rustfmt::skip]
pub(super) static A_4: Table<Context> = Table::new(&[
    w("end", -1, 1), w("ig", -1, 2), w("ing", -1, 1), w("lijk", -1, 3), w("baar", -1, 4), w("bar", -1, 5),
]);

#[rustfmt::skip]
pub(super) static A_5: Table<Context> = Table::new(&[
    w("aa", -1, -1), w("ee", -1, -1), w("oo", -1, -1), w("uu", -1, -1),
]);

#[rustfmt::skip]
pub(super) static G_V: &[u8] = &[
    17, 65, 16, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 128,
];

#[rustfmt::skip]
pub(super) static G_V_I: &[u8] = &[
    1, 0, 0, 17, 65, 16, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 128,
];

#[rustfmt::skip]
pub(super) static G_V_J: &[u8] = &[
    17, 67, 16, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 128,
];
