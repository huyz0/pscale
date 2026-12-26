//! The messages of `COPY`: rows that the client sends, however they are cut, and all that may
//! come instead of them.

use pscale_wire::scram::Verifier;
use pscale_wire::startup::Startup;
use pscale_wire::testkit::{CountingRandom, logged_in, message, messages, now};
use pscale_wire::{
    CancelFlag, Connection, Flow, Format, Output, Params, PgError, Progress, Service, Session,
    Severity, StatementDesc, TxStatus,
};

/// Statements, separated by `;`: `in` reads rows, `out` writes two. A row `bad` is refused, and
/// rows that end with `late` once all are there.
struct Copies;

struct Work;

#[derive(Default)]
struct Portal {
    rest: Vec<String>,
    /// What an `in` was sent.
    read: Option<Vec<u8>>,
    all_read: bool,
}

impl Service for Copies {
    type Session = Work;

    fn verifier(&self, _: &str, _: &str) -> Option<Verifier> {
        Some(Verifier::from_password("secret", b"constant-salt-16", 16))
    }

    fn mock_secret(&self) -> [u8; 32] {
        [1; 32]
    }

    async fn open(&self, _: &Startup, _: u32, _: CancelFlag) -> Result<Work, PgError> {
        Ok(Work)
    }
}

fn refuse(message: &str) -> PgError {
    PgError::error(*b"22P02", message.to_string())
}

impl Session for Work {
    type Statement = String;
    type Portal = Portal;

    fn parameter_status(&self, _: &mut dyn FnMut(&str, &str)) {}

    fn tx_status(&self) -> TxStatus {
        TxStatus::Idle
    }

    fn error_sent(&mut self) {}

    async fn query(&mut self, sql: &str) -> Result<Portal, PgError> {
        Ok(Portal {
            rest: sql.split(';').map(Into::into).collect(),
            ..Portal::default()
        })
    }

    async fn parse(&mut self, sql: &str, _: &[u32]) -> Result<(String, StatementDesc), PgError> {
        Ok((sql.into(), StatementDesc::default()))
    }

    async fn bind(&mut self, st: &String, _: Params<'_>, _: &[Format]) -> Result<Portal, PgError> {
        self.query(st).await
    }

    async fn next(
        &mut self,
        p: &mut Portal,
        _: u64,
        out: &mut Output<'_>,
    ) -> Result<Progress, PgError> {
        if p.all_read {
            let read = p.read.take().unwrap();
            p.all_read = false;
            out.complete("COPY", Some(read.len() as u64));
        } else if p.rest.remove(0) == "in" {
            p.read = Some(Vec::new());
            out.copy_in(Format::Text, 2);
            return Ok(Progress::CopyIn);
        } else {
            out.copy_out(Format::Binary, 1);
            out.copy_data(b"x\n");
            out.copy_data(b"");
            out.copy_done();
            out.complete("COPY", Some(2));
        }
        Ok(match p.rest.is_empty() {
            true => Progress::Done,
            false => Progress::More,
        })
    }

    async fn copy_data(
        &mut self,
        p: &mut Portal,
        data: &[u8],
        out: &mut Output<'_>,
    ) -> Result<(), PgError> {
        if data == b"bad" {
            return Err(refuse("a bad row"));
        }
        if data == b"odd" {
            out.notice(&PgError::new(Severity::Notice, *b"00000", "an odd row"));
        }
        p.read.as_mut().unwrap().extend_from_slice(data);
        Ok(())
    }

    async fn copy_done(&mut self, p: &mut Portal, _: &mut Output<'_>) -> Result<(), PgError> {
        p.all_read = true;
        match p.read.as_ref().unwrap().ends_with(b"late") {
            true => Err(refuse("late")),
            false => Ok(()),
        }
    }

    fn copy_failed(&self, p: &mut Portal, e: PgError) -> PgError {
        e.with_context(format!("after {}", p.read.as_ref().map_or(0, Vec::len)))
    }

    async fn sync(&mut self) -> Result<(), PgError> {
        Ok(())
    }
}

/// Each answer as its tag and, for some, what it says.
fn shown(out: &[u8]) -> String {
    let one = |(tag, body): (u8, &[u8])| match tag {
        b'E' | b'N' => {
            let fields: Vec<_> = body.split(|b| *b == 0).filter(|f| !f.is_empty()).collect();
            let of = |t: u8| {
                let f = fields.iter().find(|f| f[0] == t);
                f.map_or("", |f| std::str::from_utf8(&f[1..]).unwrap())
            };
            format!("{}({} {}|{})", tag as char, of(b'S'), of(b'M'), of(b'W'))
        }
        b'C' | b'd' => format!("{}({})", tag as char, String::from_utf8_lossy(body)),
        b'G' | b'H' => format!("{}{body:?}", tag as char),
        tag => (tag as char).to_string(),
    };
    let all: Vec<String> = messages(out).into_iter().map(one).collect();
    all.join(" ").replace(['\0', '\n'], "")
}

/// Sends `input` in pieces of `size` bytes; returns what was answered and whether the connection
/// went on.
fn sent(input: &[u8], size: usize) -> (String, bool) {
    let mut rng = CountingRandom(1);
    let mut conn: Connection<Copies> = logged_in(&Copies, &mut rng, "postgres", "secret");
    let mut out = Vec::new();
    for piece in input.chunks(size) {
        conn.feed(piece);
        let flow = now(conn.process(&Copies, &mut rng, &mut out)).unwrap();
        if matches!(flow, Flow::Close) {
            return (shown(&out), false);
        }
    }
    (shown(&out), true)
}

fn query(sql: &str) -> Vec<u8> {
    message(b'Q', &[sql.as_bytes(), b"\0"].concat())
}

fn data(all: &[&[u8]]) -> Vec<u8> {
    all.iter().flat_map(|d| message(b'd', d)).collect()
}

/// `Parse`, `Bind` and `Execute` of `sql` as `portal`.
fn execute(sql: &str, portal: &str) -> Vec<u8> {
    let portal = [portal.as_bytes(), b"\0"].concat();
    [
        message(b'P', &[b"\0", sql.as_bytes(), b"\0\0\0"].concat()),
        message(b'B', &[&portal[..], b"\0\0\0\0\0\0\0"].concat()),
        message(b'E', &[&portal[..], b"\0\0\0\0"].concat()),
    ]
    .concat()
}

/// Checks the answer to `input` however it is cut.
fn check(input: &[Vec<u8>], answer: &str, goes_on: bool) {
    let input = input.concat();
    for size in [input.len(), 1, 2, 3, 7] {
        let got = sent(&input, size);
        assert_eq!(got, (answer.to_string(), goes_on), "pieces of {size}");
    }
}

const DONE: u8 = b'c';
const SYNC: u8 = b'S';
const FLUSH: u8 = b'H';

fn bare(tag: u8) -> Vec<u8> {
    message(tag, b"")
}

const ASKED: &str = "G[0, 0, 2, 0, 0, 0, 0]";
const WROTE: &str = "H[1, 0, 1, 0, 1] d(x) d() c C(COPY 2)";

#[test]
fn a_query_reads_rows_and_goes_on() {
    let rows = data(&[b"ab", b"", b"c"]);
    let all = [
        query("in;out;in"),
        rows,
        // Neither ends anything.
        bare(FLUSH),
        bare(SYNC),
        bare(DONE),
        data(&[b"odd"]),
        bare(DONE),
        query("out"),
    ];
    let answer =
        format!("{ASKED} C(COPY 3) {WROTE} {ASKED} N(NOTICE an odd row|) C(COPY 3) Z {WROTE} Z");
    check(&all, &answer, true);
}

#[test]
fn an_error_ends_it_and_what_is_left_is_dropped() {
    let left = data(&[b"x", b"bad"]);
    for (bad, said) in [
        (data(&[b"a", b"bad"]), "E(ERROR a bad row|)"),
        (
            [data(&[b"abc"]), message(b'f', b"no more\0")].concat(),
            "E(ERROR COPY from stdin failed: no more|after 3)",
        ),
        (
            [data(&[b"abc"]), message(b'f', b"no end")].concat(),
            "E(ERROR invalid string in message|after 3)",
        ),
        ([data(&[b"late"]), bare(DONE)].concat(), "E(ERROR late|)"),
    ] {
        // Rows, their end and even a failure are not messages of their own once it is over.
        let all = [
            query("in;out"),
            bad.clone(),
            left.clone(),
            bare(DONE),
            message(b'f', b"x\0"),
            query("out"),
        ];
        check(&all, &format!("{ASKED} {said} Z {WROTE} Z"), true);
        for portal in ["", "p"] {
            let all = [
                execute("in", portal),
                bad.clone(),
                left.clone(),
                bare(DONE),
                query("out"),
                bare(SYNC),
                // Its portal is gone.
                message(b'E', &[portal.as_bytes(), b"\0\0\0\0\0"].concat()),
                bare(SYNC),
            ];
            let e = format!("E(ERROR portal \"{portal}\" does not exist|)");
            check(&all, &format!("1 2 {ASKED} {said} Z {e} Z"), true);
        }
    }
}

#[test]
fn an_execute_reads_rows() {
    for portal in ["", "p"] {
        let all = [
            execute("in", portal),
            data(&[b"a"]),
            bare(SYNC),
            data(&[b"b"]),
            bare(DONE),
            bare(SYNC),
            execute("out", ""),
            bare(SYNC),
        ];
        let answer = format!("1 2 {ASKED} C(COPY 2) Z 1 2 {WROTE} Z");
        check(&all, &answer, true);
    }
}

#[test]
fn any_other_message_ends_the_connection() {
    for start in [query("in"), execute("in", "p")] {
        for other in [b'Q', b'X', b'P', b'z', 0] {
            let all = [start.clone(), data(&[b"abcd"]), message(other, b"")];
            let input = all.concat();
            let (answer, goes_on) = sent(&input, input.len());
            let e = format!(
                "E(ERROR unexpected message type 0x{other:02X} during COPY from stdin|after 4) \
                 E(FATAL terminating connection because protocol synchronization was lost|)"
            );
            assert!(answer.ends_with(&format!("{ASKED} {e}")), "{answer}");
            assert!(!goes_on);
            // The tag alone tells.
            let cut = &input[..input.len() - 4];
            assert_eq!(sent(cut, 1), (answer, false));
        }
    }
}
