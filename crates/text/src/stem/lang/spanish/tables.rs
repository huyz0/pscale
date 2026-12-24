// Written by scripts/snowball.py from Snowball 2.2.0's spanish.sbl.
use super::*;
use crate::stem::env::{Table, w};

#[rustfmt::skip]
pub(super) static A_0: Table<Context> = Table::new(&[
    w("", -1, 6), w("á", 0, 1), w("é", 0, 2), w("í", 0, 3), w("ó", 0, 4), w("ú", 0, 5),
]);

#[rustfmt::skip]
pub(super) static A_1: Table<Context> = Table::new(&[
    w("la", -1, -1), w("sela", 0, -1), w("le", -1, -1), w("me", -1, -1), w("se", -1, -1), w("lo", -1, -1),
    w("selo", 5, -1), w("las", -1, -1), w("selas", 7, -1), w("les", -1, -1), w("los", -1, -1), w("selos", 10, -1),
    w("nos", -1, -1),
]);

#[rustfmt::skip]
pub(super) static A_2: Table<Context> = Table::new(&[
    w("ando", -1, 6), w("iendo", -1, 6), w("yendo", -1, 7), w("ándo", -1, 2), w("iéndo", -1, 1), w("ar", -1, 6),
    w("er", -1, 6), w("ir", -1, 6), w("ár", -1, 3), w("ér", -1, 4), w("ír", -1, 5),
]);

#[rustfmt::skip]
pub(super) static A_3: Table<Context> = Table::new(&[
    w("ic", -1, -1), w("ad", -1, -1), w("os", -1, -1), w("iv", -1, 1),
]);

#[rustfmt::skip]
pub(super) static A_4: Table<Context> = Table::new(&[
    w("able", -1, 1), w("ible", -1, 1), w("ante", -1, 1),
]);

#[rustfmt::skip]
pub(super) static A_5: Table<Context> = Table::new(&[
    w("ic", -1, 1), w("abil", -1, 1), w("iv", -1, 1),
]);

#[rustfmt::skip]
pub(super) static A_6: Table<Context> = Table::new(&[
    w("ica", -1, 1), w("ancia", -1, 2), w("encia", -1, 5), w("adora", -1, 2), w("osa", -1, 1), w("ista", -1, 1),
    w("iva", -1, 9), w("anza", -1, 1), w("logía", -1, 3), w("idad", -1, 8), w("able", -1, 1), w("ible", -1, 1),
    w("ante", -1, 2), w("mente", -1, 7), w("amente", 13, 6), w("ación", -1, 2), w("ución", -1, 4), w("ico", -1, 1),
    w("ismo", -1, 1), w("oso", -1, 1), w("amiento", -1, 1), w("imiento", -1, 1), w("ivo", -1, 9), w("ador", -1, 2),
    w("icas", -1, 1), w("ancias", -1, 2), w("encias", -1, 5), w("adoras", -1, 2), w("osas", -1, 1), w("istas", -1, 1),
    w("ivas", -1, 9), w("anzas", -1, 1), w("logías", -1, 3), w("idades", -1, 8), w("ables", -1, 1), w("ibles", -1, 1),
    w("aciones", -1, 2), w("uciones", -1, 4), w("adores", -1, 2), w("antes", -1, 2), w("icos", -1, 1),
    w("ismos", -1, 1), w("osos", -1, 1), w("amientos", -1, 1), w("imientos", -1, 1), w("ivos", -1, 9),
]);

#[rustfmt::skip]
pub(super) static A_7: Table<Context> = Table::new(&[
    w("ya", -1, 1), w("ye", -1, 1), w("yan", -1, 1), w("yen", -1, 1), w("yeron", -1, 1), w("yendo", -1, 1),
    w("yo", -1, 1), w("yas", -1, 1), w("yes", -1, 1), w("yais", -1, 1), w("yamos", -1, 1), w("yó", -1, 1),
]);

#[rustfmt::skip]
pub(super) static A_8: Table<Context> = Table::new(&[
    w("aba", -1, 2), w("ada", -1, 2), w("ida", -1, 2), w("ara", -1, 2), w("iera", -1, 2), w("ía", -1, 2),
    w("aría", 5, 2), w("ería", 5, 2), w("iría", 5, 2), w("ad", -1, 2), w("ed", -1, 2), w("id", -1, 2), w("ase", -1, 2),
    w("iese", -1, 2), w("aste", -1, 2), w("iste", -1, 2), w("an", -1, 2), w("aban", 16, 2), w("aran", 16, 2),
    w("ieran", 16, 2), w("ían", 16, 2), w("arían", 20, 2), w("erían", 20, 2), w("irían", 20, 2), w("en", -1, 1),
    w("asen", 24, 2), w("iesen", 24, 2), w("aron", -1, 2), w("ieron", -1, 2), w("arán", -1, 2), w("erán", -1, 2),
    w("irán", -1, 2), w("ado", -1, 2), w("ido", -1, 2), w("ando", -1, 2), w("iendo", -1, 2), w("ar", -1, 2),
    w("er", -1, 2), w("ir", -1, 2), w("as", -1, 2), w("abas", 39, 2), w("adas", 39, 2), w("idas", 39, 2),
    w("aras", 39, 2), w("ieras", 39, 2), w("ías", 39, 2), w("arías", 45, 2), w("erías", 45, 2), w("irías", 45, 2),
    w("es", -1, 1), w("ases", 49, 2), w("ieses", 49, 2), w("abais", -1, 2), w("arais", -1, 2), w("ierais", -1, 2),
    w("íais", -1, 2), w("aríais", 55, 2), w("eríais", 55, 2), w("iríais", 55, 2), w("aseis", -1, 2), w("ieseis", -1, 2),
    w("asteis", -1, 2), w("isteis", -1, 2), w("áis", -1, 2), w("éis", -1, 1), w("aréis", 64, 2), w("eréis", 64, 2),
    w("iréis", 64, 2), w("ados", -1, 2), w("idos", -1, 2), w("amos", -1, 2), w("ábamos", 70, 2), w("áramos", 70, 2),
    w("iéramos", 70, 2), w("íamos", 70, 2), w("aríamos", 74, 2), w("eríamos", 74, 2), w("iríamos", 74, 2),
    w("emos", -1, 1), w("aremos", 78, 2), w("eremos", 78, 2), w("iremos", 78, 2), w("ásemos", 78, 2),
    w("iésemos", 78, 2), w("imos", -1, 2), w("arás", -1, 2), w("erás", -1, 2), w("irás", -1, 2), w("ís", -1, 2),
    w("ará", -1, 2), w("erá", -1, 2), w("irá", -1, 2), w("aré", -1, 2), w("eré", -1, 2), w("iré", -1, 2),
    w("ió", -1, 2),
]);

#[rustfmt::skip]
pub(super) static A_9: Table<Context> = Table::new(&[
    w("a", -1, 1), w("e", -1, 2), w("o", -1, 1), w("os", -1, 1), w("á", -1, 1), w("é", -1, 2), w("í", -1, 1),
    w("ó", -1, 1),
]);

#[rustfmt::skip]
pub(super) static G_V: &[u8] = &[
    17, 65, 16, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 17, 4, 10,
];
