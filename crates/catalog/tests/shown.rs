//! Every condition and default of `oracle/shown.sql` is written back as Postgres 17's
//! `pg_get_expr` and `pg_get_constraintdef` write it, plain and pretty.

#[allow(dead_code)]
#[path = "../../sql/tests/support/corpus.rs"]
mod corpus;
mod session;

use pscale_exec::scalar::Style;
use pscale_sql::{shown_check, shown_constraint, shown_default};
use pscale_txn::Isolation::ReadCommitted;
use session::common::run;
use session::{Session, fresh};

/// What pscale does not define, or keeps as another expression than Postgres does.
const DIFFERS: &[&str] = &[
    // The text kept would lose its parentheses, so this is refused.
    "check ((g or a > 1) is not null)",
    // Postgres writes all 301 digits, more than a `numeric` has here.
    "check (n > 1.5e300)",
    // One `OR` of three here, and one within another there.
    "check (i8 in (a, b, 1))",
    // As above.
    "float8 default 1e300",
];

#[test]
fn expressions_are_written_back_as_postgres_does() {
    run(async {
        let (_, db) = fresh().await;
        let style = Style::default();
        let mut wrong = Vec::new();
        let mut differs = Vec::new();
        for case in &corpus::load("shown").cases {
            let mut lines = case["sql"].as_str().unwrap().lines();
            let columns = lines.next().unwrap();
            let theirs = case["shown"].as_array().unwrap();
            assert_eq!(lines.clone().count(), theirs.len());
            assert!(theirs.len() > 300);
            for (line, theirs) in lines.zip(theirs) {
                let check = line.starts_with("check");
                let x = if check { "" } else { "x " };
                let mut s = Session::new(&db, ReadCommitted);
                let ours = match s
                    .ddl(&format!("create table shown ({columns}, {x}{line})"))
                    .await
                {
                    Err(e) => Err(format!("{e:?}")),
                    Ok(_) => {
                        let c = s.catalog().await;
                        let t = &c.find("public", "shown").unwrap().def;
                        let mut all = Vec::new();
                        for pretty in [false, true] {
                            if check {
                                all.push(shown_check(t, &t.checks[0], &style, pretty));
                                all.push(shown_constraint(t, &t.checks[0], &style, pretty));
                            } else {
                                let of = t.columns.iter().find(|c| &*c.name == "x").unwrap();
                                all.extend(shown_default(of, &style, pretty).transpose());
                            }
                        }
                        let all: Result<Vec<_>, _> = all.into_iter().collect();
                        all.map_err(|e| format!("{e:?}"))
                    }
                };
                let theirs: Vec<String> = serde_json::from_value(theirs.clone()).unwrap();
                if ours.as_ref() == Ok(&theirs) {
                    continue;
                }
                match DIFFERS.contains(&line) {
                    true => differs.push(line.to_string()),
                    false => wrong.push(format!("{line}\n  ours   {ours:?}\n  theirs {theirs:?}")),
                }
            }
        }
        assert!(
            wrong.is_empty(),
            "{} differ:\n{}",
            wrong.len(),
            wrong.join("\n")
        );
        assert_eq!(differs, DIFFERS);
    });
}
