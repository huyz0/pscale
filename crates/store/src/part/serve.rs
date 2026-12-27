//! Serves a part of a transaction whose session is on another node.

use std::collections::VecDeque;
use std::pin::pin;

use bytes::Bytes;
use pscale_txn::wire::Wire;
use pscale_txn::{Current, Isolation, SPREAD, Say, Stake, TxnError};

use super::behind::{Heard, Listed};
use super::fragments::Running;
use super::hosted::Hosted;
use super::remote::Pipe;
use super::said::{
    Head, Message, Op, Opening, PART, Point, Rows, ScanOf, Tell, apart, both, put_some,
};
use crate::store::Store;
use crate::{Chunk, Ended, StoreError};

/// The most messages that wait while an operation runs: a session asks for a few at once, and tells
/// of what its next one is to find.
const WAITING: usize = 4_096;
/// And their bytes: twice the longest message.
const WAITING_BYTES: usize = 8 << 20;

impl Store {
    /// Serves the part that `first`, the first message of `pipe`, opens, maybe with the first
    /// operation behind it, until the other end is gone;
    /// then it is rolled back, unless its `COMMIT` was asked for. Asked to prepare by the pipe, it is
    /// the groups' and no longer served, once it need not wait. Another first message ends it at once.
    pub async fn serve_part(&self, first: Bytes, pipe: impl Pipe + 'static) {
        let Some(mut rest) = first.strip_prefix(&[PART]) else {
            return;
        };
        let Some(how) = Opening::take(&mut rest).filter(|o| o.db & SPREAD != 0) else {
            return;
        };
        let mut waiting = VecDeque::new();
        if !rest.is_empty() {
            waiting.push_back(first.slice(first.len() - rest.len()..));
        }
        let of = (how.db, how.group);
        let remembers = how.isolation == Isolation::Serializable && !how.read_only;
        let part = match self.group(how.group) {
            Some(s) => {
                s.settles().await;
                Hosted::open(&s, how)
            }
            None => Err(StoreError::NotServing),
        };
        let mut head = Head {
            n: 0,
            holds: Some(Stake::Nothing),
            failed: None,
        };
        // Goes with the first operation's answer if that is there at once.
        let mut opened;
        let part = match part {
            Ok(part) => {
                opened = Some(answer(&head, |out| part.branch().put(out)));
                part
            }
            Err(e) => {
                head.failed = Some(e);
                pipe.send(answer(&head, |_| {}));
                // Until the session has heard.
                while pipe.recv().await.is_some() {}
                return;
            }
        };
        // Until its locks are gone, which go before it.
        let (pipe, listed) = self.all.parts.list(of.0, pipe);
        let mut served = Served {
            part,
            listed: &listed,
            holds: Some(Stake::Nothing),
            remembers,
            scan: (0, Chunk::new()),
            running: Running::default(),
            posts: 0,
            failed: None,
        };
        loop {
            let m = match waiting.pop_front() {
                Some(m) => m,
                None => {
                    opened.take().into_iter().for_each(|o| pipe.pipe.send(o));
                    let Some(m) = pipe.recv().await else {
                        return;
                    };
                    let (m, next) = apart(m);
                    waiting.extend(next);
                    m
                }
            };
            match Message::decode(&m) {
                Some(Message::Tell(t)) => served.tell(t),
                // What no session says would harm the other transactions here.
                Some(Message::Ask(_, _, op)) if !op.is_of(of) => return,
                Some(Message::Post(_, _, rows)) if !rows.are_of(of.0) => return,
                Some(Message::Post(now, view, rows)) => served.posted((now, view), &rows).await,
                Some(Message::Vote(m)) => {
                    let asks = matches!(m.say, Say::Prepare(_));
                    if m.to != served.part.branch() || !asks {
                        return;
                    }
                    if !served.part.hear(m) {
                        // Nothing more comes. It ends now, and not beside the next one's beginning: of two tasks
                        // to run the runtime wakes a thread for one.
                        pipe.pipe.leave_later();
                        return;
                    }
                }
                Some(Message::Ask(n, now, op)) => {
                    let mut body = Vec::new();
                    let Some(done) = served
                        .unless_cancelled(
                            n,
                            (now, op),
                            &mut body,
                            (&*pipe, &mut opened),
                            &mut waiting,
                        )
                        .await
                    else {
                        return;
                    };
                    // Its rows are the session's now, or nobody's; more may never be asked for.
                    served.scan.1.clear();
                    served.scan.1.pause();
                    let Some(r) = done else {
                        continue;
                    };
                    let head = Head {
                        n,
                        holds: served.holds,
                        failed: r.err(),
                    };
                    let done = answer(&head, |out| out.extend_from_slice(&body));
                    pipe.pipe.send(match opened.take() {
                        Some(o) => both(&o, &done),
                        None => done,
                    });
                }
                None => return,
            }
        }
    }
}

fn answer(head: &Head, body: impl FnOnce(&mut Vec<u8>)) -> Vec<u8> {
    let mut out = Vec::new();
    head.put(&mut out);
    body(&mut out);
    out
}

/// The part, and what is kept of it between operations.
struct Served<'a> {
    part: Hosted,
    listed: &'a Listed<'a>,
    /// What it has to be committed, if that is known.
    holds: Option<Stake>,
    /// Its reads count too.
    remembers: bool,
    /// The scan that went on last, by the session's number, and its last chunk.
    scan: (u64, Chunk),
    /// The fragments that go on.
    running: Running,
    /// How many writes came that nobody waits for.
    posts: u64,
    /// Why one of them failed.
    failed: Option<StoreError>,
}

impl Served<'_> {
    fn tell(&mut self, t: Tell) {
        if let Tell::Leave(id) = t {
            self.running.leave(id);
        }
        if matches!(t, Tell::RollbackTo(_) | Tell::Fail) {
            self.holds = None;
        }
        let back = matches!(t, Tell::RollbackTo(_));
        // The next operation finds a transaction that cannot do what it is told.
        let done = self.part.tell(t);
        if back && done.is_ok() && self.failed.take().is_some() {
            // No savepoint is set in a part that failed, so this one is older than what failed.
            self.part.arrived(self.posts, None);
        }
    }

    /// Runs writes that nobody waits for.
    async fn posted(&mut self, (now, view): (Point, Point), rows: &Rows<'_>) {
        let ops = rows.ops();
        let mut r = self.failed.map_or(Ok(()), Err);
        if r.is_ok() {
            r = self.part.follow(now).await;
        }
        if r.is_ok() {
            let (done, ran) = self.part.run_rows((now, view), ops, 0).await;
            let short = TxnError::SerializationFailure;
            r = ran.and((done == ops.len()).then_some(()).ok_or(short.into()));
        }
        self.failed = r.err();
        if self.failed.is_some() {
            let _ = self.part.tell(Tell::Fail);
        }
        self.posts += 1;
        self.part.arrived(self.posts, self.failed);
    }

    /// Runs operation `n` while it listens for its cancel: none inside if that came, none at all if
    /// the other end is gone.
    async fn unless_cancelled(
        &mut self,
        n: u64,
        (now, op): (Point, Op<'_>),
        body: &mut Vec<u8>,
        (pipe, opened): (&Heard<impl Pipe>, &mut Option<Vec<u8>>),
        waiting: &mut VecDeque<Bytes>,
    ) -> Option<Option<Result<(), StoreError>>> {
        let mut run = pin!(self.run(now, op, body));
        loop {
            let next = async {
                opened.take().into_iter().for_each(|o| pipe.pipe.send(o));
                pipe.recv().await
            };
            tokio::select! {
                biased;
                r = &mut run => return Some(Some(r)),
                m = next => {
                    let (m, next) = apart(m?);
                    let len = m.len() + next.as_ref().map_or(0, Bytes::len);
                    match Message::decode(&m) {
                        Some(Message::Tell(Tell::Cancel(c))) if c == n => return Some(None),
                        Some(Message::Tell(Tell::Cancel(c))) => {
                            // One that has not begun.
                            waiting.retain(|w: &Bytes| {
                                !matches!(Message::decode(w), Some(Message::Ask(n, ..)) if n == c)
                            });
                        }
                        Some(_) if waiting.len() < WAITING
                            && len + waiting.iter().map(Bytes::len).sum::<usize>()
                                <= WAITING_BYTES =>
                        {
                            waiting.push_back(m);
                            waiting.extend(next);
                        }
                        _ => return None,
                    }
                }
            }
        }
    }

    async fn run(&mut self, now: Point, op: Op<'_>, out: &mut Vec<u8>) -> Result<(), StoreError> {
        let known = self.holds.filter(|h| *h == Stake::Writes);
        let reads = matches!(
            op,
            Op::Read(..) | Op::Reads(..) | Op::Few(..) | Op::Latest(_) | Op::Wrote(_) | Op::Scan(_)
        ) || matches!(op, Op::Fragment(_));
        let changes = !reads || self.remembers;
        if changes {
            // Until it is done nobody knows.
            self.holds = known;
        }
        let r = self.operate(now, op, out).await;
        if changes && self.holds.is_none() && r.is_ok() {
            self.holds = self.part.holds().await.ok();
        } else if r.is_err() {
            self.holds = None;
        }
        r
    }

    async fn operate(
        &mut self,
        now: Point,
        op: Op<'_>,
        out: &mut Vec<u8>,
    ) -> Result<(), StoreError> {
        if let Some(e) = self.failed {
            return Err(e);
        }
        let part = &self.part;
        // The others look at no snapshot, and may come before the statement has one.
        if matches!(
            op,
            Op::Read(..) | Op::Reads(..) | Op::Few(..) | Op::LockCurrent(..) | Op::Insert(..)
        ) || matches!(op, Op::Write(..) | Op::Rows(..) | Op::Refer(..))
            || matches!(op, Op::LockRows(..) | Op::Fragment(_))
            || matches!(&op, Op::Scan(s) if s.view.is_some())
        {
            part.follow(now).await?;
        }
        match op {
            Op::Read(view, key) => part.read(view, key, |v| put_row(v, out)).await?,
            Op::Reads(view, keys) => {
                let mut chunk = Chunk::new();
                part.read_many(view, &keys, &mut chunk).await?.put(out);
                chunk.put(out);
            }
            Op::Few(view, ranges) => {
                let mut chunk = Chunk::new();
                part.scan_many(view, &ranges, &mut chunk).await?.put(out);
                chunk.put(out);
            }
            Op::Latest(key) => part.read_latest(key, |v| put_row(v, out)).await?,
            Op::Wrote(key) => part.wrote(key)?.put(out),
            Op::Scan(s) => {
                let chunk = Self::resumed(&mut self.scan, &s);
                part.scan(s.view, (s.start, s.end), chunk).await?;
                chunk.put(out);
            }
            Op::Fragment(piece) => self.running.next(part, (now, piece), out).await?,
            Op::LockObject(key, mode) => part.lock_object(key, mode).await?,
            Op::LockAside(key, mode) => part.lock_object_aside(key, mode).await?,
            Op::TryLock(key, mode) => {
                let mut got = part.try_lock_object(key, mode).await?;
                if !got && self.listed.others_caught_up().await {
                    got = part.try_lock_object(key, mode).await?;
                }
                got.put(out);
            }
            Op::LockNewest(key, mode, row) => {
                let (newest, read) = part.lock_newest((key, mode), now, row).await?;
                newest.put(out);
                read.is_some().put(out);
                if let Some((row, locked)) = read {
                    locked.put(out);
                    put_some(row.as_deref(), out);
                }
            }
            Op::LockCurrent(view, key, mode) => part.lock_current(view, key, mode).await?.put(out),
            Op::Refer(view, key, heap) => part.refer(view, key, heap).await?.put(out),
            Op::Insert(key, value) => part.insert_unique(now, key, value).await?.put(out),
            Op::Write(key, value) => part.write(now, key, value)?,
            Op::Moved(old, new) => part.note_move(old, new)?,
            Op::Rows(view, rows) => {
                let (done, r) = part.run_rows((now, view), rows.ops(), 0).await;
                (done, r.err()).put(out);
            }
            Op::LockRows(view, rows, held, want) => {
                let how = (held, want);
                let mut found = part.lock_rows(view, rows.ops(), how).await?;
                if found.contains(&Current::Held) && self.listed.others_caught_up().await {
                    found = part.lock_rows(view, rows.ops(), how).await?;
                }
                found.put(out);
            }
            Op::Tail(start, end, keys) => part.tail(start, end, keys).await?.put(out),
            Op::Weigh(start, end) => part.weigh(start, end).await.put(out),
            Op::Size(start, end) => part.size(start, end).await?.put(out),
            Op::Holds => part.holds().await?.put(out),
            Op::Late => part.merges_are_late().put(out),
            Op::Commit(others) => {
                let ended: Ended = part.commit(others.into_owned()).await?;
                ended.put(out);
            }
        }
        Ok(())
    }

    /// The chunk to go on with: the last one if it is of this scan, else a new one that begins
    /// after the last key the session had.
    fn resumed<'c>(last: &'c mut (u64, Chunk), s: &ScanOf<'_>) -> &'c mut Chunk {
        if last.0 != s.scan || last.1.after() != s.after {
            *last = (s.scan, s.after.map_or_else(Chunk::new, Chunk::resumed));
        }
        &mut last.1
    }
}

fn put_row(v: Option<&[u8]>, out: &mut Vec<u8>) {
    out.clear();
    put_some(v, out);
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use pscale_txn::{Branch, Isolation, TxnName, View};

    use super::*;
    use crate::part::{Later, Opening};
    use crate::tests::common;
    use crate::{Limits, Settings};

    /// The other end says all of this, and then nothing more.
    struct Says(Mutex<VecDeque<Bytes>>, Arc<Mutex<Vec<Vec<u8>>>>);

    impl Pipe for Says {
        fn send(&self, message: Vec<u8>) {
            self.1.lock().unwrap().push(message);
        }

        fn recv(&self) -> Later<'_, Option<Bytes>> {
            Box::pin(async { self.0.lock().unwrap().pop_front() })
        }

        fn has_news(&self) -> bool {
            true
        }
    }

    /// The part of `db` in the store's group.
    fn opening(group: pscale_txlog::GroupId, db: u64) -> Opening {
        Opening {
            group,
            name: TxnName {
                node: 1,
                start: 1,
                number: 1,
            },
            db,
            isolation: Isolation::ReadCommitted,
            read_only: false,
            limits: Limits::default(),
            saves: vec![],
            pins: vec![],
        }
    }

    fn read(n: usize, key: &[u8]) -> Bytes {
        let now = Point::from(View::at(Default::default(), 0, false));
        Message::Ask(n as u64, now, Op::Latest(key)).encode().into()
    }

    /// How many answers a part of `db` gives to the reads of `keys`, its opening's among them.
    fn answers(db: u64, keys: &[&[u8]]) -> usize {
        let asked = keys.iter().enumerate();
        heard(db, asked.map(|(n, k)| read(n + 1, k)).collect()).len()
    }

    /// What it answers when it hears `said`.
    fn heard(db: u64, said: VecDeque<Bytes>) -> Vec<Vec<u8>> {
        let settings = Settings {
            clock_error: Some(std::time::Duration::from_millis(1)),
            ..Settings::default()
        };
        let store = common::open_with(&common::Disk::default(), settings);
        let how = opening(store.group_id(), db);
        let mut first = vec![PART];
        how.put(&mut first);
        let answers = Arc::<Mutex<Vec<_>>>::default();
        let pipe = Says(Mutex::new(said), Arc::clone(&answers));
        common::run(store.serve_part(first.into(), pipe));
        std::mem::take(&mut *answers.lock().unwrap())
    }

    #[test]
    fn a_part_reads_rows_of_its_own_database_only() {
        let of = |db: u64| [&db.to_be_bytes()[..], b"a"].concat();
        let (ours, theirs) = (of(SPREAD | 9), of(SPREAD | 10));
        assert_eq!(answers(SPREAD | 9, &[&ours, &ours]), 3);
        assert_eq!(answers(SPREAD | 9, &[&ours, &theirs, &ours]), 2);
        // One that lies in one group has no parts.
        assert_eq!(answers(9, &[&of(9)]), 0);
    }

    #[test]
    fn a_part_is_asked_to_prepare_only_by_its_own_name() {
        let db = SPREAD | 9;
        let key = [&db.to_be_bytes()[..], b"a"].concat();
        let opened = heard(db, VecDeque::new());
        let mut b = &opened[0][..];
        let branch = Head::take(&mut b).and_then(|_| Branch::take(&mut b));
        let to = branch.unwrap();
        let mut other = to;
        other.term += 1;
        for (to, say, answers) in [
            (to, Say::Prepare(0), 2),
            (other, Say::Prepare(0), 1),
            (to, Say::Abort, 1),
        ] {
            let from = Branch { group: 77, ..to };
            let vote = Message::Vote(pscale_txn::Message { to, from, db, say });
            let said = [vote.encode().into(), read(1, &key)];
            assert_eq!(heard(db, said.into()).len(), answers, "{say:?}");
        }
    }
}
