//! One node: what it applied of the log, as a host for `maintain`.

use super::*;

#[derive(Default)]
pub(super) struct State {
    pub(super) applied: u64,
    pub(super) term: u64,
    pub(super) parts: Parts,
    pub(super) ledger: Ledger,
    pub(super) view: Option<Arc<View>>,
    pub(super) tenure: Option<Tenure>,
    /// The index of the newest install record applied.
    pub(super) installed_at: u64,
    pub(super) floor: u64,
    pub snaps: Vec<u64>,
    pub(super) due: bool,
    pub(super) random: u128,
    /// Folds of other leaders this node built again and found equal.
    pub(super) rebuilt: usize,
    /// How often it asked for another leader.
    pub(super) gave_way: usize,
}

/// One node: what it applied, and its way to the store.
pub struct Node {
    pub(super) id: usize,
    pub(super) log: Arc<Mutex<Log>>,
    pub(super) state: Mutex<State>,
    pub(super) held: Arc<Held>,
    pub gate: Arc<Gate>,
    pub(super) storage: Storage,
    pub(super) time: Arc<VirtualTime>,
    pub(super) keys: Arc<TestKeys>,
    pub(super) writer: WriterOptions,
}

impl Node {
    pub(super) fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    /// Applies the log to its end.
    pub fn catch_up(&self) {
        let log = self.log.lock().unwrap();
        let mut s = self.state();
        while let Some((term, entry)) = log.entries.get(s.applied as usize) {
            s.applied += 1;
            let index = s.applied;
            if *term > s.term {
                s.term = *term;
                s.ledger.term(*term);
                if let Some(t) = s.tenure.as_ref().filter(|t| t.fence().term < *term) {
                    t.end();
                }
            }
            match entry {
                Entry::Start => {}
                Entry::Rows(rows) => {
                    for (k, t, v) in rows {
                        s.parts.apply(k, ts(*t), v.as_deref()).unwrap();
                        s.floor = s.floor.max(*t);
                    }
                    s.ledger.commit(index);
                }
                Entry::Record(Record::Freeze { base, .. }) => {
                    s.parts.freeze(index);
                    s.ledger.freeze(index, *term, *base);
                }
                Entry::Record(Record::Compact { base, outputs, .. }) => {
                    s.ledger.compact(index, *term, *base, *outputs);
                }
                Entry::Record(Record::Installed(i)) => {
                    self.check_folds(&mut s, &i.folds);
                    s.ledger.installed(i);
                    s.installed_at = index;
                    s.floor = s.floor.max(i.floor.as_u64());
                    Self::trim(&mut s);
                }
            }
        }
    }

    /// Builds each fold this node still holds the rows of, and compares contents.
    fn check_folds(&self, s: &mut State, folds: &[Fold]) {
        for f in folds {
            let Some(p) = (s.parts.frozen().iter()).find(|p| p.index() == f.freeze_index) else {
                continue;
            };
            let built = |o: &WriterOptions| flush(p.table(), f.id, o, NoZones, &*self.keys);
            // A leader whose files fail on every node writes them without what may be at fault.
            let plain = WriterOptions {
                codec: pscale_sst::codec::Codec::None,
                head_tables: false,
                ..self.writer.clone()
            };
            let ours = [&self.writer, &plain].map(|o| built(o).unwrap().digest);
            assert!(ours.contains(&f.digest), "freeze {}", f.freeze_index);
            s.rebuilt += 1;
        }
    }

    /// Drops the frozen parts the files hold: on a leader its own files, above every snapshot.
    fn trim(s: &mut State) {
        let seen = s.view.as_ref().map_or(0, |v| v.manifest().freeze_index);
        let (through, pinned) = if s.tenure.as_ref().is_some_and(|t| !t.is_over()) {
            (seen, s.snaps.iter().min().map(|&t| ts(t)))
        } else {
            (seen.max(s.ledger.folded()), None)
        };
        drop(s.parts.take_covered(through, pinned));
    }

    fn append(&self, tenure: &Tenure, record: Record) -> Result<(), FoldError> {
        {
            let mut log = self.log.lock().unwrap();
            if tenure.is_over() || tenure.fence().term != log.term {
                return Err(FoldError::Over);
            }
            // Every record goes through its bytes.
            let mut b = Vec::new();
            record.encode(&mut b);
            let record = Record::decode(&b).unwrap();
            let term = log.term;
            log.entries.push((term, Entry::Record(record)));
        }
        self.catch_up();
        Ok(())
    }

    pub fn hold(&self, snapshot: u64) {
        self.state().snaps.push(snapshot);
    }

    pub fn release(&self) {
        let s = &mut *self.state();
        s.snaps.clear();
        Self::trim(s);
    }

    pub fn view(&self) -> Option<Arc<View>> {
        self.state().view.clone()
    }

    pub fn frozen(&self) -> usize {
        self.state().parts.frozen().len()
    }

    pub fn rebuilt(&self) -> usize {
        self.state().rebuilt
    }

    pub fn gave_way(&self) -> usize {
        self.state().gave_way
    }

    pub fn ledger(&self) -> Ledger {
        self.state().ledger.clone()
    }

    /// What a transaction at `s` reads on this node, for each of `keys`.
    pub async fn read(&self, keys: &[Vec<u8>], s: u64) -> BTreeMap<Vec<u8>, Vec<u8>> {
        let mut out = BTreeMap::new();
        for k in keys {
            let (memory, view) = {
                let st = self.state();
                let m = st.parts.get(k, ts(s)).map(|v| v.value.map(<[u8]>::to_vec));
                (m, st.view.clone())
            };
            let value = match (memory, view) {
                (Some(v), _) => v,
                (None, None) => None,
                (None, Some(view)) => {
                    let found = view.get(k, ts(s)).await.unwrap();
                    found.and_then(|f| f.value).map(|v| v.to_vec())
                }
            };
            if let Some(v) = value {
                out.insert(k.clone(), v);
            }
        }
        out
    }
}

impl Host for Node {
    fn due(&self) -> bool {
        let s = self.state();
        s.due && s.parts.active().versions() > 0
    }

    fn work(&self) -> Work {
        let s = self.state();
        Work {
            frozen: s.parts.frozen().to_vec(),
            claims: s.ledger.claims().cloned().collect(),
            folded: s.ledger.folded(),
            known: s.ledger.known(1),
            oldest: s.snaps.iter().min().map(|&t| ts(t)),
            now: Timestamp::from_parts(self.time.now().as_nanos() / 1000, 0),
        }
    }

    fn random(&self) -> u128 {
        let mut s = self.state();
        s.random += 1;
        (self.id as u128) << 100 | (s.term as u128) << 64 | s.random
    }

    async fn log(&self, tenure: &Tenure, record: Record) -> Result<(), FoldError> {
        self.append(tenure, record)
    }

    async fn installed(
        &self,
        tenure: &Tenure,
        freeze_index: u64,
        folds: Vec<Fold>,
        settled: u64,
    ) -> Result<(), FoldError> {
        let (floor, needs, purge) = {
            let s = self.state();
            let holds = s.ledger.holds().unwrap_or(u64::MAX);
            let needs = s.ledger.needs_after(freeze_index).unwrap_or(u64::MAX);
            (ts(s.floor), needs, holds.min(s.installed_at))
        };
        self.append(
            tenure,
            Record::Installed(Installed {
                bucket: BUCKET,
                freeze_index,
                folds,
                floor,
                settled,
                needs,
                purge,
            }),
        )?;
        self.log.lock().unwrap().first = purge.max(1);
        Ok(())
    }

    fn give_way(&self, tenure: &Tenure) {
        assert!(!tenure.is_over());
        self.state().gave_way += 1;
    }

    fn show(&self, _: &Tenure, view: Option<Arc<View>>) {
        let s = &mut *self.state();
        if s.tenure.as_ref().is_some_and(|t| !t.is_over()) {
            s.view = view;
            Self::trim(s);
        }
    }
}
