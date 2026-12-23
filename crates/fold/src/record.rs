//! The storage path's log records (decision OQ-58): what every node of a group learns about its
//! buckets' files, and which objects a leader may have written.

use pscale_bucket::Fold;
use pscale_clock::Timestamp;
use pscale_crypto::Sha256;

/// The most SSTs one compaction may write.
pub const MAX_OUTPUTS: u32 = 4_096;

/// The id of the `n`-th SST written in `term` under a record's random `base`. As unique as the
/// base, and nameable by every later leader.
pub fn sst_id(base: u128, term: u64, n: u32) -> u128 {
    let mut h = Sha256::new();
    h.update(&base.to_be_bytes());
    h.update(&term.to_be_bytes());
    h.update(&n.to_be_bytes());
    let d = h.finish();
    d[..16].iter().fold(0, |id, &b| id << 8 | u128::from(b))
}

/// The id of the `n`-th pack of search segments written in `term` under a record's random `base`:
/// never an SST's of the same record. Other bytes take another `n`, for the key a pack is sealed
/// under comes from its id.
pub fn pack_id(base: u128, term: u64, n: u32) -> u128 {
    let mut h = Sha256::new();
    h.update(b"search-pack");
    h.update(&base.to_be_bytes());
    h.update(&term.to_be_bytes());
    h.update(&n.to_be_bytes());
    let d = h.finish();
    d[..16].iter().fold(0, |id, &b| id << 8 | u128::from(b))
}

/// What a leader's folds made true, for every node.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Installed {
    /// The bucket.
    pub bucket: u64,
    /// The newest freeze the manifest holds.
    pub freeze_index: u64,
    /// The folds since the record before this one.
    pub folds: Vec<Fold>,
    /// The newest commit timestamp the leader applied: a later leader's clock starts above it.
    pub floor: Timestamp,
    /// The bucket's freezes and compactions logged at or below this index have no object left
    /// that no manifest names.
    pub settled: u64,
    /// The first log index the bucket needs beyond these folds: of a commit they lack, or of a
    /// prepare whose outcome was not known. A node that skipped an entry it may not read learns
    /// here whether the files hold what was in it.
    pub needs: u64,
    /// The log may be purged up to, not including, this index.
    pub purge: u64,
}

/// A record of the storage path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Record {
    /// Cuts the bucket's memory: earlier entries' commits become a frozen part.
    Freeze {
        /// The bucket.
        bucket: u64,
        /// 128 random bits: the SST's id comes from them.
        base: u128,
    },
    /// A compaction is about to write up to `outputs` SSTs.
    Compact {
        /// The bucket.
        bucket: u64,
        /// 128 random bits: the outputs' ids come from them.
        base: u128,
        /// The most outputs it may write, [`MAX_OUTPUTS`] at most.
        outputs: u32,
    },
    /// The manifest holds more.
    Installed(Installed),
}

const FREEZE: u8 = 1;
const COMPACT: u8 = 2;
const INSTALLED: u8 = 3;

struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn take<const N: usize>(&mut self) -> Option<[u8; N]> {
        let (head, rest) = self.0.split_first_chunk::<N>()?;
        self.0 = rest;
        Some(*head)
    }
    fn u32(&mut self) -> Option<u32> {
        self.take().map(u32::from_be_bytes)
    }
    fn u64(&mut self) -> Option<u64> {
        self.take().map(u64::from_be_bytes)
    }
    fn u128(&mut self) -> Option<u128> {
        self.take().map(u128::from_be_bytes)
    }
}

impl Record {
    /// The bucket it is about.
    pub fn bucket(&self) -> u64 {
        match self {
            Record::Freeze { bucket, .. } | Record::Compact { bucket, .. } => *bucket,
            Record::Installed(i) => i.bucket,
        }
    }

    /// Appends the record: its kind, then its fields big-endian.
    pub fn encode(&self, out: &mut Vec<u8>) {
        match self {
            Record::Freeze { bucket, base } => {
                out.push(FREEZE);
                out.extend_from_slice(&bucket.to_be_bytes());
                out.extend_from_slice(&base.to_be_bytes());
            }
            Record::Compact {
                bucket,
                base,
                outputs,
            } => {
                out.push(COMPACT);
                out.extend_from_slice(&bucket.to_be_bytes());
                out.extend_from_slice(&base.to_be_bytes());
                out.extend_from_slice(&outputs.to_be_bytes());
            }
            Record::Installed(i) => {
                out.push(INSTALLED);
                for v in [
                    i.bucket,
                    i.freeze_index,
                    i.floor.as_u64(),
                    i.settled,
                    i.needs,
                    i.purge,
                ] {
                    out.extend_from_slice(&v.to_be_bytes());
                }
                out.extend_from_slice(&(i.folds.len() as u32).to_be_bytes());
                for f in &i.folds {
                    out.extend_from_slice(&f.freeze_index.to_be_bytes());
                    out.extend_from_slice(&f.id.to_be_bytes());
                    out.extend_from_slice(&f.digest);
                }
            }
        }
    }

    /// Reads a record that is all of `bytes`; none if it is not one.
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let mut r = Reader(bytes);
        let [kind] = r.take::<1>()?;
        let bucket = r.u64()?;
        let record = match kind {
            FREEZE => Record::Freeze {
                bucket,
                base: r.u128()?,
            },
            COMPACT => Record::Compact {
                bucket,
                base: r.u128()?,
                outputs: r.u32().filter(|&n| n <= MAX_OUTPUTS)?,
            },
            INSTALLED => {
                let mut i = Installed {
                    bucket,
                    freeze_index: r.u64()?,
                    folds: Vec::new(),
                    floor: Timestamp::from_u64(r.u64()?),
                    settled: r.u64()?,
                    needs: r.u64()?,
                    purge: r.u64()?,
                };
                for _ in 0..r.u32()? {
                    i.folds.push(Fold {
                        freeze_index: r.u64()?,
                        id: r.u128()?,
                        digest: r.take()?,
                    });
                }
                Record::Installed(i)
            }
            _ => return None,
        };
        r.0.is_empty().then_some(record)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_read_back_and_damage_is_refused() {
        let fold = |n: u64| Fold {
            freeze_index: n,
            id: u128::from(n) << 90,
            digest: [n as u8; 32],
        };
        let all = [
            Record::Freeze {
                bucket: 7,
                base: u128::MAX - 3,
            },
            Record::Compact {
                bucket: 8,
                base: 5,
                outputs: 9,
            },
            Record::Installed(Installed {
                bucket: 9,
                freeze_index: 40,
                folds: vec![fold(38), fold(40)],
                floor: Timestamp::from_u64(77),
                settled: 41,
                needs: 42,
                purge: 39,
            }),
        ];
        for (r, bucket) in all.iter().zip(7..) {
            assert_eq!(r.bucket(), bucket);
            let mut b = Vec::new();
            r.encode(&mut b);
            assert_eq!(Record::decode(&b).as_ref(), Some(r));
            for n in 0..b.len() {
                assert_eq!(Record::decode(&b[..n]), None, "cut at {n}");
            }
            b.push(0);
            assert_eq!(Record::decode(&b), None);
            b[0] = 9;
            assert_eq!(Record::decode(&b), None);
        }
        assert_eq!(Record::decode(&[]), None);
        let mut b = Vec::new();
        Record::Compact {
            bucket: 1,
            base: 1,
            outputs: MAX_OUTPUTS + 1,
        }
        .encode(&mut b);
        assert_eq!(Record::decode(&b), None, "more files than a leader claims");
    }

    #[test]
    fn ids_differ_by_base_term_and_number() {
        let ids = [
            sst_id(1, 1, 0),
            sst_id(2, 1, 0),
            sst_id(1, 2, 0),
            sst_id(1, 1, 1),
        ];
        for (i, a) in ids.iter().enumerate() {
            assert!(ids[..i].iter().all(|b| a != b));
            assert!(a >> 64 != 0 && a << 64 != 0, "all 128 bits are used");
        }
        assert_eq!(sst_id(1, 1, 0), ids[0]);
    }
}
