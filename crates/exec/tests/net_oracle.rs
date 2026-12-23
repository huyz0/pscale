//! `inet`, `cidr`, `macaddr` and `macaddr8` against recorded answers of
//! Postgres 17: how each reads and prints texts that are ordinary, at an
//! edge or nearly right, casts, and the order of their values.

mod common;

use common::recorded;
use pscale_exec::expr::{BinaryOp, Expr, Func};
use pscale_exec::testgen::Rng;
use pscale_exec::types::{Datum, SqlType, TypeKind};

const KINDS: [TypeKind; 4] = [
    TypeKind::Inet,
    TypeKind::Cidr,
    TypeKind::Macaddr,
    TypeKind::Macaddr8,
];

fn typed(s: &str, kind: TypeKind) -> Expr {
    Expr::lit(Datum::Text(s.into())).cast(SqlType::of(kind))
}

const NETS: &[&str] = &[
    "192.168.1.226/24",
    "192.168.1/24",
    "192.168.1",
    "192.168",
    "192",
    "10",
    "10.0.0.0/8",
    "10.1.2.3/8",
    "128.1",
    "128",
    "224",
    "224.0",
    "224.1/4",
    "240",
    "255.255.255.255",
    "0.0.0.0/0",
    "0/0",
    "0x0a010203",
    "0x0a1/12",
    "0Xffffffff/32",
    "0x0a01020304",
    "0x",
    "0xg",
    "1.2.3.4/33",
    "1.2.3.4/032",
    "1.2.3.4/",
    "1.2.3.4.5",
    "1.2.3.256",
    "1.2.3.",
    "1..3",
    "001.002.003.004",
    "/8",
    "",
    " 1.2.3.4",
    "1.2.3.4 ",
    "::",
    "::/0",
    "::1",
    "::1/128",
    "1::",
    "::ffff:1.2.3.4",
    "::1.2.3.4/120",
    "::ffff:1.2.3.4/128",
    "::4.3.2.1/24",
    "1:2:3:4:5:6:7:8",
    "1:2:3:4:5:6:7::",
    "::2:3:4:5:6:7:8",
    "1:0:0:4:0:0:0:8",
    "1:0:0:4:0:0:7:8",
    "0:0:0:0:0:0:0:1",
    "10:23::f1/64",
    "10:23::8000/113",
    "10:23::ffff",
    "2001:4f8:3:ba:2e0:81ff:fe22:d1f1",
    "2001:4f8:3:ba::/64",
    "2001:4f8:3:ba::/129",
    "2001:4f8:3:ba::/064",
    "2001:4f8:3:ba::/",
    "ABCD:EF01:2345:6789:ABCD:EF01:2345:6789/77",
    "1:2:3:4:5:6:7:8:9",
    "1:2:3",
    "1::2::3",
    "12345::",
    ":1",
    "1:",
    ":::",
    "1:2:3:4:5:6:1.2.3.4",
    "1:2:3:4:5:6:7:1.2.3.4",
    "::1.2.3",
    "::1.2.3.04",
    "::1..3.4",
    "::1.2.3.4.5",
    "::g",
    "fe80::1%eth0",
    "::5",
    "::0.5.0.1",
    "::500/120",
    "::500",
    "::501",
    "::500:0/112",
    "1::5",
    "1::500",
    "1::1",
];

const MACS: &[&str] = &[
    "08:00:2b:01:02:03",
    "08-00-2b-01-02-03",
    "08002b:010203",
    "08002b-010203",
    "0800.2b01.0203",
    "0800-2b01-0203",
    "08002b010203",
    "0800:2b01:0203",
    "08:00:2b:01:02:03:04:05",
    "08-00-2b-01-02-03-04-05",
    "08002b:0102030405",
    "08002b-0102030405",
    "0800.2b01.0203.0405",
    "08002b01:02030405",
    "08002b0102030405",
    "8:0:2b:1:2:3",
    "008:00:2b:01:02:03",
    " 08:00:2b:01:02:03 ",
    "08:00:2b:01:02:03 x",
    "08:00:2b:01:02",
    "08:00:2b:01:02:0",
    "08:00-2b:01:02:03",
    "08:00:2b:01:02:0g",
    "08:00:2b:01:02:03:",
    "08:00:2b:01:02:03:04",
    "08:00:2b:01:02:03:04:05:06",
    "123:4:5:6:7:8",
    "fff:0:0:0:0:0",
    "-8:0:0:0:0:0",
    "+8:0:0:0:0:0",
    "0x8:0:0:0:0:0",
    "ff:ff:ff:ff:ff:ff",
    "FF:FF:FF:FF:FF:FF:FF:FF",
    "00:00:00:00:00:00",
    "80:00:00:00:00:00:00:00",
    "not even close",
    "",
    " ",
    "08002b01020",
    "0800:2b01:0203:0405",
    "0800:2b01:0203:04",
    "\t08002b010203\n",
    // More digits than 64 bits have.
    "ffffffffffffffff:1:2:3:4:5",
    "10000000000000001:1:2:3:4:5",
    "00000000000000001:1:2:3:4:5",
];

/// One of the texts with some of its characters changed, taken out or
/// said twice.
fn changed(rng: &mut Rng, from: &[&str], with: &str) -> String {
    let with: Vec<char> = with.chars().collect();
    let mut s: Vec<char> = rng.pick(&from.iter().collect::<Vec<_>>()).chars().collect();
    for _ in 0..=rng.below(3) {
        let at = rng.below(s.len() as u64 + 1) as usize;
        match rng.below(3) {
            0 => s.insert(at, rng.pick(&with)),
            1 if at < s.len() => s[at] = rng.pick(&with),
            _ if at < s.len() => {
                s.remove(at);
            }
            _ => {}
        }
    }
    s.into_iter().collect()
}

#[test]
fn texts_match_recorded_postgres() {
    let mut rng = Rng::new(1);
    let mut out = Vec::new();
    for (texts, kinds, with) in [
        (NETS, &KINDS[..2], "0129afxX.:/ "),
        (MACS, &KINDS[2..], "0189afG.:- "),
    ] {
        let mut all: Vec<String> = texts.iter().map(ToString::to_string).collect();
        all.extend((0..900).map(|_| changed(&mut rng, texts, with)));
        all.sort();
        all.dedup();
        for s in &all {
            out.extend(kinds.iter().map(|k| typed(s, *k)));
        }
    }
    // Every number of bits, and every run of zeros.
    for bits in 0..=128 {
        let all = "ffff:ffff:ffff:ffff:ffff:ffff:ffff:ffff";
        let net = typed(&format!("{all}/{bits}"), TypeKind::Inet);
        out.push(net.clone().cast(SqlType::of(TypeKind::Cidr)));
        out.push(net);
        let words: Vec<_> = (0..8)
            .map(|i| if bits >> i & 1 == 1 { "a" } else { "0" })
            .collect();
        for tail in ["", "/64", "/9"] {
            out.push(typed(&(words.join(":") + tail), TypeKind::Inet));
        }
    }
    recorded::check("nets", &out);
}

const COMPARE: [BinaryOp; 6] = [
    BinaryOp::Eq,
    BinaryOp::Ne,
    BinaryOp::Lt,
    BinaryOp::Le,
    BinaryOp::Gt,
    BinaryOp::Ge,
];

#[test]
fn casts_and_order_match_recorded_postgres() {
    let nets: &[&str] = &[
        "10.0.0.0/8",
        "10.0.0.0/9",
        "10.0.0.1/8",
        "10.128.0.0/9",
        "10.0.0.0",
        "10.0.0.1",
        "9.255.255.255/8",
        "0.0.0.0/0",
        "255.255.255.255/0",
        "::/0",
        "::1/0",
        "::",
        "::1",
        "ffff::/16",
        "ffff:8000::/16",
        "ffff:8000::/17",
    ];
    let macs: &[&str] = &[
        "00:00:00:00:00:00",
        "00:00:00:00:00:01",
        "7f:ff:ff:ff:ff:ff",
        "80:00:00:00:00:00",
        "ff:ff:ff:ff:ff:ff",
    ];
    let mut out = Vec::new();
    for (kind, values) in [
        (TypeKind::Inet, nets),
        (TypeKind::Macaddr, macs),
        (TypeKind::Macaddr8, macs),
    ] {
        for a in values {
            for b in values {
                for op in COMPARE {
                    out.push(typed(a, kind).binary(op, typed(b, kind)));
                }
            }
        }
    }
    let to = |k: TypeKind| SqlType::of(k);
    for a in nets {
        let v = typed(a, TypeKind::Inet);
        out.push(v.clone().cast(to(TypeKind::Cidr)));
        out.push(v.clone().cast(to(TypeKind::Cidr)).cast(to(TypeKind::Inet)));
        for t in [SqlType::TEXT, SqlType::varchar(9), SqlType::bpchar(24)] {
            out.push(v.clone().cast(t));
            out.push(v.clone().cast(to(TypeKind::Cidr)).cast(t));
        }
    }
    for a in macs
        .iter()
        .chain(&["08:00:2b:ff:fe:01:02:03", "08:00:2b:ff:ff:01:02:03"])
    {
        let v = typed(a, TypeKind::Macaddr8);
        out.push(v.clone().cast(to(TypeKind::Macaddr)));
        out.push(v.clone().cast(SqlType::TEXT));
        if a.len() == 17 {
            let v = typed(a, TypeKind::Macaddr);
            out.push(v.clone().cast(to(TypeKind::Macaddr8)));
            out.push(v.cast(SqlType::varchar(5)));
        }
    }
    recorded::check("nets_order", &out);
}

/// `abbrev` of every address, whose zeros it leaves out by rules of its own.
#[test]
fn short_forms_are_as_recorded() {
    let bits = (0..=128).step_by(8).map(|n| format!("::/{n}"));
    let texts: Vec<String> = NETS.iter().map(|s| s.to_string()).chain(bits).collect();
    let mut cases = Vec::new();
    for s in &texts {
        for (kind, oid) in [(TypeKind::Inet, 598), (TypeKind::Cidr, 599)] {
            let func = Func::by_oid(oid).expect("in the table");
            let args = vec![typed(s, kind)];
            cases.push(Expr::Func { func, args });
        }
    }
    recorded::check("nets_short", &cases);
}
