use pscale_sql::utility::{Utility, utility};

use super::*;

fn bound(modulus: u32, remainder: u32) -> Bound {
    let sql = format!(
        "create table c partition of p for values with (modulus {modulus}, remainder {remainder})"
    );
    let raw = pscale_sql::parse::parse(&sql, true).unwrap();
    match utility(&raw[0], &sql).unwrap() {
        Some(Utility::CreateTable(c)) => c.partition_of().unwrap().unwrap().1,
        other => panic!("{other:?}"),
    }
}

/// The error and its detail of a partition of this share beside those of the others, or nothing.
fn new(share: (u32, u32), others: &[(u32, u32)]) -> Option<(String, Option<String>)> {
    let of = |(modulus, remainder)| Share { modulus, remainder };
    let mut parts: Vec<_> = { others.iter() }
        .map(|s| (of(*s), format!("p{}_{}", s.0, s.1)))
        .collect();
    parts.sort();
    match fits(of(share), "c", &bound(share.0, share.1), &parts) {
        Ok(()) => None,
        Err(Error::Sql(e)) => {
            assert_eq!(e.position.is_some(), e.detail.is_none());
            Some((e.message, e.detail))
        }
        Err(e) => panic!("{e:?}"),
    }
}

#[test]
fn a_share_has_to_fit_among_the_others() {
    let others = [(2, 0), (4, 1), (16, 3)];
    assert_eq!(new((1, 0), &[]), None);
    for free in [(4, 3), (8, 7), (16, 7), (16, 15), (32, 7)] {
        let met = others
            .iter()
            .any(|(m, r)| free.1 % m.min(&free.0) == r % m.min(&free.0));
        assert_eq!(new(free, &others).is_some(), met, "{free:?}");
    }
    let overlap = |with: &str| {
        let e = format!("partition \"c\" would overlap partition \"{with}\"");
        Some((e, None))
    };
    assert_eq!(new((2, 0), &others), overlap("p2_0"));
    assert_eq!(new((1, 0), &others), overlap("p2_0"));
    assert_eq!(new((2, 1), &others), overlap("p4_1"));
    assert_eq!(new((4, 3), &others), overlap("p16_3"));
    assert_eq!(new((32, 19), &others), overlap("p16_3"));
    assert_eq!(new((32, 18), &others), overlap("p2_0"));
}

#[test]
fn moduli_are_factors_of_each_other() {
    let told = |share, others: &[(u32, u32)]| new(share, others).and_then(|(_, detail)| detail);
    let over = |n, m, of: &str| {
        let what = format!("The new modulus {n} is not divisible by {m}, the modulus of");
        Some(format!("{what} existing partition \"{of}\"."))
    };
    let under = |n, m, of: &str| {
        let what = format!("The new modulus {n} is not a factor of {m}, the modulus of");
        Some(format!("{what} existing partition \"{of}\"."))
    };
    let others = [(2, 0), (8, 1)];
    assert_eq!(told((3, 1), &others), over(3, 2, "p2_0"));
    assert_eq!(told((12, 1), &others), over(12, 8, "p8_1"));
    assert_eq!(told((6, 1), &others), under(6, 8, "p8_1"));
    assert_eq!(told((3, 1), &[(4, 0)]), under(3, 4, "p4_0"));
}

#[test]
fn a_row_of_the_catalog_that_nobody_wrote_is_told_of() {
    let row = |modulus, remainder, pairs: &str| {
        let ids = [7, 8, modulus, remainder].map(Datum::Int8);
        let row = ids.into_iter().chain([text(pairs)]).collect();
        Part::read(row).map(|(id, p)| (id, p.parent, p.share.modulus, p.indexes))
    };
    assert_eq!(
        row(4, 3, "1 2,3 4").unwrap(),
        (7, 8, 4, vec![(1, 2), (3, 4)])
    );
    assert_eq!(row(1, 0, "").unwrap().3, []);
    for bad in [
        (4, 4, ""),
        (0, 0, ""),
        (-1, 0, ""),
        (2, 1, "1"),
        (2, 1, "a 2"),
    ] {
        assert!(row(bad.0, bad.1, bad.2).is_err(), "{bad:?}");
    }
}
