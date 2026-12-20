//! The repository's profiles parse, and say what they are.

mod common;

use pscale_sim::{S3Class, S3Op};

#[test]
fn repository_profiles_parse_and_are_provisional() {
    for name in ["aws-ap-northeast-1", "aws-ap-northeast-3"] {
        let p = common::profile(name);
        assert_eq!(p.name(), name);
        assert_eq!(p.status(), "provisional", "{name} claims to be measured");
        assert_eq!(p.azs().len(), 3);
    }
}

#[test]
fn profile_orders_the_substrate_as_substrate_md_does() {
    // The orderings the design argument rests on: in-AZ hops are far cheaper
    // than cross-AZ ones, an fsync is cheaper than a cross-AZ hop at the
    // median, and S3 Express is an order of magnitude faster than Standard.
    let p = common::tokyo();
    let q50 = |d: &pscale_sim::Distribution| d.quantile_micros(0.5);
    assert!(q50(p.net(0, 0)) * 10.0 < q50(p.net(0, 1)));
    assert!(q50(p.fsync()) < q50(p.net(0, 1)));
    assert!(q50(p.s3(S3Class::Express, S3Op::Put)) * 5.0 < q50(p.s3(S3Class::Standard, S3Op::Put)));
    assert!(q50(p.s3(S3Class::Express, S3Op::Get)) < q50(p.s3(S3Class::Standard, S3Op::Get)));
}
