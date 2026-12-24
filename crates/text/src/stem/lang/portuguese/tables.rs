// Written by scripts/snowball.py from Snowball 2.2.0's portuguese.sbl.
use super::*;
use crate::stem::env::{Table, w};

#[rustfmt::skip]
pub(super) static A_0: Table<Context> = Table::new(&[
    w("", -1, 3), w("ã", 0, 1), w("õ", 0, 2),
]);

#[rustfmt::skip]
pub(super) static A_1: Table<Context> = Table::new(&[
    w("", -1, 3), w("a~", 0, 1), w("o~", 0, 2),
]);

#[rustfmt::skip]
pub(super) static A_2: Table<Context> = Table::new(&[
    w("ic", -1, -1), w("ad", -1, -1), w("os", -1, -1), w("iv", -1, 1),
]);

#[rustfmt::skip]
pub(super) static A_3: Table<Context> = Table::new(&[
    w("ante", -1, 1), w("avel", -1, 1), w("ível", -1, 1),
]);

#[rustfmt::skip]
pub(super) static A_4: Table<Context> = Table::new(&[
    w("ic", -1, 1), w("abil", -1, 1), w("iv", -1, 1),
]);

#[rustfmt::skip]
pub(super) static A_5: Table<Context> = Table::new(&[
    w("ica", -1, 1), w("ância", -1, 1), w("ência", -1, 4), w("logia", -1, 2), w("ira", -1, 9), w("adora", -1, 1),
    w("osa", -1, 1), w("ista", -1, 1), w("iva", -1, 8), w("eza", -1, 1), w("idade", -1, 7), w("ante", -1, 1),
    w("mente", -1, 6), w("amente", 12, 5), w("ável", -1, 1), w("ível", -1, 1), w("ico", -1, 1), w("ismo", -1, 1),
    w("oso", -1, 1), w("amento", -1, 1), w("imento", -1, 1), w("ivo", -1, 8), w("aça~o", -1, 1), w("uça~o", -1, 3),
    w("ador", -1, 1), w("icas", -1, 1), w("ências", -1, 4), w("logias", -1, 2), w("iras", -1, 9), w("adoras", -1, 1),
    w("osas", -1, 1), w("istas", -1, 1), w("ivas", -1, 8), w("ezas", -1, 1), w("idades", -1, 7), w("adores", -1, 1),
    w("antes", -1, 1), w("aço~es", -1, 1), w("uço~es", -1, 3), w("icos", -1, 1), w("ismos", -1, 1), w("osos", -1, 1),
    w("amentos", -1, 1), w("imentos", -1, 1), w("ivos", -1, 8),
]);

#[rustfmt::skip]
pub(super) static A_6: Table<Context> = Table::new(&[
    w("ada", -1, 1), w("ida", -1, 1), w("ia", -1, 1), w("aria", 2, 1), w("eria", 2, 1), w("iria", 2, 1),
    w("ara", -1, 1), w("era", -1, 1), w("ira", -1, 1), w("ava", -1, 1), w("asse", -1, 1), w("esse", -1, 1),
    w("isse", -1, 1), w("aste", -1, 1), w("este", -1, 1), w("iste", -1, 1), w("ei", -1, 1), w("arei", 16, 1),
    w("erei", 16, 1), w("irei", 16, 1), w("am", -1, 1), w("iam", 20, 1), w("ariam", 21, 1), w("eriam", 21, 1),
    w("iriam", 21, 1), w("aram", 20, 1), w("eram", 20, 1), w("iram", 20, 1), w("avam", 20, 1), w("em", -1, 1),
    w("arem", 29, 1), w("erem", 29, 1), w("irem", 29, 1), w("assem", 29, 1), w("essem", 29, 1), w("issem", 29, 1),
    w("ado", -1, 1), w("ido", -1, 1), w("ando", -1, 1), w("endo", -1, 1), w("indo", -1, 1), w("ara~o", -1, 1),
    w("era~o", -1, 1), w("ira~o", -1, 1), w("ar", -1, 1), w("er", -1, 1), w("ir", -1, 1), w("as", -1, 1),
    w("adas", 47, 1), w("idas", 47, 1), w("ias", 47, 1), w("arias", 50, 1), w("erias", 50, 1), w("irias", 50, 1),
    w("aras", 47, 1), w("eras", 47, 1), w("iras", 47, 1), w("avas", 47, 1), w("es", -1, 1), w("ardes", 58, 1),
    w("erdes", 58, 1), w("irdes", 58, 1), w("ares", 58, 1), w("eres", 58, 1), w("ires", 58, 1), w("asses", 58, 1),
    w("esses", 58, 1), w("isses", 58, 1), w("astes", 58, 1), w("estes", 58, 1), w("istes", 58, 1), w("is", -1, 1),
    w("ais", 71, 1), w("eis", 71, 1), w("areis", 73, 1), w("ereis", 73, 1), w("ireis", 73, 1), w("áreis", 73, 1),
    w("éreis", 73, 1), w("íreis", 73, 1), w("ásseis", 73, 1), w("ésseis", 73, 1), w("ísseis", 73, 1), w("áveis", 73, 1),
    w("íeis", 73, 1), w("aríeis", 84, 1), w("eríeis", 84, 1), w("iríeis", 84, 1), w("ados", -1, 1), w("idos", -1, 1),
    w("amos", -1, 1), w("áramos", 90, 1), w("éramos", 90, 1), w("íramos", 90, 1), w("ávamos", 90, 1), w("íamos", 90, 1),
    w("aríamos", 95, 1), w("eríamos", 95, 1), w("iríamos", 95, 1), w("emos", -1, 1), w("aremos", 99, 1),
    w("eremos", 99, 1), w("iremos", 99, 1), w("ássemos", 99, 1), w("êssemos", 99, 1), w("íssemos", 99, 1),
    w("imos", -1, 1), w("armos", -1, 1), w("ermos", -1, 1), w("irmos", -1, 1), w("ámos", -1, 1), w("arás", -1, 1),
    w("erás", -1, 1), w("irás", -1, 1), w("eu", -1, 1), w("iu", -1, 1), w("ou", -1, 1), w("ará", -1, 1),
    w("erá", -1, 1), w("irá", -1, 1),
]);

#[rustfmt::skip]
pub(super) static A_7: Table<Context> = Table::new(&[
    w("a", -1, 1), w("i", -1, 1), w("o", -1, 1), w("os", -1, 1), w("á", -1, 1), w("í", -1, 1), w("ó", -1, 1),
]);

#[rustfmt::skip]
pub(super) static A_8: Table<Context> = Table::new(&[
    w("e", -1, 1), w("ç", -1, 2), w("é", -1, 1), w("ê", -1, 1),
]);

#[rustfmt::skip]
pub(super) static G_V: &[u8] = &[
    17, 65, 16, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 3, 19, 12, 2,
];
