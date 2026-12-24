// Written by scripts/snowball.py from Snowball 2.2.0's arabic.sbl.
use super::*;
use crate::stem::env::{Table, w};

#[rustfmt::skip]
pub(super) static A_0: Table<Context> = Table::new(&[
    w("\u{0640}", -1, 1), w("\u{064B}", -1, 1), w("\u{064C}", -1, 1), w("\u{064D}", -1, 1), w("\u{064E}", -1, 1),
    w("\u{064F}", -1, 1), w("\u{0650}", -1, 1), w("\u{0651}", -1, 1), w("\u{0652}", -1, 1), w("\u{0660}", -1, 2),
    w("\u{0661}", -1, 3), w("\u{0662}", -1, 4), w("\u{0663}", -1, 5), w("\u{0664}", -1, 6), w("\u{0665}", -1, 7),
    w("\u{0666}", -1, 8), w("\u{0667}", -1, 9), w("\u{0668}", -1, 10), w("\u{0669}", -1, 11), w("\u{FE80}", -1, 12),
    w("\u{FE81}", -1, 16), w("\u{FE82}", -1, 16), w("\u{FE83}", -1, 13), w("\u{FE84}", -1, 13), w("\u{FE85}", -1, 17),
    w("\u{FE86}", -1, 17), w("\u{FE87}", -1, 14), w("\u{FE88}", -1, 14), w("\u{FE89}", -1, 15), w("\u{FE8A}", -1, 15),
    w("\u{FE8B}", -1, 15), w("\u{FE8C}", -1, 15), w("\u{FE8D}", -1, 18), w("\u{FE8E}", -1, 18), w("\u{FE8F}", -1, 19),
    w("\u{FE90}", -1, 19), w("\u{FE91}", -1, 19), w("\u{FE92}", -1, 19), w("\u{FE93}", -1, 20), w("\u{FE94}", -1, 20),
    w("\u{FE95}", -1, 21), w("\u{FE96}", -1, 21), w("\u{FE97}", -1, 21), w("\u{FE98}", -1, 21), w("\u{FE99}", -1, 22),
    w("\u{FE9A}", -1, 22), w("\u{FE9B}", -1, 22), w("\u{FE9C}", -1, 22), w("\u{FE9D}", -1, 23), w("\u{FE9E}", -1, 23),
    w("\u{FE9F}", -1, 23), w("\u{FEA0}", -1, 23), w("\u{FEA1}", -1, 24), w("\u{FEA2}", -1, 24), w("\u{FEA3}", -1, 24),
    w("\u{FEA4}", -1, 24), w("\u{FEA5}", -1, 25), w("\u{FEA6}", -1, 25), w("\u{FEA7}", -1, 25), w("\u{FEA8}", -1, 25),
    w("\u{FEA9}", -1, 26), w("\u{FEAA}", -1, 26), w("\u{FEAB}", -1, 27), w("\u{FEAC}", -1, 27), w("\u{FEAD}", -1, 28),
    w("\u{FEAE}", -1, 28), w("\u{FEAF}", -1, 29), w("\u{FEB0}", -1, 29), w("\u{FEB1}", -1, 30), w("\u{FEB2}", -1, 30),
    w("\u{FEB3}", -1, 30), w("\u{FEB4}", -1, 30), w("\u{FEB5}", -1, 31), w("\u{FEB6}", -1, 31), w("\u{FEB7}", -1, 31),
    w("\u{FEB8}", -1, 31), w("\u{FEB9}", -1, 32), w("\u{FEBA}", -1, 32), w("\u{FEBB}", -1, 32), w("\u{FEBC}", -1, 32),
    w("\u{FEBD}", -1, 33), w("\u{FEBE}", -1, 33), w("\u{FEBF}", -1, 33), w("\u{FEC0}", -1, 33), w("\u{FEC1}", -1, 34),
    w("\u{FEC2}", -1, 34), w("\u{FEC3}", -1, 34), w("\u{FEC4}", -1, 34), w("\u{FEC5}", -1, 35), w("\u{FEC6}", -1, 35),
    w("\u{FEC7}", -1, 35), w("\u{FEC8}", -1, 35), w("\u{FEC9}", -1, 36), w("\u{FECA}", -1, 36), w("\u{FECB}", -1, 36),
    w("\u{FECC}", -1, 36), w("\u{FECD}", -1, 37), w("\u{FECE}", -1, 37), w("\u{FECF}", -1, 37), w("\u{FED0}", -1, 37),
    w("\u{FED1}", -1, 38), w("\u{FED2}", -1, 38), w("\u{FED3}", -1, 38), w("\u{FED4}", -1, 38), w("\u{FED5}", -1, 39),
    w("\u{FED6}", -1, 39), w("\u{FED7}", -1, 39), w("\u{FED8}", -1, 39), w("\u{FED9}", -1, 40), w("\u{FEDA}", -1, 40),
    w("\u{FEDB}", -1, 40), w("\u{FEDC}", -1, 40), w("\u{FEDD}", -1, 41), w("\u{FEDE}", -1, 41), w("\u{FEDF}", -1, 41),
    w("\u{FEE0}", -1, 41), w("\u{FEE1}", -1, 42), w("\u{FEE2}", -1, 42), w("\u{FEE3}", -1, 42), w("\u{FEE4}", -1, 42),
    w("\u{FEE5}", -1, 43), w("\u{FEE6}", -1, 43), w("\u{FEE7}", -1, 43), w("\u{FEE8}", -1, 43), w("\u{FEE9}", -1, 44),
    w("\u{FEEA}", -1, 44), w("\u{FEEB}", -1, 44), w("\u{FEEC}", -1, 44), w("\u{FEED}", -1, 45), w("\u{FEEE}", -1, 45),
    w("\u{FEEF}", -1, 46), w("\u{FEF0}", -1, 46), w("\u{FEF1}", -1, 47), w("\u{FEF2}", -1, 47), w("\u{FEF3}", -1, 47),
    w("\u{FEF4}", -1, 47), w("\u{FEF5}", -1, 51), w("\u{FEF6}", -1, 51), w("\u{FEF7}", -1, 49), w("\u{FEF8}", -1, 49),
    w("\u{FEF9}", -1, 50), w("\u{FEFA}", -1, 50), w("\u{FEFB}", -1, 48), w("\u{FEFC}", -1, 48),
]);

#[rustfmt::skip]
pub(super) static A_1: Table<Context> = Table::new(&[
    w("\u{0622}", -1, 1), w("\u{0623}", -1, 1), w("\u{0624}", -1, 1), w("\u{0625}", -1, 1), w("\u{0626}", -1, 1),
]);

#[rustfmt::skip]
pub(super) static A_2: Table<Context> = Table::new(&[
    w("\u{0622}", -1, 1), w("\u{0623}", -1, 1), w("\u{0624}", -1, 2), w("\u{0625}", -1, 1), w("\u{0626}", -1, 3),
]);

#[rustfmt::skip]
pub(super) static A_3: Table<Context> = Table::new(&[
    w("\u{0627}\u{0644}", -1, 2), w("\u{0628}\u{0627}\u{0644}", -1, 1), w("\u{0643}\u{0627}\u{0644}", -1, 1),
    w("\u{0644}\u{0644}", -1, 2),
]);

#[rustfmt::skip]
pub(super) static A_4: Table<Context> = Table::new(&[
    w("\u{0623}\u{0622}", -1, 2), w("\u{0623}\u{0623}", -1, 1), w("\u{0623}\u{0624}", -1, 1),
    w("\u{0623}\u{0625}", -1, 4), w("\u{0623}\u{0627}", -1, 3),
]);

#[rustfmt::skip]
pub(super) static A_5: Table<Context> = Table::new(&[
    w("\u{0641}", -1, 1), w("\u{0648}", -1, 1),
]);

#[rustfmt::skip]
pub(super) static A_6: Table<Context> = Table::new(&[
    w("\u{0627}\u{0644}", -1, 2), w("\u{0628}\u{0627}\u{0644}", -1, 1), w("\u{0643}\u{0627}\u{0644}", -1, 1),
    w("\u{0644}\u{0644}", -1, 2),
]);

#[rustfmt::skip]
pub(super) static A_7: Table<Context> = Table::new(&[
    w("\u{0628}", -1, 1), w("\u{0628}\u{0627}", 0, -1), w("\u{0628}\u{0628}", 0, 2), w("\u{0643}\u{0643}", -1, 3),
]);

#[rustfmt::skip]
pub(super) static A_8: Table<Context> = Table::new(&[
    w("\u{0633}\u{0623}", -1, 4), w("\u{0633}\u{062A}", -1, 2), w("\u{0633}\u{0646}", -1, 3),
    w("\u{0633}\u{064A}", -1, 1),
]);

#[rustfmt::skip]
pub(super) static A_9: Table<Context> = Table::new(&[
    w("\u{062A}\u{0633}\u{062A}", -1, 1), w("\u{0646}\u{0633}\u{062A}", -1, 1), w("\u{064A}\u{0633}\u{062A}", -1, 1),
]);

#[rustfmt::skip]
pub(super) static A_10: Table<Context> = Table::new(&[
    w("\u{0643}", -1, 1), w("\u{0643}\u{0645}", -1, 2), w("\u{0647}\u{0645}", -1, 2), w("\u{0647}\u{0646}", -1, 2),
    w("\u{0647}", -1, 1), w("\u{064A}", -1, 1), w("\u{0643}\u{0645}\u{0627}", -1, 3),
    w("\u{0647}\u{0645}\u{0627}", -1, 3), w("\u{0646}\u{0627}", -1, 2), w("\u{0647}\u{0627}", -1, 2),
]);

#[rustfmt::skip]
pub(super) static A_11: Table<Context> = Table::new(&[
    w("\u{0646}", -1, 1),
]);

#[rustfmt::skip]
pub(super) static A_12: Table<Context> = Table::new(&[
    w("\u{0648}", -1, 1), w("\u{064A}", -1, 1), w("\u{0627}", -1, 1),
]);

#[rustfmt::skip]
pub(super) static A_13: Table<Context> = Table::new(&[
    w("\u{0627}\u{062A}", -1, 1),
]);

#[rustfmt::skip]
pub(super) static A_14: Table<Context> = Table::new(&[
    w("\u{062A}", -1, 1),
]);

#[rustfmt::skip]
pub(super) static A_15: Table<Context> = Table::new(&[
    w("\u{0629}", -1, 1),
]);

#[rustfmt::skip]
pub(super) static A_16: Table<Context> = Table::new(&[
    w("\u{064A}", -1, 1),
]);

#[rustfmt::skip]
pub(super) static A_17: Table<Context> = Table::new(&[
    w("\u{0643}", -1, 1), w("\u{0643}\u{0645}", -1, 2), w("\u{0647}\u{0645}", -1, 2), w("\u{0643}\u{0646}", -1, 2),
    w("\u{0647}\u{0646}", -1, 2), w("\u{0647}", -1, 1), w("\u{0643}\u{0645}\u{0648}", -1, 3),
    w("\u{0646}\u{064A}", -1, 2), w("\u{0643}\u{0645}\u{0627}", -1, 3), w("\u{0647}\u{0645}\u{0627}", -1, 3),
    w("\u{0646}\u{0627}", -1, 2), w("\u{0647}\u{0627}", -1, 2),
]);

#[rustfmt::skip]
pub(super) static A_18: Table<Context> = Table::new(&[
    w("\u{0646}", -1, 1), w("\u{0648}\u{0646}", 0, 3), w("\u{064A}\u{0646}", 0, 3), w("\u{0627}\u{0646}", 0, 3),
    w("\u{062A}\u{0646}", 0, 2), w("\u{064A}", -1, 1), w("\u{0627}", -1, 1), w("\u{062A}\u{0645}\u{0627}", 6, 4),
    w("\u{0646}\u{0627}", 6, 2), w("\u{062A}\u{0627}", 6, 2), w("\u{062A}", -1, 1),
]);

#[rustfmt::skip]
pub(super) static A_19: Table<Context> = Table::new(&[
    w("\u{062A}\u{0645}", -1, 1), w("\u{0648}\u{0627}", -1, 1),
]);

#[rustfmt::skip]
pub(super) static A_20: Table<Context> = Table::new(&[
    w("\u{0648}", -1, 1), w("\u{062A}\u{0645}\u{0648}", 0, 2),
]);

#[rustfmt::skip]
pub(super) static A_21: Table<Context> = Table::new(&[
    w("\u{0649}", -1, 1),
]);
