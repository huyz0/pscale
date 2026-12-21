//! Postgres's own `libpq_pipeline` protocol traces, replayed through
//! `Connection` over the pipeline test engine on every `cargo test`
//! (AC-22). Each trace's frontend lines are encoded back into messages
//! (their lengths checked against the trace's), and the backend messages
//! the wire answers with are rendered as libpq's `fe-trace.c` renders them
//! in regress mode, then compared with the trace's backend lines.
//! `scripts/pg-tests.sh` runs the real `libpq_pipeline` program; this runs
//! its traces without a C build.

use std::fs;
use std::path::Path;

use std::time::Duration;

use pscale_wire::testkit::{
    CountingRandom, PipelineService, logged_in, logged_in_as, messages, now,
};
use pscale_wire::{CancelFlag, Connection, Flow};

/// The traces Postgres 17.12 ships (the same as 17.9's), copied into `tests/pg/libpq_pipeline`.
const TRACES: [&str; 9] = [
    "disallowed_in_pipeline",
    "multi_pipelines",
    "nosync",
    "pipeline_abort",
    "pipeline_idle",
    "prepared",
    "simple_pipeline",
    "singlerow",
    "transaction",
];

#[path = "support/fe_trace.rs"]
mod fe_trace;
use fe_trace::{encode, render, strip};

/// Replays one trace and returns the backend lines the wire produced and
/// the ones the trace holds.
fn replay(trace: &str) -> (Vec<String>, Vec<String>) {
    let svc = PipelineService::default();
    let mut rng = CountingRandom(0);
    let mut conn = logged_in(&svc, &mut rng, "postgres", "secret");
    let (mut got, mut want) = (Vec::new(), Vec::new());
    let mut pending = Vec::new();
    let mut closed = false;
    let mut send = |pending: &mut Vec<u8>, got: &mut Vec<String>| {
        if pending.is_empty() {
            return;
        }
        conn.feed(pending);
        pending.clear();
        let mut out = Vec::new();
        let flow = now(conn.process(&svc, &mut rng, &mut out)).expect("a Vec never fails");
        got.extend(messages(&out).iter().map(|&(t, b)| strip(&render(t, b))));
        closed |= flow == Flow::Close;
    };
    for line in trace.lines() {
        match line.as_bytes().first() {
            Some(b'F') => pending.extend(encode(line)),
            Some(b'B') => {
                send(&mut pending, &mut got);
                want.push(strip(line));
            }
            _ => panic!("not a trace line: {line:?}"),
        }
    }
    send(&mut pending, &mut got);
    assert!(closed, "every trace ends with Terminate");
    (got, want)
}

#[test]
fn postgres_libpq_pipeline_traces_replay_equal() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/pg/libpq_pipeline");
    for name in TRACES {
        let trace = fs::read_to_string(dir.join(format!("{name}.trace"))).expect("the trace");
        let (got, want) = replay(&trace);
        assert_eq!(got, want, "{name}: backend messages differ from Postgres's");
    }
}

#[test]
fn the_renderer_and_encoder_follow_fe_trace() {
    // A value with a byte libpq prints in hex, and a NULL.
    let mut body = 2i16.to_be_bytes().to_vec();
    body.extend(2i32.to_be_bytes());
    body.extend(b"a\n");
    body.extend((-1i32).to_be_bytes());
    assert_eq!(render(b'D', &body), "B\t16\tDataRow\t 2 2 'a\\x0a' -1");
    let m = encode("F\t22\tBind\t \"\" \"\" 0 2 2 'a\\x0a' -1 0");
    assert_eq!(&m[m.len() - 12..], b"\0\0\0\x02a\n\xff\xff\xff\xff\0\0");
}

/// Sends frontend trace lines to `conn` and returns the backend lines.
fn exchange(
    conn: &mut Connection<PipelineService>,
    svc: &PipelineService,
    lines: &[&str],
) -> Vec<String> {
    for line in lines {
        conn.feed(&encode(line));
    }
    let mut out = Vec::new();
    now(conn.process(svc, &mut CountingRandom(0), &mut out)).expect("a Vec never fails");
    messages(&out)
        .iter()
        .map(|&(t, b)| strip(&render(t, b)))
        .collect()
}

#[test]
fn a_fetch_described_after_its_cursor_closed_is_34000() {
    // Postgres 17.9 crashes its backend here: `exec_describe_statement_message`
    // revalidates the statement, which drops its result description, then
    // sends the description it no longer has. 17.12 raises 34000 after the
    // parameters, as recorded from a 17.12 build (`libpq_pipeline`'s
    // describe_fetch, run by `scripts/pg-tests.sh`, checks the error).
    let svc = PipelineService::default();
    let mut conn = logged_in(&svc, &mut CountingRandom(0), "postgres", "secret");
    let got = exchange(
        &mut conn,
        &svc,
        &[
            "F\t?\tQuery\t \"BEGIN\"",
            "F\t?\tQuery\t \"DECLARE c CURSOR FOR SELECT 1\"",
            "F\t?\tParse\t \"f\" \"FETCH 1 FROM c\" 0",
            "F\t?\tDescribe\t S \"f\"",
            "F\t?\tSync",
            "F\t?\tQuery\t \"CLOSE c\"",
            "F\t?\tDescribe\t S \"f\"",
            "F\t?\tSync",
        ],
    );
    let want = [
        "B\t10\tCommandComplete\t \"BEGIN\"",
        "B\t5\tReadyForQuery\t T",
        "B\t19\tCommandComplete\t \"DECLARE CURSOR\"",
        "B\t5\tReadyForQuery\t T",
        "B\t4\tParseComplete",
        "B\t6\tParameterDescription\t 0",
        "B\t33\tRowDescription\t 1 \"?column?\" NNNN 0 NNNN 4 -1 0",
        "B\t5\tReadyForQuery\t T",
        "B\t17\tCommandComplete\t \"CLOSE CURSOR\"",
        "B\t5\tReadyForQuery\t T",
        "B\t6\tParameterDescription\t 0",
        "B\tNN\tErrorResponse\t S \"ERROR\" V \"ERROR\" C \"34000\" M \"cursor \"c\" does not exist\" \\x00",
        "B\t5\tReadyForQuery\t E",
    ];
    assert_eq!(got, want);
}

/// `libpq_pipeline`'s `cancel` test, in process: a second session sees the
/// first one waiting in `pg_sleep`, then a cancel ends the sleep with 57014.
#[test]
fn a_cancel_ends_pg_sleep_and_pg_stat_activity_shows_the_wait() {
    let svc = PipelineService::default();
    let cancel = CancelFlag::new();
    let mut rng = CountingRandom(0);
    let mut sleeper = logged_in_as(&svc, &mut rng, ("postgres", "secret"), 1, cancel.clone());
    let mut watcher = logged_in_as(&svc, &mut rng, ("postgres", "secret"), 2, CancelFlag::new());
    let count = |watcher: &mut Connection<PipelineService>, column: &str, value: &str| {
        let sql = format!("SELECT count(*) FROM pg_stat_activity WHERE pid = $1 AND {column} = $2");
        let lines = exchange(
            watcher,
            &svc,
            &[
                &format!("F\t?\tParse\t \"\" \"{sql}\" 0"),
                &format!(
                    "F\t?\tBind\t \"\" \"\" 0 2 1 '1' {} '{value}' 0",
                    value.len()
                ),
                "F\t?\tExecute\t \"\" 0",
                "F\t?\tSync",
            ],
        );
        lines
            .into_iter()
            .find(|l| l.contains("DataRow"))
            .expect("a row")
    };
    assert_eq!(
        count(&mut watcher, "state", "idle"),
        "B\t11\tDataRow\t 1 1 '1'"
    );
    for line in [
        "F\t?\tParse\t \"\" \"SELECT pg_sleep($1)\" 0",
        "F\t?\tBind\t \"\" \"\" 0 1 2 '10' 0",
        "F\t?\tExecute\t \"\" 0",
        "F\t?\tSync",
    ] {
        sleeper.feed(&encode(line));
    }
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .expect("a runtime");
    let (mut out, mut rng) = (Vec::new(), CountingRandom(1));
    let seen = rt.block_on(async {
        let run = sleeper.process(&svc, &mut rng, &mut out);
        let watch = async {
            tokio::time::sleep(Duration::from_millis(50)).await;
            let seen = (
                count(&mut watcher, "wait_event", "PgSleep"),
                count(&mut watcher, "state", "active"),
            );
            cancel.cancel();
            seen
        };
        let (flow, seen) = tokio::join!(run, watch);
        assert_eq!(flow.expect("a Vec never fails"), Flow::Continue);
        seen
    });
    assert_eq!(seen.0, "B\t11\tDataRow\t 1 1 '1'");
    assert_eq!(seen.1, "B\t11\tDataRow\t 1 1 '1'");
    let got: Vec<String> = messages(&out)
        .iter()
        .map(|&(t, b)| strip(&render(t, b)))
        .collect();
    assert_eq!(
        got,
        [
            "B\t4\tParseComplete",
            "B\t4\tBindComplete",
            "B\tNN\tErrorResponse\t S \"ERROR\" V \"ERROR\" C \"57014\" M \"canceling statement due to user request\" \\x00",
            "B\t5\tReadyForQuery\t I",
        ]
    );
    // The session is idle again, and gone from the view once closed.
    assert_eq!(
        count(&mut watcher, "state", "idle"),
        "B\t11\tDataRow\t 1 1 '1'"
    );
    drop(sleeper);
    assert_eq!(
        count(&mut watcher, "state", "idle"),
        "B\t11\tDataRow\t 1 1 '0'"
    );
}
