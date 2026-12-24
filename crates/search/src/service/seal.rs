//! What a fold takes of its bucket's indexes.

use std::collections::BTreeMap;
use std::sync::Arc;

use futures_util::FutureExt;
use futures_util::stream::{self, StreamExt};
use pscale_bucket::{Frozen, Manifest, Taken};
use pscale_fold::indexes::Sealed;

use super::open::apply;
use super::part::Part;
use super::{Edit, Wanted};
use crate::index::Result;
use crate::open::keep;
use crate::set::{Index, IndexKey, State};
use crate::{Files, IndexSet, PackRef, PackWriter, Seal, SearchIndex};

/// The closed indexes that a fold opens at once. It seals one after another.
const AT_ONCE: usize = 8;

/// An index that has the part, and what has to live as long.
type Ready = (Arc<SearchIndex>, Option<Arc<Files>>);

fn nothing(set: &IndexSet, index: &Index, to: u64) -> Seal {
    Seal {
        build: index.build,
        log: set.log(),
        from: index.reached,
        to,
        ..Seal::default()
    }
}

impl Part {
    /// The index `key` with all that `part` has for it.
    async fn ready(
        &self,
        set: &IndexSet,
        key: IndexKey,
        wanted: &Wanted,
        part: &Frozen,
    ) -> Result<Ready> {
        if let Some(slot) = self.slot(key) {
            let mut open = slot.open.lock().await;
            if let Some(o) = open.take().filter(|o| o.serves(wanted))
                && let Ok(o) = o.follow(&self.node, set).await
            {
                return Ok((Arc::clone(&open.insert(o).index), None));
            }
        }
        let (files, index) = self.node.load(set, key, wanted).await?;
        apply(&index, &*wanted.read, &Taken::of(part, &wanted.range))?;
        Ok((Arc::new(index), Some(files)))
    }

    /// What the indexes of `set`, which has all the folds before, have to give for `part`.
    pub(super) async fn seals(
        &self,
        set: &IndexSet,
        part: &Frozen,
        pack: &mut PackWriter<'_>,
    ) -> BTreeMap<IndexKey, Seal> {
        let wanted = self.node.definitions.of(self.bucket);
        let to = part.index();
        let mut seals = BTreeMap::new();
        let mut changed = Vec::new();
        for (&key, index) in set.indexes() {
            let wanted = wanted.get(&key);
            let wanted = wanted.filter(|w| w.version == index.definition);
            let Some(wanted) = wanted.filter(|_| index.state != State::Invalid && !index.behind)
            else {
                continue;
            };
            if part.has(&wanted.range) {
                changed.push((key, wanted));
            } else {
                seals.insert(key, nothing(set, index, to));
            }
        }
        let mut opening = Vec::with_capacity(changed.len());
        for (key, wanted) in changed {
            let ready = self.ready(set, key, wanted, part);
            opening.push(ready.map(move |ready| (key, ready)));
        }
        let mut ready = stream::iter(opening).buffered(AT_ONCE);
        while let Some((key, ready)) = ready.next().await {
            // Without a seal it is behind: a later turn sees to that.
            let Ok((index, _files)) = ready else {
                continue;
            };
            // Whoever reads at an old snapshot may want every version.
            let sealed = index.seal(to, 0).and_then(|()| index.add_to(pack, to));
            if let Ok(seal) = sealed {
                seals.insert(key, seal);
            }
        }
        seals
    }

    pub(super) async fn seal(
        self: &Arc<Self>,
        now: &Manifest,
        part: &Frozen,
        name: u128,
    ) -> Sealed {
        let set = now.search.as_ref();
        let set = set.and_then(|s| self.node.decode(self.bucket, s).ok());
        // A fold that went by without the indexes: they all lack what it had.
        let set = set.filter(|s| s.position() == now.freeze_index);
        let name = PackRef {
            bucket: self.bucket,
            id: name,
        };
        let keys = Arc::clone(&self.node.keys);
        let mut pack =
            PackWriter::new(name, &*keys, Vec::new()).with_whole_max(self.node.settings.whole_max);
        let seals = match &set {
            Some(set) => self.seals(set, part, &mut pack).await,
            None => BTreeMap::new(),
        };
        let pack = pack.finish().map(|pack| {
            let placed = seals.values().flat_map(|s| {
                let merged = s.merge.iter().map(|m| m.merged.at);
                merged.chain(s.segments.iter().map(|s| s.at))
            });
            let placed: Vec<_> = placed.collect();
            keep(&self.node.cache, &pack, &placed);
            pack.object
        });
        let before = now.freeze_index;
        let edit = move |set: &mut IndexSet, at: u64| {
            let seals = if set.position() == before {
                seals.clone()
            } else {
                BTreeMap::new()
            };
            set.fold(at, seals).map(drop)
        };
        Sealed {
            pack,
            change: Edit::of(self, edit),
        }
    }
}
