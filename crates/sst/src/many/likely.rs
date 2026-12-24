//! Which of many keys the filters of a file let through.

use super::{AHEAD, Missing, Parts, Want, Within};
use crate::crypt::SectionKind;
use crate::error::Result;
use crate::reader::Sst;
use crate::ribbon::{self, Filter};
use crate::section::filters::Filters;
use crate::source::Sections;

impl Sst<'_> {
    /// The numbers of the `keys` that are `known` to be here or that a filter does not rule out, and
    /// how many keys it looked at: all whose filters fit in `room`. Those that need a filter not at hand go to `cold` if
    /// `missing` says so.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn likely<S: Sections>(
        &self,
        src: &S,
        &Within { row, sec, region }: &Within<'_>,
        (keys, ts): (&[&[u8]], u64),
        known: &[bool],
        room: usize,
        missing: Missing,
        cold: &mut Vec<u32>,
    ) -> Result<(Vec<u32>, usize)> {
        let mut end = keys.len();
        let mut parts = Parts::new(4, room);
        let mut wants: Vec<Want> = Vec::with_capacity(keys.len());
        let mut filters = Filters::new(sec);
        let mut held = Vec::with_capacity(keys.len());
        for (i, key) in keys.iter().enumerate() {
            if !self.clip.contains(key) {
                continue;
            }
            if known.get(i) == Some(&true) {
                held.push(i as u32);
            } else if let Some(h) = filters.find(key)? {
                let Some(want) = parts.want(i as u32, h, h.len, i == 0) else {
                    end = i;
                    break;
                };
                wants.push(want);
            }
        }
        if wants.is_empty() {
            return Ok((held, end));
        }
        let all_asked = held.is_empty();
        if region.is_none() && parts.hit(src) {
            // Not worth a read for keys that no partition reaches.
            parts.keep(&mut wants, |k| {
                let reached = sec.find_index(keys[k as usize], ts)?.is_some();
                if reached && missing == Missing::Leave {
                    cold.push(k);
                }
                Ok(reached && missing == Missing::Read)
            })?;
            if parts.misses() {
                self.fetch(src, row, &mut parts, SectionKind::Filter)
                    .await?;
            }
        }
        let filters = (0..parts.handles.len()).map(|i| Filter::parse(parts.bytes(i, region)?));
        let filters = filters.collect::<Result<Vec<_>>>()?;
        let hashes: Vec<u64> = (wants.iter())
            .map(|w| ribbon::key_hash(keys[w.key as usize]))
            .collect();
        let ask = |i: usize| {
            if let Some(w) = wants.get(i) {
                filters[w.part as usize].prefetch(hashes[i]);
            }
        };
        (0..AHEAD).for_each(ask);
        for (i, w) in wants.iter().enumerate() {
            ask(i + AHEAD);
            if filters[w.part as usize].may_contain(hashes[i]) {
                held.push(w.key);
            }
        }
        if !all_asked {
            held.sort_unstable();
        }
        Ok((held, end))
    }
}
