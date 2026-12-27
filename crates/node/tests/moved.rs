//! Search indexes that are filled anew after a `TRUNCATE`, in databases that run each other's plans.

#[path = "../../gateway/tests/support/client.rs"]
mod client;
#[path = "support/running.rs"]
#[allow(dead_code)]
mod running;
#[path = "support/searching.rs"]
#[allow(dead_code)]
mod searching;

use std::sync::Arc;

use client::Client;
use pscale_blob::{MemStore, TokioTimer};
use running::directory;
use searching::{ask, done, start, until};

const INDEXES: [&str; 3] = ["near", "words", "rank"];

/// Rows of which `d` tells whose they are.
fn fill(c: &mut Client, d: &str) {
    let sql = format!(
        "insert into t select i, '{d}' || i, ('[' || i || ',1]')::vector, w::tsvector, w from generate_series(1, 1200) i, lateral (select 'all ' || case when i % 100 = 7 then 'cat' else 'dog' end || repeat(' {d}', i % 100) w) k"
    );
    done(c, &sql);
    INDEXES.iter().for_each(|i| until(c, i, "ready"));
}

/// AC-814: each search index is found by the plan that another database made, before and after its entries were written
/// anew, and has the database's own rows.
#[test]
fn each_finds_its_own_rows_with_the_plans_of_others() {
    let data = directory("moved");
    let store = MemStore::new(Arc::new(TokioTimer::new()), 1);
    let running = start(&data, Some(&store));
    let address = running.0.address().to_string();
    let login = |d: &str| Client::login(&address, &[("database", d)]).unwrap();
    let c = &mut login("postgres");
    let names = ["x", "y", "z"];
    let mut all = Vec::new();
    for (n, d) in names.into_iter().enumerate() {
        done(c, &format!("create database {d}"));
        let mut c = login(d);
        done(
            &mut c,
            "create table t (id int primary key, d text, v vector(2), g tsvector, w text);
             create index near on t using hnsw (v vector_l2_ops);
             create index words on t using gin (g);
             create index rank on t using bm25 (w) with (text_config = 'english')",
        );
        fill(&mut c, d);
        // Their numbers are not the same.
        for _ in 0..n {
            done(&mut c, "truncate t");
            fill(&mut c, d);
        }
        all.push(c);
    }
    let asked = [
        ("near", "select id, d from t order by v <-> '[7,1]' limit 1"),
        ("words", "select min(id), min(d) from t where g @@ 'cat'"),
        ("rank", "select id, d from t order by w <@> 'cat' limit 1"),
    ];
    for round in 0..3 {
        for (c, d) in all.iter_mut().zip(names) {
            for (index, sql) in asked {
                let ran = ask(c, &format!("explain {sql}")).unwrap().join("\n");
                assert!(
                    ran.contains(&format!("using {index}")) || ran.contains(&format!("on {index}")),
                    "{ran}"
                );
                let found = ask(c, sql).unwrap().join(" ");
                let own = found.starts_with("7 | ") && found.contains(d);
                assert!(own, "{round} {d} {index}: {found}");
            }
        }
        for c in &mut all {
            let size = |c: &mut Client, of: &str| ask(c, of).unwrap()[0].parse::<u64>().unwrap();
            let each = INDEXES.map(|i| size(c, &format!("select pg_relation_size('{i}')")));
            let all = size(c, "select pg_indexes_size('t')");
            assert!(each.iter().all(|n| *n > 0), "{round} {each:?}");
            assert!(all >= each.iter().sum(), "{round} {all} {each:?}");
        }
        for (c, d) in all.iter_mut().zip(names) {
            done(c, "truncate t");
            assert_eq!(ask(c, asked[0].1).unwrap(), Vec::<String>::new());
            fill(c, d);
        }
    }
}
