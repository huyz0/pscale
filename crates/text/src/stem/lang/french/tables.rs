// Written by scripts/snowball.py from Snowball 2.2.0's french.sbl.
use super::*;
use crate::stem::env::{Table, w};

#[rustfmt::skip]
pub(super) static A_0: Table<Context> = Table::new(&[
    w("col", -1, -1), w("par", -1, -1), w("tap", -1, -1),
]);

#[rustfmt::skip]
pub(super) static A_1: Table<Context> = Table::new(&[
    w("", -1, 7), w("H", 0, 6), w("He", 1, 4), w("Hi", 1, 5), w("I", 0, 1), w("U", 0, 2), w("Y", 0, 3),
]);

#[rustfmt::skip]
pub(super) static A_2: Table<Context> = Table::new(&[
    w("iqU", -1, 3), w("abl", -1, 3), w("Ièr", -1, 4), w("ièr", -1, 4), w("eus", -1, 2), w("iv", -1, 1),
]);

#[rustfmt::skip]
pub(super) static A_3: Table<Context> = Table::new(&[
    w("ic", -1, 2), w("abil", -1, 1), w("iv", -1, 3),
]);

#[rustfmt::skip]
pub(super) static A_4: Table<Context> = Table::new(&[
    w("iqUe", -1, 1), w("atrice", -1, 2), w("ance", -1, 1), w("ence", -1, 5), w("logie", -1, 3), w("able", -1, 1),
    w("isme", -1, 1), w("euse", -1, 11), w("iste", -1, 1), w("ive", -1, 8), w("if", -1, 8), w("usion", -1, 4),
    w("ation", -1, 2), w("ution", -1, 4), w("ateur", -1, 2), w("iqUes", -1, 1), w("atrices", -1, 2), w("ances", -1, 1),
    w("ences", -1, 5), w("logies", -1, 3), w("ables", -1, 1), w("ismes", -1, 1), w("euses", -1, 11), w("istes", -1, 1),
    w("ives", -1, 8), w("ifs", -1, 8), w("usions", -1, 4), w("ations", -1, 2), w("utions", -1, 4), w("ateurs", -1, 2),
    w("ments", -1, 15), w("ements", 30, 6), w("issements", 31, 12), w("ités", -1, 7), w("ment", -1, 15),
    w("ement", 34, 6), w("issement", 35, 12), w("amment", 34, 13), w("emment", 34, 14), w("aux", -1, 10),
    w("eaux", 39, 9), w("eux", -1, 1), w("ité", -1, 7),
]);

#[rustfmt::skip]
pub(super) static A_5: Table<Context> = Table::new(&[
    w("ira", -1, 1), w("ie", -1, 1), w("isse", -1, 1), w("issante", -1, 1), w("i", -1, 1), w("irai", 4, 1),
    w("ir", -1, 1), w("iras", -1, 1), w("ies", -1, 1), w("îmes", -1, 1), w("isses", -1, 1), w("issantes", -1, 1),
    w("îtes", -1, 1), w("is", -1, 1), w("irais", 13, 1), w("issais", 13, 1), w("irions", -1, 1), w("issions", -1, 1),
    w("irons", -1, 1), w("issons", -1, 1), w("issants", -1, 1), w("it", -1, 1), w("irait", 21, 1), w("issait", 21, 1),
    w("issant", -1, 1), w("iraIent", -1, 1), w("issaIent", -1, 1), w("irent", -1, 1), w("issent", -1, 1),
    w("iront", -1, 1), w("ît", -1, 1), w("iriez", -1, 1), w("issiez", -1, 1), w("irez", -1, 1), w("issez", -1, 1),
]);

#[rustfmt::skip]
pub(super) static A_6: Table<Context> = Table::new(&[
    w("a", -1, 3), w("era", 0, 2), w("asse", -1, 3), w("ante", -1, 3), w("ée", -1, 2), w("ai", -1, 3), w("erai", 5, 2),
    w("er", -1, 2), w("as", -1, 3), w("eras", 8, 2), w("âmes", -1, 3), w("asses", -1, 3), w("antes", -1, 3),
    w("âtes", -1, 3), w("ées", -1, 2), w("ais", -1, 3), w("erais", 15, 2), w("ions", -1, 1), w("erions", 17, 2),
    w("assions", 17, 3), w("erons", -1, 2), w("ants", -1, 3), w("és", -1, 2), w("ait", -1, 3), w("erait", 23, 2),
    w("ant", -1, 3), w("aIent", -1, 3), w("eraIent", 26, 2), w("èrent", -1, 2), w("assent", -1, 3), w("eront", -1, 2),
    w("ât", -1, 3), w("ez", -1, 2), w("iez", 32, 2), w("eriez", 33, 2), w("assiez", 33, 3), w("erez", 32, 2),
    w("é", -1, 2),
]);

#[rustfmt::skip]
pub(super) static A_7: Table<Context> = Table::new(&[
    w("e", -1, 3), w("Ière", 0, 2), w("ière", 0, 2), w("ion", -1, 1), w("Ier", -1, 2), w("ier", -1, 2),
]);

#[rustfmt::skip]
pub(super) static A_8: Table<Context> = Table::new(&[
    w("ell", -1, -1), w("eill", -1, -1), w("enn", -1, -1), w("onn", -1, -1), w("ett", -1, -1),
]);

#[rustfmt::skip]
pub(super) static G_V: &[u8] = &[
    17, 65, 16, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 128, 130, 103, 8, 5,
];

#[rustfmt::skip]
pub(super) static G_KEEP_WITH_S: &[u8] = &[
    1, 65, 20, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 128,
];
