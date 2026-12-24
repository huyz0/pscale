// Written by scripts/snowball.py from Snowball 2.2.0's finnish.sbl.
use super::*;
use crate::stem::env::{Table, tested, w};

#[rustfmt::skip]
pub(super) static A_0: Table<Context> = Table::new(&[
    w("pa", -1, 1), w("sti", -1, 2), w("kaan", -1, 1), w("han", -1, 1), w("kin", -1, 1), w("hän", -1, 1),
    w("kään", -1, 1), w("ko", -1, 1), w("pä", -1, 1), w("kö", -1, 1),
]);

#[rustfmt::skip]
pub(super) static A_1: Table<Context> = Table::new(&[
    w("lla", -1, -1), w("na", -1, -1), w("ssa", -1, -1), w("ta", -1, -1), w("lta", 3, -1), w("sta", 3, -1),
]);

#[rustfmt::skip]
pub(super) static A_2: Table<Context> = Table::new(&[
    w("llä", -1, -1), w("nä", -1, -1), w("ssä", -1, -1), w("tä", -1, -1), w("ltä", 3, -1), w("stä", 3, -1),
]);

#[rustfmt::skip]
pub(super) static A_3: Table<Context> = Table::new(&[
    w("lle", -1, -1), w("ine", -1, -1),
]);

#[rustfmt::skip]
pub(super) static A_4: Table<Context> = Table::new(&[
    w("nsa", -1, 3), w("mme", -1, 3), w("nne", -1, 3), w("ni", -1, 2), w("si", -1, 1), w("an", -1, 4), w("en", -1, 6),
    w("än", -1, 5), w("nsä", -1, 3),
]);

#[rustfmt::skip]
pub(super) static A_5: Table<Context> = Table::new(&[
    w("aa", -1, -1), w("ee", -1, -1), w("ii", -1, -1), w("oo", -1, -1), w("uu", -1, -1), w("ää", -1, -1),
    w("öö", -1, -1),
]);

#[rustfmt::skip]
pub(super) static A_6: Table<Context> = Table::new(&[
    w("a", -1, 8), w("lla", 0, -1), w("na", 0, -1), w("ssa", 0, -1), w("ta", 0, -1), w("lta", 4, -1), w("sta", 4, -1),
    w("tta", 4, 2), w("lle", -1, -1), w("ine", -1, -1), w("ksi", -1, -1), w("n", -1, 7), w("han", 11, 1),
    tested("den", 11, -1, r_vi), tested("seen", 11, -1, r_long), w("hen", 11, 2), tested("tten", 11, -1, r_vi),
    w("hin", 11, 3), tested("siin", 11, -1, r_vi), w("hon", 11, 4), w("hän", 11, 5), w("hön", 11, 6), w("ä", -1, 8),
    w("llä", 22, -1), w("nä", 22, -1), w("ssä", 22, -1), w("tä", 22, -1), w("ltä", 26, -1), w("stä", 26, -1),
    w("ttä", 26, 2),
]);

#[rustfmt::skip]
pub(super) static A_7: Table<Context> = Table::new(&[
    w("eja", -1, -1), w("mma", -1, 1), w("imma", 1, -1), w("mpa", -1, 1), w("impa", 3, -1), w("mmi", -1, 1),
    w("immi", 5, -1), w("mpi", -1, 1), w("impi", 7, -1), w("ejä", -1, -1), w("mmä", -1, 1), w("immä", 10, -1),
    w("mpä", -1, 1), w("impä", 12, -1),
]);

#[rustfmt::skip]
pub(super) static A_8: Table<Context> = Table::new(&[
    w("i", -1, -1), w("j", -1, -1),
]);

#[rustfmt::skip]
pub(super) static A_9: Table<Context> = Table::new(&[
    w("mma", -1, 1), w("imma", 0, -1),
]);

#[rustfmt::skip]
pub(super) static G_AEI: &[u8] = &[
    17, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 8,
];

#[rustfmt::skip]
pub(super) static G_C: &[u8] = &[
    119, 223, 119, 1,
];

#[rustfmt::skip]
pub(super) static G_V1: &[u8] = &[
    17, 65, 16, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 8, 0, 32,
];

#[rustfmt::skip]
pub(super) static G_V2: &[u8] = &[
    17, 65, 16, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 8, 0, 32,
];

#[rustfmt::skip]
pub(super) static G_PARTICLE_END: &[u8] = &[
    17, 97, 24, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 8, 0, 32,
];
