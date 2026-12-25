//! One statement of a client: a read, a scan, a lock or a write.

use super::*;

impl Client {
    /// One statement about key `k`, or its database.
    pub async fn act(
        &mut self,
        t: &mut Txn,
        view: Snapshot,
        k: u8,
        new: u64,
        read_only: bool,
    ) -> Result<(), Gone> {
        let locks = {
            let s = self.p.state();
            s.rest.is_some() || s.error.is_some()
        };
        if locks && !read_only && self.rng.chance(0.2) {
            let mode = [LockMode::KeyShare, LockMode::Share][self.rng.below(2) as usize];
            let key = key(k);
            let lock = |e: &mut Engine, id| {
                let step = e.lock_row(id, &key, mode, WaitPolicy::Block)?;
                Ok(step.map(Memory::Has))
            };
            self.ask(lock).await?;
            self.locked = true;
            return Ok(());
        }
        match self.rng.below(14) {
            0..5 => {
                let v = self.read(view, k).await?;
                match t.writes.get(&k) {
                    Some(own) => assert_eq!(v, *own, "its own write"),
                    None => t.reads.push((view.ts(), k, v)),
                }
            }
            5..7 => {
                let db = db_of(k);
                let mut rows = self.scan(view, db).await?;
                let own = t.writes.iter().filter(|(k, _)| db_of(**k) == db);
                for (k, own) in own {
                    assert_eq!(rows.remove(k), *own, "its own write");
                }
                let others = (0..KEYS).filter(|k| db_of(*k) == db && !t.writes.contains_key(k));
                let others: Vec<u8> = others.collect();
                t.reads
                    .extend(others.iter().map(|k| (view.ts(), *k, rows.get(k).copied())));
            }
            _ if read_only => {}
            10..12 => self.update(t, view, k, new).await?,
            12.. => self.insert(t, k, new).await?,
            w => {
                let new = (w < 9).then_some(new);
                let (key, v) = (key(k), new.map(value));
                let write = |e: &mut Engine, id| {
                    let step = e.write(id, &key, v.as_deref(), false)?;
                    Ok(step.map(Memory::Has))
                };
                self.ask(write).await?;
                t.writes.insert(k, new);
            }
        }
        Ok(())
    }

    /// Changes the row `view` sees under `k`, if any, where it is now.
    async fn update(&self, t: &mut Txn, view: Snapshot, k: u8, new: u64) -> Result<(), Gone> {
        let seen = self.read(view, k).await?;
        if !t.writes.contains_key(&k) {
            t.reads.push((view.ts(), k, seen));
        }
        if seen.is_none() {
            return Ok(());
        }
        let (key, v) = (key(k), value(new));
        let lock = |e: &mut Engine, id| {
            let step = e.lock_current(id, view, &key, LockMode::NoKeyUpdate)?;
            Ok(step.map(Memory::Has))
        };
        match self.ask(lock).await? {
            Memory::Has(Current::Same | Current::Changed(_)) => {}
            _ => return Ok(()),
        }
        let write = |e: &mut Engine, id| Ok(e.write(id, &key, Some(&v), false)?.map(Memory::Has));
        self.ask(write).await?;
        t.writes.insert(k, Some(new));
        Ok(())
    }

    /// Inserts a row under `k` if there is none.
    async fn insert(&self, t: &mut Txn, k: u8, new: u64) -> Result<(), Gone> {
        let (key, v) = (key(k), value(new));
        let mut known = None;
        for _ in 0..PATIENCE {
            let insert = |e: &mut Engine, id| e.insert_unique(id, &key, &v, known.as_ref());
            match self.ask(insert).await? {
                Memory::Has(Insert::Inserted) => {
                    if !t.writes.contains_key(&k) {
                        t.inserts.insert(k);
                    }
                    t.writes.insert(k, Some(new));
                    return Ok(());
                }
                Memory::Has(Insert::Exists) => {
                    let own = t.writes.get(&k);
                    assert!(own.is_none_or(Option::is_some), "it deleted it itself");
                    return Ok(());
                }
                Memory::Below(b) => {
                    let files = b.files.expect("asked until known");
                    let found = self.p.files[&b.bucket].get(&files, &key, b.ts).await?;
                    let value = found.and_then(|f| f.value).map(|v| v.to_vec());
                    known = Some(Known { files, value });
                }
            }
        }
        Err(Gone)
    }
}
