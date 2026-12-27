//! Databases with one schema run each other's plans, and answer as if they did not (OQ-122).

#[path = "../../store/tests/cluster/mod.rs"]
mod cluster;
#[path = "support/server.rs"]
mod server;
#[path = "support/sessions.rs"]
#[allow(dead_code)]
mod sessions;
#[path = "support/statements.rs"]
#[allow(dead_code)]
mod statements;

use std::collections::BTreeMap;

use pscale_gateway::{Gateway, Settings};
use pscale_sim::Entropy;
use pscale_wire::scram::Verifier;
use pscale_wire::startup::Startup;
use pscale_wire::testkit::{CountingRandom, message, messages};
use pscale_wire::{CancelFlag, Config, Connection};
use server::{cell, common};
use sessions::{Still, random};

struct Node(Gateway);

impl Node {
    fn new(settings: Settings) -> Node {
        let verifier = Verifier::from_password("p", b"0123456789abcdef", 4096);
        let users = BTreeMap::from([("ann".to_string(), verifier)]);
        let store = common::open(&common::Disk::default());
        Node(Gateway::new(store, Still, users, [7; 32], random, settings))
    }

    fn held(&self) -> usize {
        self.0.definitions().plans_held()
    }

    async fn login(&self, database: &str) -> Client<'_> {
        self.0.databases().ensure_here(database).await.unwrap();
        let startup = Startup {
            user: "ann".into(),
            database: database.into(),
            ..Startup::default()
        };
        let config = Config {
            max_message_bytes: 1 << 20,
            pid: 1,
            key: 1,
        };
        let c = Connection::<Gateway>::new(config, CancelFlag::new());
        let mut c = c.movable().authenticated(startup);
        c.begin(&self.0, None).await.unwrap();
        c.greet(&mut Vec::new()).await.unwrap();
        Client(&self.0, c)
    }
}

struct Client<'a>(&'a Gateway, Connection<Gateway>);

impl Client<'_> {
    /// All that is answered to `sent`, as text.
    async fn send(&mut self, sent: &[u8]) -> Vec<String> {
        let mut out = Vec::new();
        self.1.feed(sent);
        let mut random = CountingRandom(0);
        let done = self.1.process(self.0, &mut random, &mut out).await;
        done.unwrap();
        let text = |(tag, body): (u8, &[u8])| {
            let body: String = body.iter().map(|b| b.escape_ascii().to_string()).collect();
            format!("{} {body}", tag as char)
        };
        messages(&out).into_iter().map(text).collect()
    }

    async fn query(&mut self, sql: &str) -> Vec<String> {
        self.send(&message(b'Q', format!("{sql}\0").as_bytes()))
            .await
    }

    /// `sql`, which must not fail.
    async fn done(&mut self, sql: &str) -> Vec<String> {
        let answer = self.query(sql).await;
        assert!(
            !answer.iter().any(|m| m.starts_with('E')),
            "{sql}: {answer:?}"
        );
        answer
    }

    /// `sql` with a parameter, as a driver sends it.
    async fn prepared(&mut self, sql: &str, param: &str) -> Vec<String> {
        let mut bind = b"\0\0\0\0\0\x01".to_vec();
        bind.extend((param.len() as u32).to_be_bytes());
        bind.extend([param.as_bytes(), b"\0\0"].concat());
        let sent = [
            message(b'P', &[b"\0", sql.as_bytes(), b"\0\0\0"].concat()),
            message(b'B', &bind),
            message(b'D', b"P\0"),
            message(b'E', b"\0\0\0\0\0"),
            message(b'S', &[]),
        ];
        self.send(&sent.concat()).await
    }
}

/// Runs `f` where a session may wait for the disk.
fn over_threads(f: impl Future<Output = ()>) {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(f);
}

const TABLES: &str = "create table t (id int primary key, a int, b text, c int);
     create index on t (a);
     create table s (id int primary key, a int, b text, c int)";

/// AC-804, AC-808: what one database planned is there for the next, until the setting says no or the schema is another.
#[test]
fn a_database_runs_what_another_planned() {
    over_threads(async {
        let node = Node::new(Settings::default());
        let sql = "select b from t where a = 5 and c > 1";
        let mut all = Vec::new();
        for d in ["x", "y", "z"] {
            let mut c = node.login(d).await;
            c.done(TABLES).await;
            c.done(&format!("insert into t values (1, 5, '{d}', 2)"))
                .await;
            all.push(c);
        }
        let [x, y, z] = &mut all[..] else { panic!() };
        let before = node.held();
        for by_driver in [false, true] {
            let mut held = Vec::new();
            for (c, d) in [(&mut *x, "x"), (&mut *y, "y"), (&mut *z, "z")] {
                let answer = match by_driver {
                    false => c.done(sql).await,
                    true => c.prepared(&sql.replace('5', "$1"), "5").await,
                };
                let row = answer.iter().find(|m| m.starts_with('D')).unwrap();
                assert!(row.ends_with(d), "{answer:?}");
                held.push(node.held());
            }
            assert!(
                held[0] > before && held.iter().all(|h| *h == held[0]),
                "{before} {held:?}"
            );
        }
        // Neither with the setting off, nor in a transaction that changed the schema.
        let held = node.held();
        x.done("set pscale.share_plans = off").await;
        x.done("select c from t where a = 6").await;
        y.done("begin; create table more (a int)").await;
        y.done("select c from t where a = 6").await;
        y.done("rollback").await;
        assert_eq!(node.held(), held);
        y.done("select c from t where a = 6").await;
        assert!(node.held() > held);
        // One with a column more has plans of its own schema.
        let held = node.held();
        z.done("alter table t add column d int").await;
        let answer = z.done("select * from t where a = 5").await;
        assert!(answer[0].starts_with("T \\x00\\x05"), "{answer:?}");
        assert!(node.held() > held);
        let answer = y.done("select * from t where a = 5").await;
        assert!(!answer[0].starts_with("T \\x00\\x05"), "{answer:?}");
        // Without room there is none.
        let none = Node::new(Settings {
            common_plans: 0,
            ..Settings::default()
        });
        let mut c = none.login("x").await;
        c.done(TABLES).await;
        c.done(sql).await;
        assert_eq!(none.held(), 0);
    });
}

/// AC-804: a plan that ran well under one schema is not offered to those that have the next.
#[test]
fn a_plan_of_an_older_schema_is_for_nobody_that_has_the_new_one() {
    let sql =
        "select a.*, b.k from a, b, f where f.a = a.id and f.b = b.id and a.k = $1 and b.k = 0";
    let add = "alter table a add column d int default 7";
    over_threads(async {
        for runs in 7..13 {
            let node = Node::new(Settings::default());
            let mut all = Vec::new();
            for d in ["x", "x", "y"] {
                let mut c = node.login(d).await;
                if all.len() != 1 {
                    for t in ["a", "b"] {
                        c.done(&format!("create table {t} (id int primary key, k int)"))
                            .await;
                        let rows = "select i, 0 from generate_series(1, 300) i";
                        c.done(&format!("insert into {t} {rows}")).await;
                    }
                    c.done("create table f (a int, b int)").await;
                    c.done("insert into f values (1, 1), (2, 2)").await;
                }
                all.push(c);
            }
            let [x, other, y] = &mut all[..] else {
                panic!()
            };
            for _ in 0..runs {
                x.prepared(sql, "0").await;
            }
            for c in [other, y] {
                c.done(add).await;
                c.done("select 1 from a limit 1").await;
            }
            for c in [x, y] {
                for _ in 0..2 {
                    let answer = c.prepared(sql, "0").await;
                    let rows: Vec<_> = answer.iter().filter(|m| m.starts_with('D')).collect();
                    // Four columns now.
                    assert_eq!(rows.len(), 2, "{answer:?}");
                    let is_new = |r: &&String| r.starts_with("D \\x00\\x04");
                    assert!(rows.iter().all(is_new), "after {runs}: {rows:?}");
                }
            }
        }
    });
}

/// What the databases may change, one after the other or one alone.
const CHANGES: [&str; 6] = [
    "alter table t add column d int default 7",
    "create index on s (a, id)",
    "alter table t drop column d",
    "alter table s add constraint few check (c < 1000000)",
    "create table u (a int references t (id))",
    "alter table t alter c set default 3",
];

fn statement(r: &mut Entropy) -> String {
    let (t, s) = [("t", "s"), ("s", "t")][r.below(2) as usize];
    let sql = match r.below(4) {
        0 => statements::write(r),
        _ => statements::read(r),
    };
    // `ON CONFLICT (a, id)` needs an index that these do not have.
    let sql = sql.replace("(a, id) do", "(id) do");
    let sql = sql.replace("insert into T select *", "insert into T select id, a, b, c");
    let is = |w: &str| matches!(w, "T" | "S");
    let words = sql.split_inclusive(|c: char| !c.is_ascii_alphanumeric());
    words
        .map(|w| {
            let end = w
                .trim_end_matches(|c: char| !c.is_ascii_alphanumeric())
                .len();
            match &w[..end] {
                name if is(name) => [if name == "T" { t } else { s }, &w[end..]].concat(),
                _ => w.to_owned(),
            }
        })
        .collect()
}

/// One history of three databases, on a node that shares plans and on one that does not. How many bytes of plans were
/// shared at the end, and how many answers were rows.
async fn run(seed: u64) -> (usize, usize) {
    let mut r = Entropy::new(seed);
    let nodes = [16 << 20, 0].map(|common_plans| {
        Node::new(Settings {
            common_plans,
            ..Settings::default()
        })
    });
    const NAMES: [&str; 3] = ["x", "y", "z"];
    let mut clients = Vec::new();
    // They have few rows or many, and other ones.
    let sizes = NAMES.map(|_| (1 + r.below(2_000), 1 + r.below(300), 1 + r.below(200)));
    for node in &nodes {
        let mut all = Vec::new();
        for (d, (t, s, of)) in NAMES.iter().zip(sizes) {
            let mut c = node.login(d).await;
            c.done(TABLES).await;
            for (table, rows) in [("t", t), ("s", s)] {
                let sql = format!(
                    "insert into {table} select i, i % {of}, '{d}' || i % 40, i % 7 from generate_series(1, {rows}) i"
                );
                c.done(&sql).await;
            }
            all.push(c);
        }
        clients.push(all);
    }
    let mut changed = [0; NAMES.len()];
    let mut rows = 0;
    // An application has few statements, whose constants differ.
    let mut asked: Vec<String> = Vec::new();
    for _ in 0..120 {
        let d = r.below(3) as usize;
        let sql = match r.below(12) {
            0 if changed[d] < CHANGES.len() => {
                changed[d] += 1;
                CHANGES[changed[d] - 1].to_owned()
            }
            1 => "begin; alter table s add column e int; select * from s order by id limit 3; rollback".into(),
            2..=5 => {
                asked.push(statement(&mut r));
                asked[asked.len() - 1].clone()
            }
            _ if asked.is_empty() => continue,
            _ => asked[r.below(asked.len() as u64) as usize].clone(),
        };
        // With the first number another one.
        let digits = |c: char| c.is_ascii_digit();
        let at = sql
            .find(" where ")
            .and_then(|w| Some(w + sql[w..].find([' ', '='])?));
        let at = at.and_then(|a| Some(a + sql[a..].find(digits)?));
        let at = at.filter(|a| !sql[..*a].ends_with(|c: char| c.is_ascii_alphanumeric()));
        let number = |a: usize| sql[a..].find(|c| !digits(c)).map_or(sql.len(), |n| a + n);
        let other = r.below(60).to_string();
        let how = r.below(3);
        let mut answers = Vec::new();
        for all in &mut clients {
            let c = &mut all[d];
            answers.push(match at {
                Some(a) if how == 0 => {
                    c.query(&[&sql[..a], &other, &sql[number(a)..]].concat())
                        .await
                }
                Some(a) if how == 1 && !sql.contains(';') => {
                    c.prepared(&[&sql[..a], "$1", &sql[number(a)..]].concat(), &other)
                        .await
                }
                _ => c.query(&sql).await,
            });
        }
        assert_eq!(answers[0], answers[1], "seed {seed}, {}: {sql}", NAMES[d]);
        rows += answers[0].iter().filter(|m| m.starts_with('D')).count();
    }
    assert_eq!(nodes[1].held(), 0);
    (nodes[0].held(), rows)
}

/// AC-806: from as many seeds as `PSCALE_FUZZ_SEEDS` says, after `PSCALE_FUZZ_FIRST`.
#[test]
fn answers_are_the_same_whoever_planned_them() {
    let number = |name: &str| std::env::var(name).ok().and_then(|v| v.parse().ok());
    let first = number("PSCALE_FUZZ_FIRST").unwrap_or(0);
    let seeds = number("PSCALE_FUZZ_SEEDS").unwrap_or(12);
    over_threads(async {
        let (mut held, mut rows) = (0, 0);
        for seed in first..first + seeds {
            let (h, n) = run(seed).await;
            held += h;
            rows += n;
        }
        assert!(held > 0 && rows > 100 * seeds as usize, "{held} {rows}");
    });
}
