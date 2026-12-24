// Written by scripts/snowball.py from Snowball 2.2.0's italian.sbl.
use super::*;
use crate::stem::env::{Table, w};

#[rustfmt::skip]
pub(super) static A_0: Table<Context> = Table::new(&[
    w("", -1, 7), w("qu", 0, 6), w("á", 0, 1), w("é", 0, 2), w("í", 0, 3), w("ó", 0, 4), w("ú", 0, 5),
]);

#[rustfmt::skip]
pub(super) static A_1: Table<Context> = Table::new(&[
    w("", -1, 3), w("I", 0, 1), w("U", 0, 2),
]);

#[rustfmt::skip]
pub(super) static A_2: Table<Context> = Table::new(&[
    w("la", -1, -1), w("cela", 0, -1), w("gliela", 0, -1), w("mela", 0, -1), w("tela", 0, -1), w("vela", 0, -1),
    w("le", -1, -1), w("cele", 6, -1), w("gliele", 6, -1), w("mele", 6, -1), w("tele", 6, -1), w("vele", 6, -1),
    w("ne", -1, -1), w("cene", 12, -1), w("gliene", 12, -1), w("mene", 12, -1), w("sene", 12, -1), w("tene", 12, -1),
    w("vene", 12, -1), w("ci", -1, -1), w("li", -1, -1), w("celi", 20, -1), w("glieli", 20, -1), w("meli", 20, -1),
    w("teli", 20, -1), w("veli", 20, -1), w("gli", 20, -1), w("mi", -1, -1), w("si", -1, -1), w("ti", -1, -1),
    w("vi", -1, -1), w("lo", -1, -1), w("celo", 31, -1), w("glielo", 31, -1), w("melo", 31, -1), w("telo", 31, -1),
    w("velo", 31, -1),
]);

#[rustfmt::skip]
pub(super) static A_3: Table<Context> = Table::new(&[
    w("ando", -1, 1), w("endo", -1, 1), w("ar", -1, 2), w("er", -1, 2), w("ir", -1, 2),
]);

#[rustfmt::skip]
pub(super) static A_4: Table<Context> = Table::new(&[
    w("ic", -1, -1), w("abil", -1, -1), w("os", -1, -1), w("iv", -1, 1),
]);

#[rustfmt::skip]
pub(super) static A_5: Table<Context> = Table::new(&[
    w("ic", -1, 1), w("abil", -1, 1), w("iv", -1, 1),
]);

#[rustfmt::skip]
pub(super) static A_6: Table<Context> = Table::new(&[
    w("ica", -1, 1), w("logia", -1, 3), w("osa", -1, 1), w("ista", -1, 1), w("iva", -1, 9), w("anza", -1, 1),
    w("enza", -1, 5), w("ice", -1, 1), w("atrice", 7, 1), w("iche", -1, 1), w("logie", -1, 3), w("abile", -1, 1),
    w("ibile", -1, 1), w("usione", -1, 4), w("azione", -1, 2), w("uzione", -1, 4), w("atore", -1, 2), w("ose", -1, 1),
    w("ante", -1, 1), w("mente", -1, 1), w("amente", 19, 7), w("iste", -1, 1), w("ive", -1, 9), w("anze", -1, 1),
    w("enze", -1, 5), w("ici", -1, 1), w("atrici", 25, 1), w("ichi", -1, 1), w("abili", -1, 1), w("ibili", -1, 1),
    w("ismi", -1, 1), w("usioni", -1, 4), w("azioni", -1, 2), w("uzioni", -1, 4), w("atori", -1, 2), w("osi", -1, 1),
    w("anti", -1, 1), w("amenti", -1, 6), w("imenti", -1, 6), w("isti", -1, 1), w("ivi", -1, 9), w("ico", -1, 1),
    w("ismo", -1, 1), w("oso", -1, 1), w("amento", -1, 6), w("imento", -1, 6), w("ivo", -1, 9), w("ità", -1, 8),
    w("istà", -1, 1), w("istè", -1, 1), w("istì", -1, 1),
]);

#[rustfmt::skip]
pub(super) static A_7: Table<Context> = Table::new(&[
    w("isca", -1, 1), w("enda", -1, 1), w("ata", -1, 1), w("ita", -1, 1), w("uta", -1, 1), w("ava", -1, 1),
    w("eva", -1, 1), w("iva", -1, 1), w("erebbe", -1, 1), w("irebbe", -1, 1), w("isce", -1, 1), w("ende", -1, 1),
    w("are", -1, 1), w("ere", -1, 1), w("ire", -1, 1), w("asse", -1, 1), w("ate", -1, 1), w("avate", 16, 1),
    w("evate", 16, 1), w("ivate", 16, 1), w("ete", -1, 1), w("erete", 20, 1), w("irete", 20, 1), w("ite", -1, 1),
    w("ereste", -1, 1), w("ireste", -1, 1), w("ute", -1, 1), w("erai", -1, 1), w("irai", -1, 1), w("isci", -1, 1),
    w("endi", -1, 1), w("erei", -1, 1), w("irei", -1, 1), w("assi", -1, 1), w("ati", -1, 1), w("iti", -1, 1),
    w("eresti", -1, 1), w("iresti", -1, 1), w("uti", -1, 1), w("avi", -1, 1), w("evi", -1, 1), w("ivi", -1, 1),
    w("isco", -1, 1), w("ando", -1, 1), w("endo", -1, 1), w("Yamo", -1, 1), w("iamo", -1, 1), w("avamo", -1, 1),
    w("evamo", -1, 1), w("ivamo", -1, 1), w("eremo", -1, 1), w("iremo", -1, 1), w("assimo", -1, 1), w("ammo", -1, 1),
    w("emmo", -1, 1), w("eremmo", 54, 1), w("iremmo", 54, 1), w("immo", -1, 1), w("ano", -1, 1), w("iscano", 58, 1),
    w("avano", 58, 1), w("evano", 58, 1), w("ivano", 58, 1), w("eranno", -1, 1), w("iranno", -1, 1), w("ono", -1, 1),
    w("iscono", 65, 1), w("arono", 65, 1), w("erono", 65, 1), w("irono", 65, 1), w("erebbero", -1, 1),
    w("irebbero", -1, 1), w("assero", -1, 1), w("essero", -1, 1), w("issero", -1, 1), w("ato", -1, 1), w("ito", -1, 1),
    w("uto", -1, 1), w("avo", -1, 1), w("evo", -1, 1), w("ivo", -1, 1), w("ar", -1, 1), w("ir", -1, 1), w("erà", -1, 1),
    w("irà", -1, 1), w("erò", -1, 1), w("irò", -1, 1),
]);

#[rustfmt::skip]
pub(super) static G_V: &[u8] = &[
    17, 65, 16, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 128, 128, 8, 2, 1,
];

#[rustfmt::skip]
pub(super) static G_AEIO: &[u8] = &[
    17, 65, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 128, 128, 8, 2,
];

#[rustfmt::skip]
pub(super) static G_CG: &[u8] = &[
    17,
];
