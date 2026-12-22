//! A default means what it meant to the session that defined it.

mod session;

use pscale_exec::scalar::datetime::{DateOrder, DateStyle};
use pscale_txn::Isolation::ReadCommitted;
use session::common::run;
use session::{Session, fresh};

#[test]
fn a_dates_text_is_read_once() {
    run(async {
        let (_, db) = fresh().await;
        let mut s = Session::new(&db, ReadCommitted);
        // 2024-02-01 12:00:00, in a session that writes the day first.
        s.reads = (
            DateStyle {
                order: DateOrder::Dmy,
                ..DateStyle::default()
            }
            .into(),
            Some(760_104_000_000_000),
        );
        s.ddl(
            "create table u (a date default '01/02/2020', b timestamp default 'now',
             c date default 'today'::date + 1, d text default 'now',
             f timestamp default coalesce(null, case when true then 'yesterday'::timestamp end),
             g date default 'infinity', h timestamp default '0044-03-15 01:02:03.5 BC')",
        )
        .await
        .unwrap();
        let c = s.catalog().await;
        let t = c.find("public", "u").unwrap();
        let of = |n: &str| {
            let c = t.def.columns.iter().find(|c| &*c.name == n).unwrap();
            c.default.clone().unwrap()
        };
        assert_eq!(of("a"), "'2020-02-01'");
        assert_eq!(of("b"), "'2024-02-01 12:00:00'");
        assert_eq!(of("c"), "'2024-02-01'::date + 1");
        assert_eq!(of("d"), "'now'");
        assert!(
            of("f").contains("'2024-01-31 00:00:00'::timestamp"),
            "{}",
            of("f")
        );
        assert_eq!(of("g"), "'infinity'");
        assert_eq!(of("h"), "'0044-03-15 01:02:03.5 BC'");
        // One literal read as two types has two values.
        for e in [
            "'now' between timestamp '2020-01-01' and date '2030-01-01'",
            "'today' in (date '2020-01-01', 'today'::text)",
        ] {
            let mut s = Session::new(&db, ReadCommitted);
            let e = s
                .ddl(&format!("create table v (a bool default ({e}))"))
                .await;
            assert_eq!(session::code(e).0, "0A000");
        }
    });
}
