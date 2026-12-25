//! A compaction's manifest edit (decision OQ-54): its inputs out, its outputs and pins in,
//! applied to the set as it is at the conditional write, not as the job read it.

use super::{SstEntry, SstSet};
use crate::error::{Error, Result};

impl SstSet {
    /// Replaces `inputs` by `outputs`, and adds `pins` (the parts of inputs a revoked database
    /// keeps live). Every SST added since the job read the set stays. Refused, changing
    /// nothing, when an input is no longer listed (another compaction replaced it), or when L0
    /// outputs would leave out an L0 SST whose seq lies between the L0 inputs' (an L0 output
    /// takes the newest input seq, so a gap would reorder L0).
    pub fn replace(
        &mut self,
        inputs: &[SstEntry],
        outputs: Vec<SstEntry>,
        pins: Vec<SstEntry>,
    ) -> Result<()> {
        let mut taken = vec![false; self.ssts.len()];
        for input in inputs {
            let found = self
                .ssts
                .iter()
                .enumerate()
                .position(|(i, e)| !taken[i] && e == input);
            match found {
                Some(i) => taken[i] = true,
                None => return Err(Error::Stale("an input is no longer in the set")),
            }
        }
        if outputs.iter().any(|o| o.level == 0) {
            let seqs = inputs.iter().filter(|e| e.level == 0).map(|e| e.seq);
            let (lo, hi) = seqs.fold((u64::MAX, 0), |(lo, hi), s| (lo.min(s), hi.max(s)));
            let gap = self
                .ssts
                .iter()
                .zip(&taken)
                .any(|(e, &t)| !t && e.level == 0 && lo < e.seq && e.seq < hi);
            if gap {
                return Err(Error::Stale(
                    "L0 inputs that are not a contiguous run of seq",
                ));
            }
        }
        let mut kept = Vec::with_capacity(self.ssts.len() + outputs.len() + pins.len());
        kept.extend(
            std::mem::take(&mut self.ssts)
                .into_iter()
                .zip(taken)
                .filter_map(|(e, t)| (!t).then_some(e)),
        );
        kept.extend(outputs);
        kept.extend(pins);
        self.ssts = kept;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::codec::Codec;
    use crate::crypt::MAC_LEN;
    use crate::entry::KeyRange;
    use crate::error::Error;
    use crate::manifest::{SstEntry, SstSet};
    use crate::meta::{Counts, DbRow, SstMeta};
    use crate::testkit::TestKeys;

    fn entry(id: u128, level: u8, seq: u64) -> SstEntry {
        let keys = TestKeys::new();
        let meta = SstMeta {
            sst_id: id,
            object_len: 100,
            entries: 1,
            data_bytes: 10,
            min_ts: 1,
            max_ts: 1,
            codec: Codec::Lz4,
            boundary_len: 8,
            db_len: 8,
            prefix_lens: vec![],
            zone_cols: vec![],
            dbs: vec![DbRow {
                db_id: 1,
                key_version: 1,
                data_start: 16,
                data_end: 26,
                meta_start: 26,
                meta_len: 10,
                section_len: 10,
                flags: 0,
                counts: Counts::default(),
                large: None,
            }],
            mac: [0; MAC_LEN],
        };
        SstEntry::new(level, seq, &KeyRange::all(), meta, &keys).unwrap()
    }

    fn ids(set: &SstSet) -> Vec<u128> {
        set.ssts.iter().map(|e| e.id).collect()
    }

    /// AC-107: inputs out, outputs and pins in; an SST folded since the pick stays.
    #[test]
    fn replace_keeps_what_was_added_meanwhile() {
        let mut set = SstSet {
            ssts: vec![entry(1, 1, 0), entry(2, 0, 1), entry(3, 0, 2)],
            ..SstSet::default()
        };
        let inputs = set.ssts.clone();
        set.ssts.push(entry(4, 0, 3)); // a fold after the pick
        let pin = entry(2, 0, 1);
        set.replace(&inputs, vec![entry(9, 1, 0)], vec![pin])
            .unwrap();
        assert_eq!(ids(&set), vec![4, 9, 2]);
    }

    /// AC-107: a second compaction that already replaced an input wins; this edit changes
    /// nothing.
    #[test]
    fn replace_refuses_a_missing_input_and_changes_nothing() {
        let mut set = SstSet {
            ssts: vec![entry(1, 0, 1), entry(2, 0, 2)],
            ..SstSet::default()
        };
        let inputs = set.ssts.clone();
        set.replace(&inputs[..1], vec![entry(7, 0, 1)], vec![])
            .unwrap();
        let before = set.clone();
        assert!(matches!(
            set.replace(&inputs, vec![entry(8, 0, 2)], vec![]),
            Err(Error::Stale(_))
        ));
        assert_eq!(set, before);
    }

    /// AC-107: an L0 output may not jump an L0 SST it leaves out; L0 into the run may.
    #[test]
    fn l0_outputs_need_a_contiguous_run_of_seq() {
        let mut set = SstSet {
            ssts: vec![entry(1, 0, 1), entry(2, 0, 2), entry(3, 0, 3)],
            ..SstSet::default()
        };
        let gap = [set.ssts[0].clone(), set.ssts[2].clone()];
        let before = set.clone();
        assert!(set.replace(&gap, vec![entry(8, 0, 3)], vec![]).is_err());
        assert_eq!(set, before);
        let edge = [set.ssts[0].clone(), set.ssts[1].clone()];
        set.replace(&edge, vec![entry(8, 0, 2)], vec![]).unwrap();
        assert_eq!(ids(&set), vec![3, 8]);
        let mut set = before;
        set.replace(&gap, vec![entry(9, 1, 0)], vec![]).unwrap();
        assert_eq!(ids(&set), vec![2, 9]);
    }

    /// The same SST listed twice (pinned under two clips) is matched entry by entry.
    #[test]
    fn duplicates_are_taken_one_at_a_time() {
        let mut set = SstSet {
            ssts: vec![entry(1, 0, 1), entry(1, 0, 1)],
            ..SstSet::default()
        };
        let one = [set.ssts[0].clone()];
        set.replace(&one, vec![], vec![]).unwrap();
        assert_eq!(ids(&set), vec![1]);
        set.replace(&one, vec![], vec![]).unwrap();
        assert!(set.replace(&one, vec![], vec![]).is_err());
    }
}
