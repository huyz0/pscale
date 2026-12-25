//! Rows that go while a search that found them is on: the search reads none of them if it can do without.

#[path = "../../gateway/tests/support/client.rs"]
mod client;
#[path = "support/running.rs"]
#[allow(dead_code)]
mod running;
#[path = "support/searching.rs"]
#[allow(dead_code)]
mod searching;

use std::sync::Arc;

use pscale_blob::{MemStore, TokioTimer};
use running::directory;
use searching::{ask, done, login, start, stop, until};

/// AC-107: two transactions look for the same rows, and each takes another one of them away.
#[test]
fn who_takes_a_row_away_meets_the_search_that_found_it() {
    let data = directory("matching-gone");
    let store = MemStore::new(Arc::new(TokioTimer::new()), 1);
    let running = start(&data, Some(&store));
    let c = &mut login(&running);
    done(c, "create table t (id int primary key, v tsvector)");
    let rows = "insert into t select i, ('all ' || case when i < 9 then 'cat' else 'dog' end)::tsvector from generate_series(0, 1999) i";
    done(c, rows);
    done(c, "create index i on t using gin (v)");
    until(c, "i", "ready");
    let sought = "from t where v @@ 'cat'";
    let explain = "explain (analyze, costs off, timing off, summary off) select count(*)";
    let ran = ask(c, &format!("{explain} {sought}")).unwrap().join("\n");
    assert!(ran.contains("Index Only Scan using i"), "{ran}");
    for (level, both) in [("serializable", false), ("repeatable read", true)] {
        for what in ["count(*)", "id", "1"] {
            for take in [
                "delete from t where id =",
                "update t set v = 'dog' where id =",
            ] {
                let mut two = [login(&running), login(&running)];
                for c in &mut two {
                    done(c, &format!("begin isolation level {level}"));
                    ask(c, &format!("select {what} {sought}")).unwrap();
                }
                let mut ended = Vec::new();
                for (c, id) in two.iter_mut().zip([1, 2]) {
                    let answer = ask(c, &format!("{take} {id}"));
                    ended.push(answer.and_then(|_| ask(c, "commit")));
                }
                let case = format!("{level} {what} {take}: {ended:?}");
                assert_eq!(ended.iter().all(Result::is_ok), both, "{case}");
                assert!(ended.iter().any(Result::is_ok), "{case}");
                let failed: Vec<_> = ended.into_iter().filter_map(Result::err).collect();
                assert!(failed.iter().all(|e| e.contains("40001")), "{case}");
                drop(two);
                done(c, "delete from t where id < 9");
                done(c, &rows.replace("1999", "8"));
            }
        }
    }
    stop(running);
    std::fs::remove_dir_all(&data).unwrap();
}
