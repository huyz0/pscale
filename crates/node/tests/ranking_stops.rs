//! How soon a ranked search ends when the statement is not to go on.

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

use pscale_blob::{MemStore, TokioTimer};
use running::directory;
use searching::{ask, config, done, login, start_as, stop, until};

/// Whatever is ranked by (AC-108). To be run by hand in a release build.
#[test]
#[ignore = "a measurement, in a release build"]
#[allow(clippy::print_stdout)]
fn a_ranked_search_ends_soon_when_it_is_to_end() {
    let data = directory("ranking-stops");
    let store = MemStore::new(Arc::new(TokioTimer::new()), 1);
    let mut c = config(&data, Some(&store));
    (c.data_memory, c.cache.memory) = (2 << 30, 2 << 30);
    let running = start_as(c);
    let mut c = login(&running);
    done(&mut c, "create table t (id int primary key, body text)");
    // Each of 128 words is in a fifth of the texts, and each of 31 others in three of eight, once to three times.
    done(&mut c, "create table texts (n int primary key, body text)");
    done(
        &mut c,
        "insert into texts select n, (select string_agg(repeat('c' || c || ' ', 1 + (n * 7 + c * 13) % 3), '') from generate_series(0, 30) c where (n::int8 * (2 * c + 1) * 2654435761 >> 13) % 8 < 3) || string_agg('w' || (n * 31 + k * k * (n % 61 + 1)) % 128, ' ') from generate_series(0, 4999) n, generate_series(1, 30) k group by n",
    );
    for from in (0..1_000_000).step_by(50_000) {
        done(
            &mut c,
            &format!(
                "insert into t select i, texts.body || ' r' || i from generate_series({from}, {from} + 49999) i join texts on n = i % 5000"
            ),
        );
    }
    let mut worst = Duration::ZERO;
    for (with, words) in [
        ("text_config = simple", vec![1, 8, 32, 40, 128]),
        (
            "text_config = simple, k1 = 1.5, b = 0.5",
            vec![1, 8, 32, 40, 128],
        ),
    ] {
        done(
            &mut c,
            &format!("create index i on t using bm25 (body) with ({with})"),
        );
        until(&mut c, "i", "ready");
        let words = words.into_iter().map(|count| ("w", count));
        for (which, count) in words.chain([("c", 1), ("c", 8), ("c", 31)]) {
            let words: Vec<_> = (0..count).map(|n| format!("{which}{n}")).collect();
            let sql = format!(
                "select id from t order by body <@> '{}' limit 10",
                words.join(" ")
            );
            let begun = Instant::now();
            assert_eq!(ask(&mut c, &sql).unwrap().len(), 10);
            println!("{count} words {which}, {with}: {:?}", begun.elapsed());
            for after in [1_u64, 5, 20, 60] {
                done(&mut c, &format!("set statement_timeout = {after}"));
                let begun = Instant::now();
                let answer = ask(&mut c, &sql);
                let took = begun.elapsed().saturating_sub(Duration::from_millis(after));
                done(&mut c, "set statement_timeout = 0");
                if let Err(e) = answer {
                    assert!(e.contains("57014"), "{e}");
                    println!("{count} words {which}, {with}, after {after} ms: {took:?}");
                    worst = worst.max(took);
                }
            }
        }
        done(&mut c, "drop index i");
    }
    drop(c);
    stop(running);
    std::fs::remove_dir_all(&data).unwrap();
    assert!(worst < Duration::from_millis(100), "{worst:?}");
}
