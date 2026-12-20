//! The reference merge: which rows a snapshot sees across several SSTs' versions and range
//! tombstones. It materialises versions, so it serves tests, tools and small reads; the
//! bucket's streaming merge must agree with it.

use crate::block::Block;
use crate::entry::{Kind, RangeTombstone, cmp_entry};
use crate::error::Result;
use crate::scan::{Action, ScanBlock};
use bytes::Bytes;

/// One version, owned.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Version {
    /// The user key.
    pub key: Vec<u8>,
    /// Its commit timestamp.
    pub ts: u64,
    /// Put or Delete.
    pub kind: Kind,
    /// The row bytes.
    pub value: Bytes,
    /// True when the version came from a block whose zone maps rule out every row.
    pub excluded: bool,
}

/// Appends a fetched block's versions to `out`.
pub fn block_versions<P: AsRef<[u8]>>(block: &ScanBlock<P>, out: &mut Vec<Version>) -> Result<()> {
    let mut it = Block::parse(block.data.as_ref())?.iter();
    while it.advance()? {
        let e = it.entry();
        out.push(Version {
            key: e.key.to_vec(),
            ts: e.ts,
            kind: e.kind,
            value: Bytes::copy_from_slice(e.value),
            excluded: block.action == Action::KeysOnly,
        });
    }
    Ok(())
}

/// The rows visible at `read_ts`, in key order: per key the newest version at or below
/// `read_ts`, unless it is a Delete, a range tombstone at or below `read_ts` is newer, or it was
/// excluded by a zone map.
pub fn visible(
    mut versions: Vec<Version>,
    tombstones: &[RangeTombstone],
    read_ts: u64,
) -> Vec<(Vec<u8>, Bytes)> {
    versions.sort_by(|a, b| cmp_entry(&a.key, a.ts, &b.key, b.ts));
    let mut out: Vec<(Vec<u8>, Bytes)> = Vec::new();
    let mut i = 0;
    while i < versions.len() {
        let key = versions[i].key.clone();
        let mut j = i;
        while j < versions.len() && versions[j].key == key {
            j += 1;
        }
        if let Some(v) = versions[i..j].iter().find(|v| v.ts <= read_ts) {
            let newer_tomb = tombstones
                .iter()
                .any(|t| t.ts <= read_ts && t.hides(&key, v.ts));
            if !newer_tomb && v.kind == Kind::Put && !v.excluded {
                out.push((key, v.value.clone()));
            }
        }
        i = j;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(k: &str, ts: u64, kind: Kind, val: &str) -> Version {
        Version {
            key: k.into(),
            ts,
            kind,
            value: Bytes::from(val.to_string()),
            excluded: false,
        }
    }

    #[test]
    fn newest_visible_version_wins_unless_deleted_or_shadowed() {
        let vs = vec![
            v("a", 5, Kind::Put, "a5"),
            v("a", 9, Kind::Put, "a9"),
            v("b", 3, Kind::Put, "b3"),
            v("b", 4, Kind::Delete, ""),
            v("c", 2, Kind::Put, "c2"),
            v("d", 7, Kind::Put, "d7"),
        ];
        let tombs = [
            RangeTombstone {
                start: b"c".to_vec(),
                end: b"d".to_vec(),
                ts: 6,
            },
            RangeTombstone {
                start: b"d".to_vec(),
                end: b"e".to_vec(),
                ts: 7,
            },
        ];
        let got = visible(vs.clone(), &tombs, 8);
        let keys: Vec<_> = got.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
        assert_eq!(
            keys,
            vec![
                (b"a".to_vec(), Bytes::from("a5")),
                (b"d".to_vec(), Bytes::from("d7"))
            ]
        );
        let at10 = visible(vs.clone(), &tombs, 10);
        assert_eq!(at10[0].1, Bytes::from("a9"));
        // Before the tombstone's timestamp, c is visible.
        assert!(
            visible(vs.clone(), &tombs, 5)
                .iter()
                .any(|(k, _)| k == b"c")
        );
        let mut ex = vs;
        ex[1].excluded = true;
        assert!(visible(ex, &[], 10).iter().all(|(k, _)| k != b"a"));
    }
}
