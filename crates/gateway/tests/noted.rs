//! What a database learned of its indexes outlives its closing and the process that led it.

#[path = "../../store/tests/common/mod.rs"]
mod common;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Duration;

use pscale_crypto::{SecureRandom, SeededRandom};
use pscale_gateway::{Gateway, Settings};
use pscale_sim::{Clock, Entropy, SimTime};
use pscale_wire::startup::Startup;
use pscale_wire::testkit::{CountingRandom, message, messages};
use pscale_wire::{CancelFlag, Config, Connection};

/// Noon of a day so many days after 2024-02-01.
#[derive(Clone, Default)]
struct Days(Arc<AtomicU64>);

impl Clock for Days {
    fn now(&self) -> SimTime {
        let day = 86_400_000_000_000 * self.0.load(Relaxed);
        SimTime::from_nanos(1_706_788_800_000_000_000 + day)
    }
}

fn random() -> Box<dyn SecureRandom + Send> {
    Box::new(SeededRandom::new(Entropy::new(1)))
}

struct Node {
    g: Gateway,
    swept: u64,
}

impl Node {
    /// One that goes on from what is on `disk`.
    async fn start(disk: &common::Disk, clock: &Days) -> Node {
        let store = common::open(disk);
        let users = BTreeMap::new();
        let g = Gateway::new(
            store,
            clock.clone(),
            users,
            [7; 32],
            random,
            Settings::default(),
        );
        g.databases().ensure_here("d").await.unwrap();
        Node { g, swept: 0 }
    }

    /// What each of `all` answers in a session of its own; rows end with `;`, and columns with `|`.
    async fn ask(&self, all: &[&str]) -> Vec<String> {
        let startup = Startup {
            user: "ann".into(),
            database: "d".into(),
            ..Startup::default()
        };
        let config = Config {
            max_message_bytes: 1 << 20,
            pid: 1,
            key: 1,
        };
        let c = Connection::<Gateway>::new(config, CancelFlag::new());
        let mut c = c.movable().authenticated(startup);
        c.begin(&self.g, None).await.unwrap();
        c.greet(&mut Vec::new()).await.unwrap();
        let mut answers = Vec::new();
        for sql in all {
            let mut out = Vec::new();
            c.feed(&message(b'Q', format!("{sql}\0").as_bytes()));
            c.process(&self.g, &mut CountingRandom(0), &mut out)
                .await
                .unwrap();
            answers.push(answer(sql, &out));
        }
        answers
    }

    async fn one(&self, sql: &str) -> String {
        self.ask(&[sql]).await.remove(0)
    }

    /// Closes the database: how many were.
    async fn close(&mut self) -> usize {
        self.swept += 1_000;
        let sweep = async |s| self.g.close_idle(Duration::from_secs(s)).await;
        sweep(self.swept).await + sweep(self.swept + 500).await
    }
}

fn answer(sql: &str, out: &[u8]) -> String {
    let mut all = String::new();
    for (tag, body) in messages(out) {
        assert_ne!(tag, b'E', "{sql}: {}", String::from_utf8_lossy(body));
        if tag != b'D' {
            continue;
        }
        let mut rest = &body[2..];
        while let Some((len, more)) = rest.split_first_chunk::<4>() {
            let len = usize::try_from(i32::from_be_bytes(*len)).unwrap_or(0);
            all += &String::from_utf8_lossy(&more[..len]);
            all.push('|');
            rest = &more[len..];
        }
        all.push(';');
    }
    all
}

const TABLE: &str = "create table t (id int primary key, a int, b int);
    insert into t select i, i % 5000, i % 5000 from generate_series(1, 20000) i";
const LISTED: &str = "select definition, scans, rows_read, rows_found, entries_written \
                      from pscale.index_suggestions";
const FEW: &str = "select count(*) from t where a = 7";

/// AC-631: a scan of 20,000 rows saves 0.9 ms, an index costs 136, and a tenth of what the smallest
/// does is kept.
#[test]
fn what_was_counted_outlives_closing_and_another_leader() {
    common::run(async {
        let (disk, clock) = (common::Disk::default(), Days::default());
        let mut n = Node::start(&disk, &clock).await;
        n.ask(&[TABLE]).await;
        assert_eq!(n.g.keep_advice().await, 0, "it has no index and lacks none");
        n.ask(&[FEW; 10]).await;
        assert_eq!(n.g.keep_advice().await, 0, "too little to be kept");
        n.ask(&[FEW; 40]).await;
        assert_eq!((n.g.keep_advice().await, n.g.keep_advice().await), (1, 0));
        n.ask(&[FEW; 40]).await;
        assert_eq!(n.g.keep_advice().await, 0, "not twice as much yet");
        assert_eq!(n.close().await, 1);
        // The last forty are lost, and no more.
        n.ask(&[FEW; 60]).await;
        assert_eq!(n.g.keep_advice().await, 1);
        assert_eq!(n.one(LISTED).await, "");
        drop(n);
        let mut n = Node::start(&disk, &clock).await;
        n.ask(&[FEW; 70]).await;
        let index = "CREATE INDEX ON public.t (a)|180|3600000|720|0|;";
        assert_eq!(n.one(LISTED).await, index);
        // Writes cost what it had saved: the note goes.
        n.ask(&["insert into t select i, i from generate_series(20001, 200000) i"])
            .await;
        assert_eq!(n.g.keep_advice().await, 1);
        assert_eq!(n.close().await, 1);
        n.ask(&[FEW]).await;
        assert_eq!(n.g.keep_advice().await, 0);
        assert_eq!(n.one(LISTED).await, "");
    });
}

/// A database that nobody uses writes nothing, however long it stays open.
#[test]
fn an_unused_database_writes_nothing() {
    common::run(async {
        let (disk, clock) = (common::Disk::default(), Days::default());
        let n = Node::start(&disk, &clock).await;
        n.ask(&[TABLE, "create index i on t (a)", FEW]).await;
        assert_eq!(n.g.keep_advice().await, 1);
        for day in 1..5 {
            clock.0.store(day, Relaxed);
            assert_eq!(n.g.keep_advice().await, 0);
        }
        n.ask(&["select 1"]).await;
        assert_eq!((n.g.keep_advice().await, n.g.keep_advice().await), (1, 0));
        n.ask(&["select 1", FEW]).await;
        assert_eq!(n.g.keep_advice().await, 0, "once a day");
    });
}

const UNREAD: &str =
    "select indexname, days_unused, definition from pscale.unused_indexes order by 1";

/// AC-632.
#[test]
fn an_index_that_nothing_reads_is_listed() {
    common::run(async {
        let (disk, clock) = (common::Disk::default(), Days::default());
        let mut n = Node::start(&disk, &clock).await;
        let more = "create index \"Not\" on t (b);
            create index is_read on t (a);
            create unique index is_unique on t (id, b);
            create table u (id int primary key, t int references t, x int unique);
            create index checks on u (t);
            create index not_either on u (x, t);
            create table p (id int primary key, a int) partition by hash (id);
            create table p0 partition of p for values with (modulus 1, remainder 0);
            create index whole on p (a);
            create index own on p0 (id, a);
            create table q (id int primary key, a int) partition by hash (id);
            create table q0 partition of q for values with (modulus 1, remainder 0);
            create index by_part on q (a);
            create table r (id int primary key, a int) partition by hash (id);
            create table r0 partition of r for values with (modulus 1, remainder 0);
            create index by_whole on r (a)";
        n.ask(&[TABLE, more]).await;
        for day in 0..45 {
            // Days on which nobody comes don't count.
            clock.0.store(3 * day, Relaxed);
            n.ask(&["select 1"]).await;
            if day % 5 == 0 {
                assert_eq!(n.one(FEW).await, "4|;");
                n.ask(&["select from q0 where a = 3", "select from r where a = 3"])
                    .await;
            }
            n.g.keep_advice().await;
            if day % 7 == 3 {
                assert_eq!(n.close().await, 1);
            }
            if day == 20 {
                drop(n);
                n = Node::start(&disk, &clock).await;
            }
            let listed = n.one(UNREAD).await;
            match day {
                43 => assert_eq!(
                    listed,
                    "Not|43|DROP INDEX public.\"Not\"|;not_either|43|DROP INDEX public.not_either|;\
                     own|43|DROP INDEX public.own|;whole|43|DROP INDEX public.whole|;"
                ),
                0..43 => assert_eq!(listed, "", "day {day}"),
                _ => assert_eq!(listed.matches(';').count(), 4),
            }
        }
        // One read, and one gone.
        n.ask(&[
            "select count(*) from t where b = 3",
            "drop index whole, own",
        ])
        .await;
        let left = "not_either|44|DROP INDEX public.not_either|;";
        assert_eq!(n.one(UNREAD).await, left);
        n.g.keep_advice().await;
        assert_eq!(n.one(UNREAD).await, left);
        assert_eq!(n.close().await, 1);
        assert_eq!(n.one(UNREAD).await, left);
    });
}

/// With the setting `off` no day counts.
#[test]
fn nothing_is_kept_with_the_setting_off() {
    common::run(async {
        let (disk, clock) = (common::Disk::default(), Days::default());
        let n = Node::start(&disk, &clock).await;
        let off = "set pscale.auto_index = off";
        n.ask(&[off, TABLE, "create index i on t (b)"]).await;
        let mut all = vec![off];
        all.extend([FEW; 40]);
        n.ask(&all).await;
        assert_eq!(n.g.keep_advice().await, 0);
    });
}
