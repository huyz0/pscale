//! Folds: a frozen part becomes an SST, and what it has for the search indexes a pack.

use std::panic::AssertUnwindSafe;
use std::sync::Arc;

use futures_util::FutureExt;
use futures_util::future::join;
use pscale_bucket::manifest::{MAX_FOLDS, Work};
use pscale_bucket::{Fold, Frozen, Manifest, ManifestError};
use pscale_clock::Timestamp;
use pscale_sst::KeyRange;
use pscale_sst::manifest::SstEntry;
use pscale_sst::zone::ZoneExtractor;

use super::{Folder, refuse, search};
use crate::error::FoldError;
use crate::flush::{Built, flush};
use crate::indexes::Sealed;
use crate::ledger::Claim;
use crate::objects::{Named, put};
use crate::record::{pack_id, sst_id};

/// Packs refused in a row, each beside a file that went through, before a fold goes on without its
/// own, and each later one at once until a pack goes through.
const PACK_TRIES: u32 = 3;

/// What a fold wrote, or is to write.
#[derive(Clone)]
pub(super) struct Fresh {
    /// Its freeze.
    index: u64,
    sst: Built,
    /// Written with as little as can be at fault.
    plain: bool,
    /// The name of the pack, if there is one.
    pack: u128,
    /// None: the set stays where it is, and its position tells that every index lacks the part.
    sealed: Option<Sealed>,
}

impl Fresh {
    fn change(&self, m: &mut Manifest) {
        if let Some(s) = &self.sealed {
            let put = s.pack.iter().map(|_| self.pack).collect();
            // One that names a pack which is not there is not taken.
            let _ = search::apply(m, &*s.change, &put);
        }
    }
}

impl<Z: ZoneExtractor + Clone> Folder<Z> {
    /// Folds `part`, the oldest frozen part the files do not hold, into one L0 file, and settles
    /// `claims`, its own freeze's among them. `installed` is the newest freeze an applied install
    /// record covers. One PUT, one more if search indexes sealed something, and one manifest write;
    /// only a manifest write if another leader folded the part first.
    pub async fn fold(
        &mut self,
        part: &Arc<Frozen>,
        base: u128,
        claims: &[Claim],
        installed: u64,
        now: Timestamp,
    ) -> Result<(), FoldError> {
        self.known.folded = self.known.folded.max(installed);
        self.know().await?;
        let index = part.index();
        if self.freeze_index() < index {
            if self.unreported(installed) >= MAX_FOLDS {
                return Err(ManifestError::TooLarge.into());
            }
            if self.built.as_ref().is_none_or(|b| b.index != index) {
                let term = self.tenure.fence().term;
                let (keys, zones) = (&*self.storage.keys, self.zones.clone());
                let id = sst_id(base, term, 0);
                let mut options = self.settings.flush.clone();
                let plain = self.writes_plain(Work::Fold, now);
                if plain {
                    refuse::plain(&mut options);
                }
                let sst = flush(part.table(), id, &options, zones.clone(), keys);
                let sst = sst.and_then(|b| {
                    if self.settings.read_back {
                        b.check(&zones, keys)?;
                    }
                    Ok(b)
                });
                let sst = match sst {
                    Ok(b) => b,
                    // Its freeze stays open: the next try is under the same name.
                    Err(e) => return Err(self.refused(Work::Fold, plain, e, &[], now).await),
                };
                let pack = pack_id(base, term, 0);
                let sealed = self.seal(part, pack).await;
                self.built = Some(Fresh {
                    index,
                    sst,
                    plain,
                    pack,
                    sealed,
                });
            }
            self.put_built().await?;
        }
        // Kept until it is installed: a try given up half-way is repeated with the same bytes.
        let built = self.built.clone();
        let keys = self.storage.keys.clone();
        self.edit(claims, now, |m| {
            let Some(fresh) = built.as_ref().filter(|_| m.freeze_index < index) else {
                return Ok(());
            };
            let b = &fresh.sst;
            let all = KeyRange::all();
            let e = SstEntry::new(0, m.next_l0, &all, b.meta.clone(), &*keys)?;
            m.set.ssts.push(e);
            m.next_l0 += 1;
            if !fresh.plain {
                m.passed(Work::Fold);
            }
            m.folded_through = m.folded_through.max(part.table().newest().as_u64());
            m.freeze_index = index;
            m.folds.retain(|f| f.freeze_index > installed);
            m.folds.push(Fold {
                freeze_index: index,
                id: b.meta.sst_id,
                digest: b.digest,
            });
            fresh.change(m);
            Ok(())
        })
        .await?;
        self.built = None;
        Ok(())
    }

    async fn seal(&self, part: &Arc<Frozen>, name: u128) -> Option<Sealed> {
        let indexes = self.indexes.as_ref()?;
        let m = self.manifest().filter(|m| m.search.is_some())?;
        let sealing = AssertUnwindSafe(async { indexes.seal(m, part, name).await });
        sealing.catch_unwind().await.ok()
    }

    /// PUTs the file and the pack of [`Folder::built`], side by side.
    async fn put_built(&mut self) -> Result<(), FoldError> {
        let built = self.built.as_mut().expect("just built");
        let (blob, tenure, bucket) = (&self.storage.blob, &self.tenure, self.bucket);
        let name = Named::Sst(built.sst.meta.sst_id);
        let object = built.sst.object.clone();
        let pack = built.sealed.as_ref().and_then(|s| s.pack.clone());
        let pack = async {
            match pack {
                Some(p) => {
                    let name = Named::Pack(built.pack);
                    Some(put(blob, tenure, bucket, name, p).await)
                }
                None => None,
            }
        };
        let (sst, pack) = join(put(blob, tenure, bucket, name, object), pack).await;
        sst?;
        match pack {
            None => {}
            Some(Ok(())) => self.packs_refused = 0,
            Some(Err(e)) => {
                tenure.check()?;
                self.packs_refused += 1;
                if self.packs_refused < PACK_TRIES {
                    return Err(e);
                }
                built.sealed = None;
            }
        }
        Ok(())
    }
}
