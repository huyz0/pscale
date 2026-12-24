// Written by scripts/snowball.py from Snowball 2.2.0's tamil.sbl.
use super::*;
use crate::stem::env::{Table, w};

#[rustfmt::skip]
pub(super) static A_0: Table<Context> = Table::new(&[
    w("\u{0B95}", -1, -1), w("\u{0B99}", -1, -1), w("\u{0B9A}", -1, -1), w("\u{0B9E}", -1, -1), w("\u{0BA4}", -1, -1),
    w("\u{0BA8}", -1, -1), w("\u{0BAA}", -1, -1), w("\u{0BAE}", -1, -1), w("\u{0BAF}", -1, -1), w("\u{0BB5}", -1, -1),
]);

#[rustfmt::skip]
pub(super) static A_1: Table<Context> = Table::new(&[
    w("\u{0BA8}\u{0BCD}\u{0BA4}\u{0BCD}", -1, -1), w("\u{0BA8}\u{0BCD}", -1, -1), w("\u{0BA8}\u{0BCD}\u{0BA4}", -1, -1),
]);

#[rustfmt::skip]
pub(super) static A_2: Table<Context> = Table::new(&[
    w("\u{0BC0}", -1, -1), w("\u{0BC8}", -1, -1), w("\u{0BBF}", -1, -1),
]);

#[rustfmt::skip]
pub(super) static A_3: Table<Context> = Table::new(&[
    w("\u{0B95}", -1, -1), w("\u{0B9A}", -1, -1), w("\u{0B9F}", -1, -1), w("\u{0BA4}", -1, -1), w("\u{0BAA}", -1, -1),
    w("\u{0BB1}", -1, -1),
]);

#[rustfmt::skip]
pub(super) static A_4: Table<Context> = Table::new(&[
    w("\u{0B95}", -1, -1), w("\u{0B9A}", -1, -1), w("\u{0B9F}", -1, -1), w("\u{0BA4}", -1, -1), w("\u{0BAA}", -1, -1),
    w("\u{0BB1}", -1, -1),
]);

#[rustfmt::skip]
pub(super) static A_5: Table<Context> = Table::new(&[
    w("\u{0B95}", -1, -1), w("\u{0B9A}", -1, -1), w("\u{0B9F}", -1, -1), w("\u{0BA4}", -1, -1), w("\u{0BAA}", -1, -1),
    w("\u{0BB1}", -1, -1),
]);

#[rustfmt::skip]
pub(super) static A_6: Table<Context> = Table::new(&[
    w("\u{0BAF}", -1, -1), w("\u{0BB0}", -1, -1), w("\u{0BB2}", -1, -1), w("\u{0BB3}", -1, -1), w("\u{0BB4}", -1, -1),
    w("\u{0BB5}", -1, -1),
]);

#[rustfmt::skip]
pub(super) static A_7: Table<Context> = Table::new(&[
    w("\u{0B99}", -1, -1), w("\u{0B9E}", -1, -1), w("\u{0BA3}", -1, -1), w("\u{0BA8}", -1, -1), w("\u{0BA9}", -1, -1),
    w("\u{0BAE}", -1, -1),
]);

#[rustfmt::skip]
pub(super) static A_8: Table<Context> = Table::new(&[
    w("\u{0BB5}\u{0BCD}", -1, -1), w("\u{0BAF}", -1, -1), w("\u{0BB5}", -1, -1),
]);

#[rustfmt::skip]
pub(super) static A_9: Table<Context> = Table::new(&[
    w("\u{0BC0}", -1, -1), w("\u{0BC1}", -1, -1), w("\u{0BC2}", -1, -1), w("\u{0BC6}", -1, -1), w("\u{0BC7}", -1, -1),
    w("\u{0BC8}", -1, -1), w("\u{0BBE}", -1, -1), w("\u{0BBF}", -1, -1),
]);

#[rustfmt::skip]
pub(super) static A_10: Table<Context> = Table::new(&[
    w("\u{0BC0}", -1, -1), w("\u{0BC1}", -1, -1), w("\u{0BC2}", -1, -1), w("\u{0BC6}", -1, -1), w("\u{0BC7}", -1, -1),
    w("\u{0BC8}", -1, -1), w("\u{0BBE}", -1, -1), w("\u{0BBF}", -1, -1),
]);

#[rustfmt::skip]
pub(super) static A_11: Table<Context> = Table::new(&[
    w("\u{0B85}", -1, -1), w("\u{0B87}", -1, -1), w("\u{0B89}", -1, -1),
]);

#[rustfmt::skip]
pub(super) static A_12: Table<Context> = Table::new(&[
    w("\u{0B95}", -1, -1), w("\u{0B99}", -1, -1), w("\u{0B9A}", -1, -1), w("\u{0B9E}", -1, -1), w("\u{0BA4}", -1, -1),
    w("\u{0BA8}", -1, -1), w("\u{0BAA}", -1, -1), w("\u{0BAE}", -1, -1), w("\u{0BAF}", -1, -1), w("\u{0BB5}", -1, -1),
]);

#[rustfmt::skip]
pub(super) static A_13: Table<Context> = Table::new(&[
    w("\u{0B95}", -1, -1), w("\u{0B9A}", -1, -1), w("\u{0B9F}", -1, -1), w("\u{0BA4}", -1, -1), w("\u{0BAA}", -1, -1),
    w("\u{0BB1}", -1, -1),
]);

#[rustfmt::skip]
pub(super) static A_14: Table<Context> = Table::new(&[
    w("\u{0BC7}", -1, -1), w("\u{0BCB}", -1, -1), w("\u{0BBE}", -1, -1),
]);

#[rustfmt::skip]
pub(super) static A_15: Table<Context> = Table::new(&[
    w("\u{0BAA}\u{0BBF}", -1, -1), w("\u{0BB5}\u{0BBF}", -1, -1),
]);

#[rustfmt::skip]
pub(super) static A_16: Table<Context> = Table::new(&[
    w("\u{0BC0}", -1, -1), w("\u{0BC1}", -1, -1), w("\u{0BC2}", -1, -1), w("\u{0BC6}", -1, -1), w("\u{0BC7}", -1, -1),
    w("\u{0BC8}", -1, -1), w("\u{0BBE}", -1, -1), w("\u{0BBF}", -1, -1),
]);

#[rustfmt::skip]
pub(super) static A_17: Table<Context> = Table::new(&[
    w("\u{0BAA}\u{0B9F}\u{0BCD}\u{0B9F}\u{0BC1}", -1, -1),
    w("\u{0BB5}\u{0BBF}\u{0B9F}\u{0BCD}\u{0B9F}\u{0BC1}", -1, -1), w("\u{0BAA}\u{0B9F}\u{0BC1}", -1, -1),
    w("\u{0BB5}\u{0BBF}\u{0B9F}\u{0BC1}", -1, -1), w("\u{0BAA}\u{0B9F}\u{0BCD}\u{0B9F}\u{0BA4}\u{0BC1}", -1, -1),
    w("\u{0BC6}\u{0BB2}\u{0BCD}\u{0BB2}\u{0BBE}\u{0BAE}\u{0BCD}", -1, -1),
    w("\u{0BAA}\u{0B9F}\u{0BCD}\u{0B9F}", -1, -1), w("\u{0BAA}\u{0B9F}\u{0BCD}\u{0B9F}\u{0BA3}", -1, -1),
    w("\u{0BA4}\u{0BBE}\u{0BA9}", -1, -1), w("\u{0BAA}\u{0B9F}\u{0BBF}\u{0BA4}\u{0BBE}\u{0BA9}", 8, -1),
    w("\u{0B95}\u{0BC1}\u{0BB0}\u{0BBF}\u{0BAF}", -1, -1), w("\u{0BAA}\u{0B9F}\u{0BBF}", -1, -1),
    w("\u{0BAA}\u{0BB1}\u{0BCD}\u{0BB1}\u{0BBF}", -1, -1),
]);

#[rustfmt::skip]
pub(super) static A_18: Table<Context> = Table::new(&[
    w("\u{0B95}", -1, -1), w("\u{0B9A}", -1, -1), w("\u{0B9F}", -1, -1), w("\u{0BA4}", -1, -1), w("\u{0BAA}", -1, -1),
    w("\u{0BB1}", -1, -1),
]);

#[rustfmt::skip]
pub(super) static A_19: Table<Context> = Table::new(&[
    w("\u{0B95}", -1, -1), w("\u{0B9A}", -1, -1), w("\u{0B9F}", -1, -1), w("\u{0BA4}", -1, -1), w("\u{0BAA}", -1, -1),
    w("\u{0BB1}", -1, -1),
]);

#[rustfmt::skip]
pub(super) static A_20: Table<Context> = Table::new(&[
    w("\u{0BC0}", -1, -1), w("\u{0BC1}", -1, -1), w("\u{0BC2}", -1, -1), w("\u{0BC6}", -1, -1), w("\u{0BC7}", -1, -1),
    w("\u{0BC8}", -1, -1), w("\u{0BBE}", -1, -1), w("\u{0BBF}", -1, -1),
]);

#[rustfmt::skip]
pub(super) static A_21: Table<Context> = Table::new(&[
    w("\u{0BC0}", -1, -1), w("\u{0BC1}", -1, -1), w("\u{0BC2}", -1, -1), w("\u{0BC6}", -1, -1), w("\u{0BC7}", -1, -1),
    w("\u{0BC8}", -1, -1), w("\u{0BBE}", -1, -1), w("\u{0BBF}", -1, -1),
]);

#[rustfmt::skip]
pub(super) static A_22: Table<Context> = Table::new(&[
    w("\u{0BAA}\u{0B9F}\u{0BC1}", -1, -1),
    w("\u{0B95}\u{0BCA}\u{0BA3}\u{0BCD}\u{0B9F}\u{0BBF}\u{0BB0}\u{0BCD}", -1, -1),
]);

#[rustfmt::skip]
pub(super) static A_23: Table<Context> = Table::new(&[
    w("\u{0B85}", -1, -1), w("\u{0B86}", -1, -1), w("\u{0B87}", -1, -1), w("\u{0B88}", -1, -1), w("\u{0B89}", -1, -1),
    w("\u{0B8A}", -1, -1), w("\u{0B8E}", -1, -1), w("\u{0B8F}", -1, -1), w("\u{0B90}", -1, -1), w("\u{0B92}", -1, -1),
    w("\u{0B93}", -1, -1), w("\u{0B94}", -1, -1),
]);

#[rustfmt::skip]
pub(super) static A_24: Table<Context> = Table::new(&[
    w("\u{0BC0}", -1, -1), w("\u{0BC1}", -1, -1), w("\u{0BC2}", -1, -1), w("\u{0BC6}", -1, -1), w("\u{0BC7}", -1, -1),
    w("\u{0BC8}", -1, -1), w("\u{0BBE}", -1, -1), w("\u{0BBF}", -1, -1),
]);

#[rustfmt::skip]
pub(super) static A_25: Table<Context> = Table::new(&[
    w("\u{0B95}\u{0BBF}\u{0BA9}\u{0BCD}\u{0BB1}\u{0BCD}", -1, -1),
    w("\u{0BBE}\u{0BA8}\u{0BBF}\u{0BA9}\u{0BCD}\u{0BB1}\u{0BCD}", -1, -1),
    w("\u{0B95}\u{0BBF}\u{0BB1}\u{0BCD}", -1, -1), w("\u{0B95}\u{0BBF}\u{0BA9}\u{0BCD}\u{0BB1}", -1, -1),
    w("\u{0BBE}\u{0BA8}\u{0BBF}\u{0BA9}\u{0BCD}\u{0BB1}", -1, -1), w("\u{0B95}\u{0BBF}\u{0BB1}", -1, -1),
]);
