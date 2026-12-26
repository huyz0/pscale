//! Statements in the shapes that drivers and applications send them, beside pgbench's prepared
//! ones: as text, parsed for one use, in a pipeline, with long lists and long answers.

use super::client::{Client, message};

mod divided;

/// How a shape's statements reach the server.
#[derive(Clone, Copy, PartialEq)]
enum How {
    /// `Query`, the numbers written into the text.
    Text,
    /// `Parse` of the unnamed statement each time, as drivers do that do not keep statements.
    Unnamed,
    /// Prepared once, then sent this many times before each `Sync`.
    Piped(usize),
}

/// A workload's name, how it is sent, and its statement: `$1` is a random account, `$2` a key that no
/// other transaction has.
pub struct Shape {
    pub name: &'static str,
    how: How,
    sql: fn(aid: u64, key: u64) -> String,
}

const fn shape(name: &'static str, how: How, sql: fn(u64, u64) -> String) -> Shape {
    Shape { name, how, sql }
}

const PK: &str = "select abalance from accounts where aid = $1::int";

fn list(n: u64, item: impl Fn(u64) -> String) -> String {
    (0..n).map(item).collect::<Vec<_>>().join(", ")
}

fn rows(n: u64, key: u64, len: usize) -> String {
    let text = "x".repeat(len);
    let row = |i| format!("({}, {i}, '{text}')", key + i);
    format!("insert into one (id, a, b) values {}", list(n, row))
}

pub const SHAPES: [Shape; 65] = [
    shape("text_one", How::Text, |_, _| "select 1".into()),
    shape("text_pk", How::Text, |aid, _| {
        format!("select abalance from accounts where aid = {aid}")
    }),
    // Its alias makes each text a new one for the plan cache.
    shape("text_new", How::Text, |aid, key| {
        let run = std::process::id();
        format!("select abalance as c{run}_{key} from accounts where aid = {aid}")
    }),
    shape("text_new_join", How::Text, |aid, key| {
        let run = std::process::id();
        format!(
            "select a.aid, t.tbalance as c{run}_{key}, b.bbalance from accounts a \
             join tellers t on t.tid = a.bid join branches b on b.bid = t.bid \
             where a.aid = {aid} and a.abalance is not null order by a.aid limit 5"
        )
    }),
    shape("text_in_20", How::Text, |aid, _| {
        let of = list(20, |i| ((aid + i * 4_999) % 100_000 + 1).to_string());
        format!("select aid, abalance from accounts where aid in ({of})")
    }),
    shape("text_block", How::Text, |aid, _| {
        format!("begin; select abalance from accounts where aid = {aid}; commit")
    }),
    shape("text_insert_1", How::Text, |_, key| rows(1, key, 20)),
    shape("text_insert_100", How::Text, |_, key| rows(100, key, 20)),
    shape("text_insert_4k", How::Text, |_, key| rows(1, key, 4_000)),
    shape("unnamed_one", How::Unnamed, |_, _| "select 1".into()),
    shape("unnamed_pk", How::Unnamed, |_, _| PK.into()),
    shape("unnamed_insert", How::Unnamed, |_, _| {
        "insert into one (id, a, b) values ($2, $1, 'a text of some length')".into()
    }),
    shape("pipe_pk_10", How::Piped(10), |_, _| PK.into()),
    shape("pipe_insert_10", How::Piped(10), |_, _| {
        "insert into one (id, a, b) values ($2, $1, 'a text of some length')".into()
    }),
    shape("row_whole", How::Piped(1), |_, _| {
        "select * from accounts where aid = $1".into()
    }),
    shape("rows_1000", How::Piped(1), |_, _| {
        "select * from accounts where aid between $1 and $1 + 999".into()
    }),
    shape("rows_10000", How::Piped(1), |_, _| {
        "select aid, bid, abalance from accounts where aid > $1 % 80000 and aid <= $1 % 80000 + 10000"
            .into()
    }),
    shape("top_10", How::Piped(1), |_, _| {
        "select aid, abalance from accounts where aid > $1 order by aid limit 10".into()
    }),
    shape("sum_100", How::Piped(1), |_, _| {
        "select sum(abalance), count(*) from accounts where aid between $1 and $1 + 99".into()
    }),
    shape("group_1000", How::Piped(1), |_, _| {
        "select aid % 10, count(*), max(abalance) from accounts \
         where aid between $1 and $1 + 999 group by 1 order by 1"
            .into()
    }),
    shape("join_pk", How::Piped(1), |_, _| {
        "select a.abalance, t.tbalance from accounts a join tellers t on t.tid = a.bid \
         where a.aid = $1"
            .into()
    }),
    shape("newest_10", How::Piped(1), |_, _| {
        "select aid, abalance from accounts where aid < $1 order by aid desc limit 10".into()
    }),
    shape("index_top_10", How::Piped(1), |_, _| {
        "select id, a from indexed where a >= $1 order by a limit 10".into()
    }),
    shape("index_newest_10", How::Piped(1), |_, _| {
        "select id, a from indexed order by a desc limit 10".into()
    }),
    shape("max_pk", How::Piped(1), |_, _| {
        "select max(aid) from accounts where aid < $1".into()
    }),
    shape("any_3", How::Piped(1), |_, _| {
        "select abalance from accounts where aid = any(array[$1, $1 + 7, $1 + 99])".into()
    }),
    shape("or_2", How::Piped(1), |_, _| {
        "select abalance from accounts where aid = $1 or aid = $1 + 7".into()
    }),
    shape("index_eq_100", How::Piped(1), |_, _| {
        "select id, a, c from indexed where b = $1 % 1000".into()
    }),
    shape("join_fk_100", How::Piped(1), |_, _| {
        "select i.id, x.abalance from indexed i join accounts x on x.aid = i.a \
         where i.b = $1 % 1000"
            .into()
    }),
    shape("exists_100", How::Piped(1), |_, _| {
        "select i.id from indexed i where i.b = $1 % 1000 \
         and exists (select 1 from accounts x where x.aid = i.a)"
            .into()
    }),
    shape("update_indexed", How::Piped(1), |_, _| {
        "update indexed set a = a + 1 where id = $1".into()
    }),
    shape("checked_insert_1", How::Piped(1), |_, _| {
        "insert into checked values ($2, $1, 'new', $1 + 5)".into()
    }),
    shape("checked_insert_100", How::Piped(1), |_, _| {
        "insert into checked select $2 + a.i * 10 + b.i, $1, 'done', $1 + a.i + 1 from ten a, ten b"
            .into()
    }),
    shape("checked_update_1", How::Piped(1), |_, _| {
        "update checked set a = a + 1, b = b + 1 where id = $1".into()
    }),
    shape("checked_update_100", How::Piped(1), |_, _| {
        "update checked set a = a + 1, b = b + 1 where id between $1 and $1 + 99".into()
    }),
    shape("divided_pk", How::Piped(1), |_, _| {
        "select a from divided where id = $1".into()
    }),
    shape("divided_insert_1", How::Piped(1), |_, _| {
        "insert into divided values ($2, $1, 'a text of some length')".into()
    }),
    shape("divided_insert_100", How::Piped(1), |_, _| {
        "insert into divided select $2 + a.i * 10 + b.i, $1, 'a text of some length' from ten a, ten b"
            .into()
    }),
    shape("divided_update_1", How::Piped(1), |_, _| {
        "update divided set a = a + 1 where id = $1".into()
    }),
    // Each text is new for the plan cache: over 256 partitions, and over none.
    shape("divided_new_pk", How::Text, new_text),
    shape("whole_new_pk", How::Text, new_text),
    // Every row is there already, or none is, or it is left as it is.
    shape("upsert_1", How::Piped(1), |_, _| {
        "insert into checked values ($1, $1, 'new', $1 + 1) \
         on conflict (id) do update set a = checked.a + 1, b = checked.b + 1"
            .into()
    }),
    shape("upsert_100", How::Piped(1), |_, _| {
        "insert into checked select g, g, 'new', g + 1 from generate_series($1, $1 + 99) g \
         on conflict (id) do update set a = checked.a + 1, b = checked.b + 1"
            .into()
    }),
    shape("upsert_new_100", How::Piped(1), |_, _| {
        "insert into checked select g, 1, 'new', 2 from generate_series($2 + 1, $2 + 100) g \
         on conflict (id) do update set a = checked.a + 1, b = checked.b + 1"
            .into()
    }),
    shape("upsert_nothing_100", How::Piped(1), |_, _| {
        "insert into checked select g, g, 'new', g + 1 from generate_series($1, $1 + 99) g \
         on conflict do nothing"
            .into()
    }),
    // The same rows by `MERGE`: one, a hundred that are there, a hundred that are not, and a load
    // of a thousand of which half is.
    shape("merge_1", How::Piped(1), |_, _| {
        "merge into checked c using (select $1::int as id) s on c.id = s.id \
         when matched then update set a = c.a + 1, b = c.b + 1 \
         when not matched then insert values (s.id, s.id, 'new', s.id + 1)"
            .into()
    }),
    shape("merge_100", How::Piped(1), |_, _| {
        "merge into checked c using generate_series($1::int, $1 + 99) g on c.id = g \
         when matched then update set a = c.a + 1, b = c.b + 1 \
         when not matched then insert values (g, g, 'new', g + 1)"
            .into()
    }),
    shape("merge_new_100", How::Piped(1), |_, _| {
        "merge into checked c using generate_series($2::int + 1, $2 + 100) g on c.id = g \
         when matched then update set a = c.a + 1, b = c.b + 1 \
         when not matched then insert values (g, 1, 'new', 2)"
            .into()
    }),
    // Rows of its own for each client, as for `update_from_1000`.
    shape("merge_1000", How::Piped(1), |_, _| {
        "merge into checked c \
         using (select case when c.i < 5 then $2 / 10000000 % 8 * 12000 + $2 / 100 % 11 * 1000 \
                                               + a.i * 100 + b.i * 10 + c.i + 1 \
                            else $2 / 10000000 * 10000000 + $2 % 10000000 * 5 \
                                               + a.i * 50 + b.i * 5 + c.i end as id, 1 as d \
                from ten a, ten b, ten c) s on c.id = s.id \
         when matched and s.d = 0 then delete \
         when matched then update set a = c.a + s.d, b = c.b + s.d \
         when not matched then insert values (s.id, 1, 'new', 2)"
            .into()
    }),
    // A row, some rows, and the first that nobody has, as a queue of jobs asks for it.
    shape("lock_1", How::Piped(1), |_, _| {
        "select a from checked where id = $1 for update".into()
    }),
    shape("lock_100", How::Piped(1), |_, _| {
        "select a from checked where id between $1 and $1 + 99 for no key update".into()
    }),
    shape("lock_next", How::Piped(1), |_, _| {
        "select id from checked where a > 0 order by id limit 1 for update skip locked".into()
    }),
    // A batch of changes joined by key, as a load from a staging table is. Each client has rows of
    // its own: a join gives them in no order, so two that change the same ones would deadlock.
    shape("update_from_1000", How::Piped(1), |_, _| {
        "update checked set a = checked.a + s.d, b = checked.b + s.d \
         from (select $2 / 10000000 % 8 * 12000 + $2 / 100 % 11 * 1000 + a.i * 100 + b.i * 10 \
                      + c.i + 1 as id, 1 as d from ten a, ten b, ten c) s \
         where checked.id = s.id"
            .into()
    }),
    // Each of a hundred rows is found ten times, and changed once.
    shape("update_from_again", How::Piped(1), |_, _| {
        "update checked set a = checked.a + 1, b = checked.b + 1 from ten s \
         where checked.id between $2 / 10000000 % 8 * 12000 + $2 / 100 % 100 * 100 + 1 \
                              and $2 / 10000000 % 8 * 12000 + $2 / 100 % 100 * 100 + 100"
            .into()
    }),
    shape("refer_insert_1", How::Piped(1), |_, _| {
        "insert into refers values ($2, $1, 'a text of some length')".into()
    }),
    // A hundred rows referred to, or one.
    shape("refer_insert_100", How::Piped(1), |_, _| {
        "insert into refers select $2 + a.i * 10 + b.i, $1 + a.i * 10 + b.i, 'some text' \
         from ten a, ten b"
            .into()
    }),
    shape("refer_insert_same", How::Piped(1), |_, _| {
        "insert into refers select $2 + a.i * 10 + b.i, $1, 'some text' from ten a, ten b".into()
    }),
    shape("refer_update_1", How::Piped(1), |_, _| {
        "update refers set a = a % 100000 + 1 where id = $1".into()
    }),
    shape("serial_insert_1", How::Piped(1), |_, _| {
        "insert into numbered (a, b) values ($1, 'a text of some length') returning id".into()
    }),
    shape("serial_insert_100", How::Piped(1), |_, _| {
        let row = |i| format!("($1 + {i}, 'a text of some length')");
        format!("insert into numbered (a, b) values {}", list(100, row))
    }),
    shape("serial_insert_1000", How::Piped(1), |_, _| {
        "insert into numbered (a, b) select $1 + a.i, 'a text of some length' \
         from ten a, ten b, ten c"
            .into()
    }),
    shape("nextval", How::Piped(1), |_, _| {
        "select nextval('numbered_id_seq')".into()
    }),
    shape("added_pk", How::Piped(1), |_, _| {
        "select b, c, d from added where id = $1".into()
    }),
    shape("added_scan", How::Text, |_, _| {
        "select sum(c), count(d), max(a) from added".into()
    }),
    shape("added_scan_old", How::Text, |_, _| {
        "select sum(a), count(b) from added".into()
    }),
];

/// A table whose key is a sequence's next number.
const SERIAL: &str = "create table numbered (id serial primary key, a int, b text)";

/// A table with constraints as applications have them.
const CHECKED: &str = "create table checked (id int primary key, a int not null check (a > 0), \
     state text check (state in ('new', 'paid', 'done')), b int, check (a < b))";

/// A table whose rows refer to those of another.
const REFERS: &str =
    "create table refers (id int primary key, a int not null references accounts, b text)";

/// Rows from before their table's last columns, which they have not.
const ADDED: &[&str] = &[
    "drop table if exists added",
    "create table added (id int primary key, a int, b text)",
    "insert into added select aid, aid % 1000, 'a text of some length' from accounts",
    "alter table added add c int not null default 5, add d text default 'some more text', add e int",
];

fn new_text(aid: u64, key: u64) -> String {
    let run = std::process::id();
    format!("select a as c{run}_{key} from divided where id = {aid}")
}

fn parse(name: &str, sql: &str) -> Vec<u8> {
    let types = sql.matches('$').count().min(1) + usize::from(sql.contains("$2"));
    let mut b = format!("{name}\0{sql}\0").into_bytes();
    b.extend_from_slice(&(types as u16).to_be_bytes());
    (0..types).for_each(|_| b.extend_from_slice(&23u32.to_be_bytes()));
    message(b'P', &b)
}

/// `Bind`, `Describe` and `Execute` of statement `name`.
fn bound(all: &mut Vec<u8>, name: &str, sql: &str, given: [u64; 2]) {
    let n = sql.matches('$').count().min(1) + usize::from(sql.contains("$2"));
    let mut b = format!("\0{name}\0\0\0").into_bytes();
    b.extend_from_slice(&(n as u16).to_be_bytes());
    for p in &given[..n] {
        let p = p.to_string();
        b.extend_from_slice(&(p.len() as u32).to_be_bytes());
        b.extend_from_slice(p.as_bytes());
    }
    b.extend_from_slice(&[0, 0]);
    all.extend(message(b'B', &b));
    all.extend(message(b'D', b"P\0"));
    all.extend(message(b'E', &[0; 5]));
}

impl Shape {
    /// What empties or fills its table first.
    pub fn setup(&self) -> Vec<String> {
        if self.name.starts_with("divided_") || self.name.starts_with("whole_") {
            return divided::setup(self.name);
        }
        let all: &[&str] = match self.name {
            "update_indexed" | "index_top_10" | "index_newest_10" | "index_eq_100"
            | "join_fk_100" | "exists_100" => &[
                "delete from indexed",
                "insert into indexed select aid, aid, aid % 1000, 'a text of some length' from accounts",
            ],
            "checked_insert_1" | "checked_insert_100" | "upsert_new_100" | "merge_new_100" => {
                &["drop table if exists checked", CHECKED]
            }
            "checked_update_1" | "checked_update_100" | "update_from_1000"
            | "update_from_again" | "merge_1" | "merge_100" | "merge_1000" | "upsert_1"
            | "upsert_100" | "upsert_nothing_100" | "lock_1" | "lock_100" | "lock_next" => &[
                "drop table if exists checked",
                CHECKED,
                "insert into checked select aid, aid, 'new', aid + 1 from accounts",
            ],
            "refer_insert_1" | "refer_insert_100" | "refer_insert_same" => {
                &["drop table if exists refers", REFERS]
            }
            "refer_update_1" => &[
                "drop table if exists refers",
                REFERS,
                "insert into refers select aid, aid, 'some text' from accounts",
            ],
            "serial_insert_1" | "serial_insert_100" | "serial_insert_1000" | "nextval" => {
                &["drop table if exists numbered", SERIAL]
            }
            "added_pk" | "added_scan" | "added_scan_old" => ADDED,
            n if n.contains("insert") => &["delete from one"],
            _ => &[],
        };
        all.iter().map(|sql| sql.to_string()).collect()
    }

    pub fn prepare(&self, c: &mut Client) {
        if let How::Piped(_) = self.how {
            c.raw(&parse("s", &(self.sql)(0, 0)));
            c.send(b'S', b"");
            c.skip_to_ready();
        }
    }

    /// One transaction; no other has its `key`, nor the hundred after it.
    pub fn run(&self, c: &mut Client, aid: u64, key: u64) {
        let sql = (self.sql)(aid, key);
        let all = match self.how {
            How::Text => message(b'Q', &[sql.as_bytes(), b"\0"].concat()),
            How::Unnamed => {
                let mut all = parse("", &sql);
                bound(&mut all, "", &sql, [aid, key]);
                all.extend(message(b'S', b""));
                all
            }
            How::Piped(n) => {
                let mut all = Vec::new();
                for i in 0..n as u64 {
                    bound(
                        &mut all,
                        "s",
                        &sql,
                        [(aid + i * 4_999) % 99_000 + 1, key + i],
                    );
                }
                all.extend(message(b'S', b""));
                all
            }
        };
        c.raw(&all);
        c.skip_to_ready();
    }
}
