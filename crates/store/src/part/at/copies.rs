//! Rows that have a copy in every group (decision OQ-103). A write goes to all copies and commits in all at
//! one time, so a read may take any. Who locks a row for itself locks every copy, who shares it only one: two
//! that exclude each other meet at some copy.

use std::collections::BTreeSet;
use std::pin::Pin;

use futures_util::future::try_join_all;
use pscale_txlog::GroupId;
use pscale_txn::{Current, IfHeld, Insert, LockMode, RowOp, RowOps, TxnError, View};

use super::At;
use crate::{ROUNDS, Round, StoreError, Txn};

/// The operations here are made of those of single copies, and those begin with these.
type Boxed<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// A row, by its place among those asked for, of which another transaction has the copy at a place.
struct Held {
    copy: usize,
    row: usize,
}

/// What a list of operations locks for itself: rows, and other keys.
#[derive(Default)]
struct Locks {
    rows: RowOps,
    objects: RowOps,
}

fn is_shared(mode: LockMode) -> bool {
    matches!(mode, LockMode::KeyShare | LockMode::Share)
}

impl Txn {
    /// [`Txn::at`] of rows that have a copy in each of `groups`; a write takes them in this order. It locks
    /// `beside` in each group but the first, where the caller has it: a transaction that committed is over
    /// there at once and elsewhere soon after, and who changes all rows of a table waits for that.
    pub async fn at_all(
        &self,
        groups: &[GroupId],
        beside: impl FnOnce() -> Vec<u8>,
    ) -> Result<At<'_>, StoreError> {
        if let [group] = groups {
            return self.at(*group).await;
        }
        let mut copies = Vec::with_capacity(groups.len());
        for group in groups {
            copies.push(self.at(*group).await?);
        }
        let first = copies.first().ok_or(TxnError::NoSuchTxn)?;
        let (txn, part) = (first.txn, first.part.clone());
        Ok(At {
            txn,
            part,
            copies,
            beside: beside(),
        })
    }
}

impl At<'_> {
    /// [`At::write`].
    pub(super) fn write_in_all<'a>(
        &'a self,
        key: &'a [u8],
        value: Option<&'a [u8]>,
    ) -> Boxed<'a, Result<(), StoreError>> {
        Box::pin(async move {
            let (first, others) = self.first();
            first.write(key, value).await?;
            let rest = others.iter().map(async |at| {
                at.lock_beside(&self.beside).await?;
                at.write(key, value).await
            });
            try_join_all(rest).await?;
            Ok(())
        })
    }

    /// [`At::note_move`].
    pub(super) fn note_move_in_all<'a>(
        &'a self,
        old: &'a [u8],
        new: &'a [u8],
    ) -> Boxed<'a, Result<(), StoreError>> {
        Box::pin(async move {
            try_join_all(self.copies.iter().map(|at| at.note_move(old, new))).await?;
            Ok(())
        })
    }

    async fn lock_beside(&self, key: &[u8]) -> Result<(), StoreError> {
        match key.is_empty() {
            true => Ok(()),
            false => self.lock_object(key, LockMode::Share).await,
        }
    }

    /// Copies that do not agree: a group whose leader changed meanwhile has lost what this transaction did, which
    /// goes no further.
    fn unlike(&self) -> StoreError {
        let failed = self.txn.fail_statement();
        failed
            .err()
            .unwrap_or(TxnError::SerializationFailure.into())
    }

    fn first(&self) -> (&Self, &[Self]) {
        self.copies.split_first().unwrap_or((self, &[]))
    }

    /// [`At::lock_object`].
    pub(super) fn lock_object_in_all<'a>(
        &'a self,
        key: &'a [u8],
        mode: LockMode,
    ) -> Boxed<'a, Result<(), StoreError>> {
        Box::pin(async move {
            if is_shared(mode) {
                return Box::pin(self.first().0.lock_object(key, mode)).await;
            }
            let mut locks = Locks::default();
            locks.objects.push(RowOp::Object(key, mode));
            self.lock(None, &locks).await?;
            Ok(())
        })
    }

    /// [`At::lock_current`].
    pub(super) fn lock_current_in_all<'a>(
        &'a self,
        view: View,
        key: &'a [u8],
        mode: LockMode,
    ) -> Boxed<'a, Result<Current, StoreError>> {
        Box::pin(async move {
            if is_shared(mode) {
                return Box::pin(self.first().0.lock_current(view, key, mode)).await;
            }
            let mut locks = Locks::default();
            locks.rows.push(RowOp::Lock(key, mode));
            let found = self.lock(Some(view), &locks).await?;
            found.into_iter().next().ok_or_else(|| self.unlike())
        })
    }

    /// [`At::insert_unique`]. Who else inserts the key waits at the first copy.
    pub(super) fn insert_in_all<'a>(
        &'a self,
        key: &'a [u8],
        value: &'a [u8],
    ) -> Boxed<'a, Result<Insert, StoreError>> {
        Box::pin(async move {
            let (first, others) = self.first();
            let there = Box::pin(first.insert_unique(key, value)).await?;
            if there != Insert::Inserted {
                return Ok(there);
            }
            let rest = others.iter().map(async |at| {
                at.lock_beside(&self.beside).await?;
                at.insert_unique(key, value).await
            });
            let rest = try_join_all(rest).await?;
            match rest.iter().all(|r| *r == Insert::Inserted) {
                true => Ok(there),
                false => Err(self.unlike()),
            }
        })
    }

    /// [`At::run_rows`]: with the locks of all copies it does what the operations ask for at the first,
    /// which tells how far it comes, and then the same at the others.
    pub(super) fn run_in_all<'a>(
        &'a self,
        view: View,
        ops: &'a RowOps,
        from: usize,
    ) -> Boxed<'a, (usize, Result<(), StoreError>)> {
        Box::pin(async move {
            let end = match self.seen_up_to(view, ops, from).await {
                Ok(end) => end,
                Err(e) => return (from, Err(e)),
            };
            let mut locks = Locks::default();
            let mut first_lock = from;
            for at in from..end {
                match ops.get(at) {
                    op @ RowOp::Lock(_, mode) if !is_shared(mode) => {
                        if locks.rows.is_empty() {
                            first_lock = at;
                        }
                        locks.rows.push(op);
                    }
                    op @ RowOp::Object(_, mode) if !is_shared(mode) => locks.objects.push(op),
                    _ => {}
                }
            }
            if !(locks.rows.is_empty() && locks.objects.is_empty())
                && let Err(e) = self.lock(Some(view), &locks).await
            {
                return (first_lock, Err(e));
            }
            let (first, others) = self.first();
            let (done, r) = Box::pin(first.run_rows(view, ops, from)).await;
            if r.is_err() {
                return (done, r);
            }
            let mut same = RowOps::default();
            for op in (from..done).map(|at| ops.get(at)) {
                match op {
                    RowOp::Seen(_) | RowOp::There(_) | RowOp::Refer(..) => {}
                    RowOp::Lock(_, mode) | RowOp::Object(_, mode) if is_shared(mode) => {}
                    op => {
                        if same.is_empty() && !self.beside.is_empty() {
                            same.push(RowOp::Object(&self.beside, LockMode::Share));
                        }
                        same.push(op);
                    }
                }
            }
            if same.is_empty() {
                return (done, Ok(()));
            }
            let others = others.iter().map(|at| at.repeat(view, &same));
            match Box::pin(try_join_all(others)).await {
                Ok(_) => (done, Ok(())),
                // Nobody knows how far they came: the last at least is not done.
                Err(e) => (done.saturating_sub(1).max(from), Err(e)),
            }
        })
    }

    /// The place from `from` on of the first operation that is not done because a row is not as it was seen:
    /// what lies behind it is not asked for, and must not lock anything.
    async fn seen_up_to(&self, view: View, ops: &RowOps, from: usize) -> Result<usize, StoreError> {
        let mut places = Vec::new();
        let mut seen = RowOps::default();
        for at in from..ops.len() {
            if let op @ RowOp::Seen(_) = ops.get(at) {
                places.push(at);
                seen.push(op);
            }
        }
        if places.is_empty() {
            return Ok(ops.len());
        }
        let (done, r) = self.first().0.run_rows(view, &seen, 0).await;
        r?;
        Ok(places.get(done).copied().unwrap_or(ops.len()))
    }

    /// Runs `ops` as they went at the first copy. Nobody can be in the way for long: they would have been
    /// there too.
    async fn repeat(&self, view: View, ops: &RowOps) -> Result<(), StoreError> {
        let mut from = 0;
        loop {
            let (done, r) = self.run_rows(view, ops, from).await;
            r?;
            if done >= ops.len() {
                return Ok(());
            }
            let same = match ops.get(done) {
                RowOp::Lock(key, mode) => {
                    self.lock_current(view, key, mode).await? == Current::Same
                }
                RowOp::Object(key, mode) => {
                    self.lock_object(key, mode).await?;
                    true
                }
                RowOp::Insert(key, value) => {
                    self.insert_unique(key, value).await? == Insert::Inserted
                }
                _ => false,
            };
            if !same {
                return Err(self.unlike());
            }
            from = done + 1;
        }
    }

    /// Takes all `locks` and tells what became of the rows, which need a view. While it waits for one it has none of the
    /// others, but for those from before: a check of a foreign key may have the row at one copy, and its
    /// transaction go on to write it.
    async fn lock(&self, view: Option<View>, locks: &Locks) -> Result<Vec<Current>, StoreError> {
        let all = locks.rows.len();
        let mut held: Option<Held> = None;
        for _ in 0..ROUNDS {
            let round = Round::begin(self.txn)?;
            if let Some(Held { copy, row }) = held {
                let op = match row.checked_sub(all) {
                    None => locks.rows.get(row),
                    Some(at) => locks.objects.get(at),
                };
                let (key, mode) = op.lock().ok_or_else(|| self.unlike())?;
                Box::pin(self.copies[copy].lock_object_aside(key, mode)).await?;
            }
            match Box::pin(self.try_locks(view, locks)).await? {
                Ok(found) => {
                    round.end(true)?;
                    return Ok(found);
                }
                Err(other) => held = Some(other),
            }
            round.end(false)?;
        }
        // In its turn at each, with what it has.
        let mut found = None;
        for at in &self.copies {
            let mut now = Vec::new();
            if let Some(view) = view {
                now = Box::pin(at.lock_rows(view, &locks.rows, (IfHeld::Wait, all))).await?;
            }
            if found.get_or_insert_with(|| now.clone()) != &now {
                return Err(self.unlike());
            }
            for op in 0..locks.objects.len() {
                if let Some((key, mode)) = locks.objects.get(op).lock() {
                    Box::pin(at.lock_object(key, mode)).await?;
                }
            }
        }
        Ok(found.unwrap_or_default())
    }

    /// The same without waiting; or who has to be waited for.
    async fn try_locks(
        &self,
        view: Option<View>,
        locks: &Locks,
    ) -> Result<Result<Vec<Current>, Held>, StoreError> {
        let (first, others) = self.first();
        let found = match first.try_copy(view, locks).await? {
            Ok(found) => found,
            Err(row) => return Ok(Err(Held { copy: 0, row })),
        };
        let asked = others.iter().map(|at| at.try_copy(view, locks));
        for (at, there) in try_join_all(asked).await?.into_iter().enumerate() {
            match there {
                Err(row) => return Ok(Err(Held { copy: at + 1, row })),
                Ok(there) if there != found => {
                    return Err(self.unlike());
                }
                Ok(_) => {}
            }
        }
        Ok(Ok(found))
    }

    /// The same at one copy: which lock another transaction has, the rows' counted first.
    async fn try_copy(
        &self,
        view: Option<View>,
        locks: &Locks,
    ) -> Result<Result<Vec<Current>, usize>, StoreError> {
        let Some(view) = view else {
            for at in 0..locks.objects.len() {
                if let Some((key, mode)) = locks.objects.get(at).lock()
                    && !self.try_lock_object(key, mode).await?
                {
                    return Ok(Err(locks.rows.len() + at));
                }
            }
            return Ok(Ok(Vec::new()));
        };
        let mut found = Vec::new();
        if !locks.rows.is_empty() {
            let how = (IfHeld::Stop, locks.rows.len());
            found = self.lock_rows(view, &locks.rows, how).await?;
            if found.last() == Some(&Current::Held) {
                return Ok(Err(found.len() - 1));
            }
        }
        if !locks.objects.is_empty() {
            let (done, r) = self.run_rows(view, &locks.objects, 0).await;
            r?;
            if done < locks.objects.len() {
                return Ok(Err(locks.rows.len() + done));
            }
        }
        Ok(Ok(found))
    }

    /// [`At::lock_rows`]: a row is locked only if each copy of it is.
    /// Where another's lock stops it none may be: the statement fails for that.
    pub(super) fn lock_in_all<'a>(
        &'a self,
        view: View,
        ops: &'a RowOps,
        (held, want): (IfHeld, usize),
    ) -> Boxed<'a, Result<Vec<Current>, StoreError>> {
        Box::pin(async move {
            let (first, others) = self.first();
            let all = (0..ops.len()).map(|at| ops.get(at));
            if all
                .clone()
                .filter_map(|op| op.lock())
                .all(|l| is_shared(l.1))
            {
                return Box::pin(first.lock_rows(view, ops, (held, want))).await;
            }
            if held == IfHeld::Wait {
                let (mut found, mut left) = (Vec::with_capacity(ops.len()), want);
                while left > 0 && found.len() < ops.len() {
                    let mut locks = Locks::default();
                    let some = all.clone().skip(found.len()).take(left);
                    some.for_each(|op| locks.rows.push(op));
                    let more = self.lock(Some(view), &locks).await?;
                    left -= more.iter().filter(|now| now.is_locked()).count();
                    found.extend(more);
                }
                return Ok(found);
            }
            // Those of which another transaction has a copy.
            let mut passed = BTreeSet::new();
            loop {
                let round = Round::begin(self.txn)?;
                let mut some = RowOps::default();
                let of: Vec<usize> = (0..ops.len()).filter(|at| !passed.contains(at)).collect();
                of.iter().for_each(|at| some.push(ops.get(*at)));
                let mut found = Box::pin(first.lock_rows(view, &some, (held, want))).await?;
                let mut locked = RowOps::default();
                let mut places = Vec::new();
                for (at, _) in found.iter().enumerate().filter(|(_, now)| now.is_locked()) {
                    locked.push(some.get(at));
                    places.push(at);
                }
                let asked = { others.iter() }
                    .filter(|_| !places.is_empty())
                    .map(|at| at.lock_rows(view, &locked, (IfHeld::Skip, usize::MAX)));
                let mut missed = BTreeSet::new();
                for there in Box::pin(try_join_all(asked)).await? {
                    for (now, place) in there.iter().zip(&places) {
                        match now {
                            Current::Held => _ = missed.insert(*place),
                            now if *now != found[*place] => return Err(self.unlike()),
                            _ => {}
                        }
                    }
                }
                if let (IfHeld::Stop, Some(at)) = (held, missed.first()) {
                    found.truncate(*at);
                    found.push(Current::Held);
                    round.end(false)?;
                    return Ok(found);
                }
                if missed.is_empty() {
                    round.end(true)?;
                    return Ok(merged(found, &of, &passed));
                }
                round.end(false)?;
                passed.extend(missed.iter().map(|place| of[*place]));
            }
        })
    }
}

/// What was `found` of the rows at the places `of`, with those `passed` between them.
fn merged(found: Vec<Current>, of: &[usize], passed: &BTreeSet<usize>) -> Vec<Current> {
    let ended = found.len() < of.len();
    let mut all = Vec::with_capacity(found.len() + passed.len());
    for (now, at) in found.into_iter().zip(of) {
        all.resize(*at, Current::Held);
        all.push(now);
    }
    if !ended {
        all.resize(of.len() + passed.len(), Current::Held);
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_that_were_passed_are_told_in_their_places() {
        let of = [1, 2, 4];
        let passed = BTreeSet::from([0, 3, 5]);
        let (same, held) = (Current::Same, Current::Held);
        let gone = Current::Deleted;
        let all = |n: usize| {
            merged(
                vec![same.clone(), gone.clone(), same.clone()][..n].to_vec(),
                &of,
                &passed,
            )
        };
        let told = [&held, &same, &gone, &held, &same, &held].map(Clone::clone);
        assert_eq!(all(3), told);
        // It had as many as it wants and did not come to the others.
        assert_eq!(all(2), told[..3]);
        assert_eq!(all(0), []);
    }
}
