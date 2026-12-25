//! Sessions that write a table and one that refers to it, against a server or a cluster: no snapshot
//! has a row whose foreign key refers to none.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};

use super::altered::{LEVELS, done, state};
use super::client::Client;

/// What follows when a row that is referred to goes, and whether that is found by an index.
const KEYS: [(&str, bool); 6] = [
    ("", true),
    ("on delete cascade on update cascade", true),
    ("on delete set null on update cascade", false),
    ("on delete set default on update set null", true),
    ("deferrable initially deferred", false),
    ("on delete restrict on update restrict", false),
];

const ORPHANS: &str =
    "select count(*) from c left join p on p.id = c.p where c.p is not null and p.id is null";

/// Numbers that look random (`xorshift`).
struct Numbers(u64);

impl Numbers {
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % n
    }
}

/// A write of either table; both have few rows, so that sessions meet. Most succeed if nobody else writes.
fn write(r: &mut Numbers) -> String {
    let [a, b, c] = [8, 8, 40].map(|n| r.below(n));
    match r.below(9) {
        0 | 1 => {
            format!("insert into p select {a}, 0 where not exists (select 1 from p where id = {a})")
        }
        2 => format!("delete from p where id = {a}"),
        3 => format!("update p set id = {b} where id = {a}"),
        4 => format!("update p set n = n + 1 where id = {a}"),
        5 | 6 => format!(
            "insert into c select {c}, id from p where id = {a} \
             and not exists (select 1 from c where id = {c})"
        ),
        7 => format!(
            "update c set p = {b} where id = {c} and exists (select 1 from p where id = {b})"
        ),
        _ => format!("delete from c where id = {c}"),
    }
}

/// One session's transactions until all is `over`; how many of them were committed.
fn writes(c: &mut Client, seed: u64, over: &AtomicBool) -> usize {
    let mut r = Numbers(seed * 7_919 + 1);
    let mut committed = 0;
    while !over.load(Relaxed) {
        let mut all = vec!["begin".to_string()];
        if r.below(3) == 0 {
            all.push("select count(*) from p".into());
        }
        for _ in 0..=r.below(3) {
            all.push(write(&mut r));
        }
        if r.below(4) == 0 {
            all.extend(["savepoint s".into(), write(&mut r), "rollback to s".into()]);
        }
        all.push("commit".into());
        let bad = all.iter().find_map(|sql| {
            let answer = c.query(sql);
            state(&answer).map(str::to_owned).map(|s| (s, answer))
        });
        match bad {
            None => committed += 1,
            Some((state, answer)) => {
                let known = ["23503", "23505", "40001", "40P01"];
                assert!(known.contains(&&*state), "{all:?}: {answer:?}");
                c.query("rollback");
            }
        }
    }
    committed
}

/// Ends the writers when it goes, also if what they are watched by fails.
struct Ends<'a>(&'a AtomicBool);

impl Drop for Ends<'_> {
    fn drop(&mut self) {
        self.0.store(true, Relaxed);
    }
}

/// The last of the sessions looks for such rows `times` times for each kind of key, the one before it
/// changes the type of what refers, and drops the key and makes it again.
pub fn no_reference_is_broken(mut all: Vec<Client>, with: [&str; 2], times: usize) {
    let mut see = all.pop().unwrap();
    let mut ddl = all.pop().unwrap();
    for (i, (key, by_index)) in KEYS.into_iter().enumerate() {
        done(
            &mut see,
            &format!("create table p (id int primary key, n int) {}", with[0]),
        );
        done(
            &mut see,
            &format!(
                "create table c (id int primary key, p int default 1 constraint k references p {key}) {}",
                with[1]
            ),
        );
        if by_index {
            done(&mut see, "create index on c (p)");
        }
        let (over, committed) = (AtomicBool::new(false), AtomicUsize::new(0));
        std::thread::scope(|threads| {
            for (n, (c, level)) in all.iter_mut().zip(LEVELS.iter().cycle()).enumerate() {
                let (over, committed) = (&over, &committed);
                threads.spawn(move || {
                    done(c, &format!("set default_transaction_isolation = '{level}'"));
                    done(c, "set deadlock_timeout = '10ms'");
                    let n = writes(c, (i * 10 + n) as u64, over);
                    committed.fetch_add(n, Relaxed);
                });
            }
            let _ends = Ends(&over);
            for n in 0..times {
                let seen = done(&mut see, ORPHANS);
                assert_eq!(seen[1], "row 0", "{key}: {seen:?}");
                if n % 8 == 3 {
                    // The rows it writes anew are refused if one is gone meanwhile, and so is who goes on after.
                    let ty = ["bigint", "int"][n / 8 % 2];
                    let answer = ddl.query(&format!("alter table c alter column p type {ty}"));
                    let state = state(&answer);
                    assert!(state.is_none_or(|s| s == "40P01"), "{answer:?}");
                }
                if n % 8 == 7 {
                    // Rows that broke it meanwhile go, while nobody else writes any.
                    for sql in [
                        "begin",
                        "alter table c drop constraint k",
                        "delete from c where p = 3",
                        &format!(
                            "alter table c add constraint k foreign key (p) references p {key}"
                        ),
                        "commit",
                    ] {
                        let answer = ddl.query(sql);
                        if let Some(state) = state(&answer) {
                            assert_eq!(state, "40P01", "{sql}: {answer:?}");
                            ddl.query("rollback");
                            break;
                        }
                    }
                }
            }
        });
        let committed = committed.load(Relaxed);
        assert!(committed > times / 4, "{key}: {committed}");
        let [children, parents] = ["c", "p"].map(|t| done(&mut see, &format!("select * from {t}")));
        assert_eq!(
            done(&mut see, ORPHANS)[1],
            "row 0",
            "{key}: {children:?} {parents:?}"
        );
        done(&mut see, "drop table c, p");
    }
}
