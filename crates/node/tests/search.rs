//! Search indexes on a running node: built after the commit that defines them, there in the next
//! process too, dropped with their tables, and free while nobody uses their database.

#[path = "../../gateway/tests/support/client.rs"]
mod client;
#[path = "support/running.rs"]
#[allow(dead_code)]
mod running;
#[path = "support/searching.rs"]
#[allow(dead_code)]
mod searching;

use std::sync::Arc;
use std::time::{Duration, Instant};

use pscale_blob::{MemStore, Op, TokioTimer};
use running::directory;
use searching::{done, login, start, status, stop, until};

/// The sizes of the five indexes of `t`, and what is summed of them.
fn sizes_are_those_of_the_files(c: &mut client::Client) {
    let mut size = |of: &str| -> i64 {
        let row = c.query(&format!("select {of}"));
        let row = row.iter().find_map(|l| l.strip_prefix("row "));
        row.and_then(|r| r.parse().ok()).expect("a number")
    };
    let words = size("pg_relation_size('words')");
    // 500 words of up to four bytes, and in which rows and where each is.
    assert!((500 * 8..500 * 80).contains(&words), "{words}");
    let each = ["l2", "ip", "cos"].map(|i| size(&format!("pg_relation_size('{i}')")));
    // 501 vectors of twelve bytes.
    assert!(each.iter().all(|n| *n > 501 * 12), "{each:?}");
    let keys = size("pg_relation_size('t_n_key')");
    let all = size("pg_indexes_size('t')");
    let sum = words + each.iter().sum::<i64>() + keys;
    assert!((all - sum).abs() <= sum / 5, "{all}, not {sum}");
    let total = size("pg_total_relation_size('t')");
    let rows = size("pg_table_size('t')");
    assert!((total - all - rows).abs() <= total / 5, "{total}");
    assert!(size("pg_database_size(current_database())") >= total * 4 / 5);
}

#[test]
fn indexes_are_built_after_the_commit_and_go_with_their_tables() {
    let data = directory("search");
    let store = MemStore::new(Arc::new(TokioTimer::new()), 1);
    let running = start(&data, Some(&store));
    let mut c = login(&running);
    done(
        &mut c,
        "create table t (id int primary key, word text, v vector(3), n int unique)",
    );
    let rows: Vec<_> = (0..500)
        .map(|i| format!("({i}, 'w{i}', '[{i}, 1, 0]', {i})"))
        .collect();
    done(&mut c, &format!("insert into t values {}", rows.join(", ")));
    done(
        &mut c,
        "insert into t values (900, null, null, null), (901, null, '[0,0,0]', null)",
    );
    for (name, class) in [
        ("l2", "vector_l2_ops"),
        ("ip", "vector_ip_ops"),
        ("cos", "vector_cosine_ops"),
    ] {
        done(
            &mut c,
            &format!("create index {name} on t using hnsw (v {class})"),
        );
        until(&mut c, name, "ready");
    }
    // Of a text with too many words for a vector, no scan could say more than its error.
    done(
        &mut c,
        "insert into t select 902, string_agg('w' || i, ' ') from generate_series(1, 120000) i",
    );
    done(
        &mut c,
        "create index words on t using gin (to_tsvector('english', word))",
    );
    until(&mut c, "words", "ready");
    done(&mut c, "insert into t values (903, 'cats')");
    assert_eq!(status(&mut c, "words"), "ready");
    sizes_are_those_of_the_files(&mut c);
    // Several in one transaction, and one that is undone.
    done(
        &mut c,
        "begin; create table u (v vector(2)); create index a on u using ivfflat (v vector_l2_ops); drop index l2; commit",
    );
    until(&mut c, "a", "ready");
    done(
        &mut c,
        "begin; create index b on u using ivfflat (v vector_l2_ops); drop index a; rollback",
    );
    assert_eq!(status(&mut c, "a"), "ready");
    for gone in ["b", "l2", "none.a"] {
        assert!(
            status(&mut c, gone).contains("42P01"),
            "{}",
            status(&mut c, gone)
        );
    }
    assert_eq!(status(&mut c, "public.a"), "ready");
    assert_eq!(status(&mut c, "t_pkey"), "ready");
    assert_eq!(status(&mut c, "t_n_key"), "ready");
    assert!(status(&mut c, "t").contains("42809"));
    done(&mut c, "drop table u");
    assert!(status(&mut c, "a").contains("42P01"));
    drop(c);
    stop(running);

    let running = start(&data, Some(&store));
    let mut c = login(&running);
    until(&mut c, "ip", "ready");
    until(&mut c, "cos", "ready");
    until(&mut c, "words", "ready");
    assert!(status(&mut c, "l2").contains("42P01"));
    // Nobody asks for anything: the store hears of nothing.
    let served = || [Op::Get, Op::Put, Op::Delete, Op::List].map(|op| store.served(op));
    let begun = Instant::now();
    let mut last = (served(), Instant::now());
    while last.1.elapsed() < Duration::from_secs(4) {
        std::thread::sleep(Duration::from_millis(50));
        if served() != last.0 {
            last = (served(), Instant::now());
        }
        assert!(begun.elapsed() < Duration::from_secs(30), "{:?}", last.0);
    }
    drop(c);
    stop(running);
    assert_eq!(store.served(Op::List), 0);
    std::fs::remove_dir_all(&data).unwrap();
}

/// Without an object store there is nowhere to keep one: it is defined, and says so.
#[test]
fn a_node_without_files_has_no_search_indexes() {
    let data = directory("search-memory");
    let running = start(&data, None);
    let mut c = login(&running);
    done(
        &mut c,
        "create table t (v vector(2)); create index i on t using ivfflat (v)",
    );
    assert_eq!(status(&mut c, "i"), "unavailable");
    drop(c);
    stop(running);
    std::fs::remove_dir_all(&data).unwrap();
}
