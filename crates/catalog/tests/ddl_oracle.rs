//! Every definition of `oracle/ddl.sql` answers as Postgres 17 does: its code, message, detail,
//! hint and position, or none.

#[allow(dead_code)]
#[path = "../../sql/tests/support/corpus.rs"]
mod corpus;
mod session;

use pscale_catalog::Error;
use pscale_txn::Isolation::ReadCommitted;
use session::common::run;
use session::{Session, fresh};

#[test]
fn definitions_answer_as_postgres_does() {
    run(async {
        let text = std::fs::read_to_string(corpus::oracle_dir().join("ddl.sql")).unwrap();
        let setup = corpus::sections(&text).remove(0).body;
        let cases = corpus::load("ddl").cases;
        assert!(cases.len() > 80);
        let (_, db) = fresh().await;
        let lines: Vec<&str> = setup.lines().collect();
        session::define(&db, &lines).await;
        let mut wrong = Vec::new();
        for case in &cases {
            let sql = case["sql"].as_str().unwrap();
            let ours = match Session::new(&db, ReadCommitted).ddl(sql).await {
                Ok(_) => None,
                Err(Error::Sql(e)) => Some(e),
                Err(e) => panic!("{sql}: {e:?}"),
            };
            let theirs = case.get("error").map(|e| {
                let text = |f: &str| e.get(f).and_then(|v| v.as_str()).map(str::to_string);
                pscale_sql::SqlError {
                    code: pscale_sql::SqlState(
                        text("code").unwrap().as_bytes().try_into().unwrap(),
                    ),
                    message: text("message").unwrap(),
                    position: e["position"].as_u64().map(|p| p as u32),
                    detail: text("detail"),
                    hint: text("hint"),
                    context: None,
                }
            });
            if ours != theirs {
                wrong.push(format!(
                    "{:.90}\n  ours   {ours:?}\n  theirs {theirs:?}",
                    sql
                ));
            }
        }
        assert!(
            wrong.is_empty(),
            "{} differ:\n{}",
            wrong.len(),
            wrong.join("\n")
        );
    });
}
