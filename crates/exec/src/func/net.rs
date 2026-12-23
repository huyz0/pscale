//! The functions of `network.c`, `mac.c` and `mac8.c`.

use super::kernel::{Arg, Bool, Int4, Int8, Out, Ret, Strings, Text};
use super::table;
use crate::batch::{Column, Values};
use crate::error::Result;
use crate::scalar::mac;
use crate::scalar::net::Net;
use crate::types::{Datum, TypeKind};

macro_rules! net_kind {
    ($name:ident) => {
        #[doc = concat!("`", stringify!($name), "` arguments, unpacked.")]
        pub(super) struct $name;

        impl Arg for $name {
            const KIND: TypeKind = TypeKind::$name;
            type Ref<'a> = Net;
            type Rows<'a> = Strings<'a>;
            fn rows(c: &Column) -> Strings<'_> {
                Text::rows(c)
            }
            #[inline]
            fn at<'a: 'a>(rows: Strings<'a>, i: usize) -> Net {
                Net::of(Text::at(rows, i))
            }
            fn of(d: &Datum) -> Net {
                Net::of(Text::of(d))
            }
        }
    };
}

net_kind!(Inet);
net_kind!(Cidr);

macro_rules! mac_kind {
    ($name:ident, $value:path, $word:path) => {
        #[doc = concat!("`", stringify!($name), "` arguments and results, as numbers.")]
        pub(super) struct $name;

        impl Arg for $name {
            const KIND: TypeKind = TypeKind::$name;
            type Ref<'a> = u64;
            type Rows<'a> = &'a [i64];
            fn rows(c: &Column) -> &[i64] {
                Int8::rows(c)
            }
            #[inline]
            fn at<'a: 'a>(rows: &'a [i64], i: usize) -> u64 {
                $value(rows[i])
            }
            fn of(d: &Datum) -> u64 {
                match d {
                    Datum::Word(_, v) => $value(*v),
                    _ => unreachable!("{d:?} is of another type"),
                }
            }
        }

        impl Ret for $name {
            type Item = i64;
            fn values(v: Vec<i64>) -> Values {
                Values::I64(v)
            }
            fn datum(v: i64) -> Datum {
                Datum::Word(Self::KIND, v)
            }
        }

        impl $name {
            /// What a column holds for `v`.
            #[inline]
            fn word(v: u64) -> Result<i64> {
                Ok($word(v))
            }
        }
    };
}

mac_kind!(Macaddr, mac::of_key, mac::key);
mac_kind!(Macaddr8, mac::of_wide_key, mac::wide_key);

const LOW6: u64 = (1 << 48) - 1;

table! {
    598 "abbrev" (a: Inet) -> Text |out| = out.put(a.text(false).bytes());
    599 "abbrev" (a: Cidr) -> Text |out| = out.put(a.short_text().bytes());
    698 "broadcast" (a: Inet) -> Inet |out| = put(a.broadcast(), out);
    1715 "cidr" (a: Inet) -> Cidr |out| = put(a.network(), out);
    711 "family" (a: Inet) -> Int4 = Ok(if a.v6 { 6 } else { 4 });
    699 "host" (a: Inet) -> Text |out| = out.put(a.host_text().bytes());
    1362 "hostmask" (a: Inet) -> Inet |out| = put(a.hostmask(), out);
    4063 "inet_merge" (a: Inet, b: Inet) -> Cidr |out| = put(a.merge(b)?, out);
    4071 "inet_same_family" (a: Inet, b: Inet) -> Bool = Ok((a.v6 == b.v6).into());
    2628 "inetand" (a: Inet, b: Inet) -> Inet |out| = put(a.zip(b, "AND", |x, y| x & y)?, out);
    2633 "inetmi" (a: Inet, b: Inet) -> Int8 = a.distance(b);
    2632 "inetmi_int8" (a: Inet, n: Int8) -> Inet |out| = put(a.plus(n.wrapping_neg())?, out);
    2627 "inetnot" (a: Inet) -> Inet |out| = put(a.inverted(), out);
    2629 "inetor" (a: Inet, b: Inet) -> Inet |out| = put(a.zip(b, "OR", |x, y| x | y)?, out);
    2630 "inetpl" (a: Inet, n: Int8) -> Inet |out| = put(a.plus(n)?, out);
    2631 "int8pl_inet" (n: Int8, a: Inet) -> Inet |out| = put(a.plus(n)?, out);
    4124 "macaddr" (a: Macaddr8) -> Macaddr = Macaddr::word(mac::narrow(a)?);
    4123 "macaddr8" (a: Macaddr) -> Macaddr8 = Macaddr8::word(mac::widen(a));
    4121 "macaddr8_and" (a: Macaddr8, b: Macaddr8) -> Macaddr8 = Macaddr8::word(a & b);
    4120 "macaddr8_not" (a: Macaddr8) -> Macaddr8 = Macaddr8::word(!a);
    4122 "macaddr8_or" (a: Macaddr8, b: Macaddr8) -> Macaddr8 = Macaddr8::word(a | b);
    4125 "macaddr8_set7bit" (a: Macaddr8) -> Macaddr8 = Macaddr8::word(a | 2 << 56);
    3145 "macaddr_and" (a: Macaddr, b: Macaddr) -> Macaddr = Macaddr::word(a & b);
    3144 "macaddr_not" (a: Macaddr) -> Macaddr = Macaddr::word(!a & LOW6);
    3146 "macaddr_or" (a: Macaddr, b: Macaddr) -> Macaddr = Macaddr::word(a | b);
    697 "masklen" (a: Inet) -> Int4 = Ok(a.bits.into());
    696 "netmask" (a: Inet) -> Inet |out| = put(a.netmask(), out);
    683 "network" (a: Inet) -> Cidr |out| = put(a.network(), out);
    3562 "network_larger" (a: Inet, b: Inet) -> Inet |out| = put(if a.key() > b.key() { a } else { b }, out);
    3551 "network_overlap" (a: Inet, b: Inet) -> Bool = Ok(a.overlaps(b).into());
    3563 "network_smaller" (a: Inet, b: Inet) -> Inet |out| = put(if a.key() < b.key() { a } else { b }, out);
    927 "network_sub" (a: Inet, b: Inet) -> Bool = Ok((a.bits > b.bits && a.overlaps(b)).into());
    928 "network_subeq" (a: Inet, b: Inet) -> Bool = Ok((a.bits >= b.bits && a.overlaps(b)).into());
    929 "network_sup" (a: Inet, b: Inet) -> Bool = Ok((a.bits < b.bits && a.overlaps(b)).into());
    930 "network_supeq" (a: Inet, b: Inet) -> Bool = Ok((a.bits <= b.bits && a.overlaps(b)).into());
    605 "set_masklen" (a: Inet, n: Int4) -> Inet |out| = put(a.with_bits(n)?, out);
    635 "set_masklen" (a: Cidr, n: Int4) -> Cidr |out| = put(a.with_bits(n)?.network(), out);
    730 "text" (a: Inet) -> Text |out| = out.put(a.text(true).bytes());
    4112 "trunc" (a: Macaddr8) -> Macaddr8 = Macaddr8::word(a & !(u64::MAX >> 24));
    753 "trunc" (a: Macaddr) -> Macaddr = Macaddr::word(a & !(LOW6 >> 24));
}

fn put(v: Net, out: &mut Out<'_>) -> Result<()> {
    v.pack(out.spare(Net::LONGEST)?);
    Ok(())
}

/// The function that casts between two of these types.
pub(super) fn cast(from: TypeKind, to: TypeKind) -> Option<u32> {
    match (from, to) {
        (TypeKind::Inet, TypeKind::Cidr) => Some(1715),
        (TypeKind::Macaddr, TypeKind::Macaddr8) => Some(4123),
        (TypeKind::Macaddr8, TypeKind::Macaddr) => Some(4124),
        _ => None,
    }
}
