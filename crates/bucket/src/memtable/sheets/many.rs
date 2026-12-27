//! Many keys at once: as they come from an index, near each other and often in order.

use pscale_clock::Timestamp;

use super::super::tree::Slot;
use super::super::{TOGETHER, VersionRef};
use super::{Held, Sheets};
use crate::sheet::Aim;

/// A sheet this far behind that of the key before is found by looking at each between.
const STEPS: usize = 4;

/// The way from the sheet of one key to that of the next.
struct Walk<'a, 'k> {
    of: &'a Sheets,
    /// The sheet that the last key led to and those that lie beside it.
    beside: &'a [Slot<Held>],
    before: &'k [u8],
    /// The last key begins as all in its sheet do, and so does every key from it to the sheet's last.
    is_like: bool,
}

impl<'a, 'k> Walk<'a, 'k> {
    /// The sheet that does not end below `key`.
    #[inline]
    fn to(&mut self, key: &'k [u8]) -> Option<&'a Held> {
        let ahead = match *key >= *self.before {
            true => self.beside.iter().take(STEPS).position(|s| *key <= *s.0),
            false => None,
        };
        if ahead != Some(0) {
            self.is_like = false;
            self.beside = match ahead {
                Some(n) => &self.beside[n..],
                None => self.of.by_last.beside_from(key),
            };
        }
        self.before = key;
        self.beside.first().map(|(_, held)| held)
    }

    /// Where to look for `key` in the sheet that [`Walk::to`] said, if any key of it begins as it does.
    #[inline]
    fn aim(&mut self, held: &Held, key: &[u8]) -> Option<Aim> {
        self.is_like = self.is_like || held.sheet.is_like(key);
        self.is_like.then(|| held.sheet.aim(key))
    }
}

impl Sheets {
    /// [`Sheets::get`] of those of `keys` that are not seen yet, all at once, if committed by `ts`. With
    /// `alone` it leaves out those that the tree may have, and says whether there are such.
    pub(in crate::memtable) fn get_many<'a>(
        &'a self,
        keys: &[&[u8]],
        ts: Timestamp,
        seen: &mut [Option<VersionRef<'a>>],
        alone: bool,
    ) -> bool {
        let mut left = false;
        if self.is_empty() {
            return alone;
        }
        for (keys, seen) in keys.chunks(TOGETHER).zip(seen.chunks_mut(TOGETHER)) {
            let mut aims: [Option<(&Held, Aim)>; TOGETHER] = [None; TOGETHER];
            let mut walk = Walk {
                of: self,
                beside: &[],
                before: &[],
                is_like: false,
            };
            for ((aim, key), seen) in aims.iter_mut().zip(keys).zip(&*seen) {
                if seen.is_some() {
                    continue;
                }
                let held = walk.to(key);
                if alone && !held.is_some_and(|held| held.is_alone(key)) {
                    left = true;
                    continue;
                }
                if let Some(held) = held.filter(|held| held.ts <= ts) {
                    *aim = walk.aim(held, key).map(|aim| (held, aim));
                }
            }
            for (held, aim) in aims.iter_mut().flatten() {
                held.sheet.close(aim);
            }
            let found = aims.iter().flatten();
            found.for_each(|(held, aim)| held.sheet.ask(aim));
            for ((aim, key), seen) in aims.iter().zip(keys).zip(seen) {
                if let Some((held, aim)) = aim
                    && let Ok(i) = held.sheet.hit(key, aim)
                {
                    *seen = Some(held.version(i));
                }
            }
        }
        left
    }
}
