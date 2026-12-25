//! What a session that may go on at another node writes beside its output, and when it goes.

use std::io;
use std::sync::{Arc, Mutex, MutexGuard};

use pscale_wire::scram::Verifier;
use pscale_wire::startup::Startup;
use pscale_wire::testkit::{CountingRandom, message, messages, now};
use pscale_wire::{
    Batch, Block, CancelFlag, Change, Column, Config, Connection, Field, Flow, Format, Out, Output,
    Params, PgError, Portable, Progress, Resume, Service, Session, StatementDesc, Transport,
    TxStatus, Values,
};

/// What the world is for the sessions of [`Db`].
struct Facts {
    serves: bool,
    /// The one column's name and type.
    column: (&'static str, u32),
    /// The types each statement was prepared with.
    parsed: Vec<Vec<u32>>,
    /// How sessions were opened.
    opened: Vec<&'static str>,
}

/// Knows `begin`, `commit`, `chain`, `drop` (all statements), `rows` (without end) and `bad`. All else returns a column. Each
/// statement has one parameter, a text if not declared.
#[derive(Clone)]
struct Db(Arc<Mutex<Facts>>);

/// Its status, whether it dropped its statements, and the number of its transaction.
struct Work(Db, TxStatus, bool, u32);

impl Db {
    fn new() -> Db {
        Db(Arc::new(Mutex::new(Facts {
            serves: true,
            column: ("a", 23),
            parsed: Vec::new(),
            opened: Vec::new(),
        })))
    }

    fn facts(&self) -> MutexGuard<'_, Facts> {
        self.0.lock().unwrap()
    }

    fn work(&self, how: &'static str) -> Result<Work, PgError> {
        self.facts().opened.push(how);
        Ok(Work(self.clone(), TxStatus::Idle, false, 0))
    }
}

impl Service for Db {
    type Session = Work;

    fn verifier(&self, _: &str, _: &str) -> Option<Verifier> {
        None
    }

    fn mock_secret(&self) -> [u8; 32] {
        [1; 32]
    }

    async fn open(&self, _: &Startup, _: u32, _: CancelFlag) -> Result<Work, PgError> {
        self.work("new")
    }

    async fn reopen(&self, _: &Startup, _: u32, _: CancelFlag) -> Result<Work, PgError> {
        self.work("again")
    }
}

impl Session for Work {
    type Statement = String;
    type Portal = (String, u32);

    fn parameter_status(&self, _: &mut dyn FnMut(&str, &str)) {}

    fn tx_status(&self) -> TxStatus {
        self.1
    }

    async fn query(&mut self, sql: &str) -> Result<Self::Portal, PgError> {
        Ok((sql.into(), self.3))
    }

    async fn parse(&mut self, sql: &str, t: &[u32]) -> Result<(String, StatementDesc), PgError> {
        let mut f = self.0.facts();
        f.parsed.push(t.into());
        let field = Field {
            name: f.column.0.into(),
            table_oid: 0,
            column: 0,
            type_oid: f.column.1,
            type_size: -1,
            type_modifier: -1,
        };
        let desc = StatementDesc {
            params: vec![t.first().copied().unwrap_or(25)],
            fields: Some(vec![field]),
        };
        // Nobody asks for a large one's text.
        Ok((sql.chars().take(9).collect(), desc))
    }

    async fn bind(
        &mut self,
        s: &String,
        _: Params<'_>,
        _: &[Format],
    ) -> Result<Self::Portal, PgError> {
        Ok((s.clone(), self.3))
    }

    fn has_portal(&self, p: &Self::Portal) -> bool {
        p.1 == self.3
    }

    async fn next(
        &mut self,
        (sql, _): &mut Self::Portal,
        _: u64,
        out: &mut Output<'_>,
    ) -> Result<Progress, PgError> {
        match &**sql {
            "begin" => self.1 = TxStatus::InBlock,
            "chain" => self.3 += 1,
            "commit" => self.1 = TxStatus::Idle,
            "rows" => {
                let column = Column {
                    values: Values::Int32(&[1]),
                    validity: None,
                };
                out.batch(&Batch {
                    columns: &[column],
                    rows: 1,
                    selection: None,
                });
                out.suspended();
                return Ok(Progress::Done);
            }
            "drop" => self.2 = true,
            "bad" => return Err(PgError::error(*b"22012", "bad")),
            _ => {}
        }
        out.complete("DONE", None);
        Ok(Progress::Done)
    }

    fn changed_statement(&mut self) -> Option<Change<Self::Statement>> {
        std::mem::take(&mut self.2).then_some(Change::DroppedAll)
    }

    async fn sync(&mut self) -> Result<(), PgError> {
        Ok(())
    }

    fn serves(&self) -> bool {
        self.0.facts().serves
    }

    fn modes(&self) -> u8 {
        5
    }

    fn resume(&mut self, _: &[u8], block: Block, modes: u8) -> Result<(), PgError> {
        if block == Block::Begun {
            assert_eq!(modes, 5);
            self.1 = TxStatus::InBlock;
        }
        Ok(())
    }

    fn error_sent(&mut self) {}
}

/// Each time something was sent: the output, the state, how many messages were done with.
#[derive(Default)]
struct Sent(Vec<(Vec<u8>, Vec<u8>, u32)>);

impl Transport for Sent {
    async fn send(&mut self, out: &mut Out) -> io::Result<()> {
        let (bytes, state) = (out.bytes().to_vec(), out.state().to_vec());
        self.0.push((bytes, state, out.settled()));
        Ok(())
    }
}

impl Sent {
    /// The tags of what was sent, an error by its code.
    fn tags(&self) -> String {
        let all: Vec<u8> = self.0.iter().flat_map(|s| s.0.clone()).collect();
        let word = |(tag, b): &(u8, &[u8])| match tag {
            b'E' => {
                let code = b.split(|c| *c == 0).find(|f| f.first() == Some(&b'C'));
                String::from_utf8_lossy(&code.unwrap()[1..]).into_owned()
            }
            t => char::from(*t).to_string(),
        };
        let words: Vec<_> = messages(&all).iter().map(word).collect();
        words.join(" ")
    }

    fn portable(&self) -> Portable {
        let mut p = Portable::default();
        self.0.iter().for_each(|s| p.apply(&s.1).unwrap());
        p
    }
}

fn begun(db: &Db, resume: Option<Resume>) -> Connection<Db> {
    let config = Config {
        max_message_bytes: 64 << 20,
        pid: 1,
        key: 1,
    };
    let c = Connection::new(config, CancelFlag::new());
    let mut c = c.movable().authenticated(Startup::default());
    now(c.begin(db, resume)).unwrap();
    now(c.greet(&mut Vec::new())).unwrap();
    c
}

fn run(db: &Db, c: &mut Connection<Db>, bytes: &[u8]) -> (Flow, Sent) {
    let mut to = Sent::default();
    c.feed(bytes);
    let flow = now(c.process(db, &mut CountingRandom(0), &mut to)).unwrap();
    (flow, to)
}

fn parse(name: &str, sql: &str) -> Vec<u8> {
    message(b'P', &[name, "\0", sql, "\0\0\0"].concat().into_bytes())
}

/// Binds statement `name` to the unnamed portal, with a NULL.
fn bind(name: &str) -> Vec<u8> {
    let rest = [0, 0, 0, 0, 1, 255, 255, 255, 255, 0, 0];
    message(b'B', &[&[0], name.as_bytes(), &rest].concat())
}

fn execute() -> Vec<u8> {
    message(b'E', &[0; 5])
}

fn sync() -> Vec<u8> {
    message(b'S', &[])
}

fn query(sql: &str) -> Vec<u8> {
    message(b'Q', &[sql.as_bytes(), &[0]].concat())
}

#[test]
fn what_goes_along_is_sent_as_it_grows() {
    let db = Db::new();
    let mut c = begun(&db, None);
    let all: Vec<u8> = (0..200)
        .flat_map(|i| parse(&i.to_string(), &"x".repeat(2 << 10)))
        .collect();
    let (_, to) = run(&db, &mut c, &all);
    assert!(to.0.len() >= 10, "{}", to.0.len());
    assert!(to.0.iter().all(|s| s.1.len() < 40 << 10));
    let mut p = to.portable();
    let (_, to) = run(&db, &mut c, &sync());
    p.apply(&to.0[0].1).unwrap();
    let mut same = Portable::default();
    for i in 0..200 {
        let (_, one) = run(&db, &mut begun(&db, None), &{
            let mut m = parse(&i.to_string(), &"x".repeat(2 << 10));
            m.extend(sync());
            m
        });
        same.apply(&one.0[0].1).unwrap();
    }
    assert_eq!(p, same);
}

/// After an error everything is skipped until `Sync`, however long that takes to come.
#[test]
fn messages_skipped_without_end_are_told_of() {
    let db = Db::new();
    let mut c = begun(&db, None);
    let mut all = [parse("", "bad"), bind(""), execute()].concat();
    all.extend(query("x").repeat(10_000));
    let (_, to) = run(&db, &mut c, &all);
    assert_eq!(to.tags(), "1 2 22012");
    let told: u32 = to.0.iter().map(|s| s.2).sum();
    assert!(told > 5000 && to.0.iter().all(|s| s.2 <= 4096), "{told}");
}

#[test]
fn a_session_s_statements_have_a_bound() {
    let db = Db::new();
    let mut c = begun(&db, None);
    let large = |name| [parse(name, &"x".repeat(60 << 20)), sync()].concat();
    for name in ["a", ""] {
        assert_eq!(run(&db, &mut c, &large(name)).1.tags(), "1 Z");
    }
    let more = large("b");
    let is_full = |c: &mut Connection<Db>| {
        let tags = run(&db, c, &more).1.tags();
        assert!(["53200 Z", "1 Z"].contains(&&*tags), "{tags}");
        tags != "1 Z"
    };
    assert!(is_full(&mut c));
    // It was not kept, and the unnamed one goes with any query.
    assert_eq!(
        run(&db, &mut c, &[bind("b"), sync()].concat()).1.tags(),
        "26000 Z"
    );
    run(&db, &mut c, &query("x"));
    assert!(!is_full(&mut c));
    // One goes by itself, or all do.
    let unnamed = large("");
    assert_eq!(run(&db, &mut c, &unnamed).1.tags(), "53200 Z");
    run(&db, &mut c, &[message(b'C', b"Sb\0"), sync()].concat());
    assert_eq!(run(&db, &mut c, &unnamed).1.tags(), "1 Z");
    let all = [parse("d", "drop"), bind("d"), execute(), sync()].concat();
    assert_eq!(run(&db, &mut c, &all).1.tags(), "1 2 C Z");
    assert!(!is_full(&mut c));
    // The unnamed one stayed.
    assert_eq!(run(&db, &mut c, &large("e")).1.tags(), "53200 Z");
}

/// `equalRowTypes`: the client goes by the description it has.
#[test]
fn a_statement_prepared_again_must_return_the_same() {
    let db = Db::new();
    let mut c = begun(&db, None);
    let made = [parse("s", "x"), parse("", "y"), sync()].concat();
    let portable = run(&db, &mut c, &made).1.portable();
    let resume = || {
        Some(Resume {
            portable: portable.clone(),
            block: Block::None,
            skip: false,
        })
    };
    let mut c = begun(&db, resume());
    let use_it = [bind("s"), execute(), sync()].concat();
    for column in [("b", 23), ("a", 20)] {
        db.facts().column = column;
        for asks in [&use_it, &[message(b'D', b"Ss\0"), sync()].concat()] {
            assert_eq!(run(&db, &mut c, asks).1.tags(), "0A000 Z");
        }
    }
    db.facts().column = ("a", 23);
    db.facts().parsed.clear();
    assert_eq!(run(&db, &mut c, &use_it).1.tags(), "2 C Z");
    assert_eq!(run(&db, &mut c, &use_it).1.tags(), "2 C Z");
    // Once, and with the type that was found for its parameter.
    assert_eq!(db.facts().parsed, [[25]]);
    assert_eq!(db.facts().opened, ["new", "again"]);
    // What is prepared again later counts from the start.
    let again = run(&db, &mut c, &[parse("s", "z"), sync()].concat());
    assert_eq!(again.1.tags(), "42P05 Z");
}

/// Only what the last `ReadyForQuery` told goes along with a block that has begun.
#[test]
fn a_block_moves_after_it_was_told_and_without_portals() {
    let db = Db::new();
    let lead = |serves| db.facts().serves = serves;
    let extended = |sql| [parse("", sql), bind(""), execute()].concat();
    let mut c = begun(&db, None);
    // A portal that ran is nothing to keep, as drivers leave it that begin like this.
    run(&db, &mut c, &[extended("begin"), sync()].concat());
    lead(false);
    assert_eq!(run(&db, &mut c, &query("x")).0, Flow::Moved);
    // Nor is one whose transaction is gone.
    lead(true);
    let mut c = begun(&db, None);
    run(&db, &mut c, &query("begin"));
    let old = message(b'B', b"p\0\0\0\0\0\x01\xff\xff\xff\xff\0\0");
    run(&db, &mut c, &[parse("", "x"), old, sync()].concat());
    lead(false);
    assert_eq!(run(&db, &mut c, &query("chain")).0, Flow::Continue);
    assert_eq!(run(&db, &mut c, &query("x")).0, Flow::Moved);
    // One with rows to come is still there.
    lead(true);
    let mut c = begun(&db, None);
    run(&db, &mut c, &query("begin"));
    let one = message(b'E', &[0, 0, 0, 0, 1]);
    let (_, to) = run(
        &db,
        &mut c,
        &[parse("", "rows"), bind(""), one, sync()].concat(),
    );
    assert_eq!(to.tags(), "1 2 D s Z");
    lead(false);
    assert_eq!(run(&db, &mut c, &execute()).0, Flow::Continue);
    // One that did not run is, too.
    lead(true);
    let mut c = begun(&db, None);
    run(&db, &mut c, &query("begin"));
    run(&db, &mut c, &[parse("", "x"), bind(""), sync()].concat());
    lead(false);
    assert_eq!(run(&db, &mut c, &query("x")).0, Flow::Continue);
    let (flow, to) = run(&db, &mut c, &query("x"));
    assert_eq!((flow, to.0.len()), (Flow::Moved, 0));
    // The client has not been told of it.
    lead(true);
    let mut c = begun(&db, None);
    run(
        &db,
        &mut c,
        &[extended("begin"), message(b'C', b"P\0")].concat(),
    );
    lead(false);
    assert_eq!(run(&db, &mut c, &extended("x")).0, Flow::Continue);
    // Nor of its end.
    lead(true);
    let mut c = begun(&db, None);
    run(&db, &mut c, &query("begin"));
    run(&db, &mut c, &extended("commit"));
    lead(false);
    assert_eq!(run(&db, &mut c, &sync()).0, Flow::Continue);
    assert_eq!(run(&db, &mut c, &sync()).0, Flow::Moved);
    // Here it has, with the block's modes.
    lead(true);
    let mut c = begun(&db, None);
    let portable = run(&db, &mut c, &query("begin")).1.portable();
    assert!(!portable.is_empty());
    let resume = Resume {
        portable,
        block: Block::Begun,
        skip: false,
    };
    let mut c = begun(&db, Some(resume));
    lead(false);
    assert_eq!(run(&db, &mut c, &query("x")).0, Flow::Moved);
    // A `Flush` changes nothing.
    lead(true);
    let mut c = begun(&db, None);
    run(&db, &mut c, &message(b'H', &[]));
    lead(false);
    assert_eq!(run(&db, &mut c, &query("x")).0, Flow::Moved);
    // Nothing came yet.
    let mut c = begun(&db, None);
    assert_eq!(run(&db, &mut c, b"").0, Flow::Continue);
    assert_eq!(run(&db, &mut c, b"Q").0, Flow::Moved);
}
