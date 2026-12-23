//! The stand-in's set of indexes and its packs, as bytes.

use super::*;

/// An index as the set has it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Index {
    pub(super) db: u64,
    /// The snapshot it was built at; tells one build from another.
    pub(super) from: u64,
    /// The term whose leader builds it, and how many turns that has done; none once it is ready.
    pub(super) building: Option<(u64, u64)>,
    pub(super) behind: bool,
    /// Names, and the number in each.
    pub(super) packs: Vec<(u128, u64)>,
}

/// Turns of a build.
pub(super) const TURNS: u64 = 2;
/// Packs of an index that make a merge due.
pub(super) const MERGED: usize = 3;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Indices {
    pub(super) position: u64,
    pub(super) all: Vec<Index>,
}

impl Indices {
    pub(super) fn read(set: &[u8]) -> Self {
        let mut words = set.chunks(16);
        let mut word = || u128::from_be_bytes(words.next().unwrap().try_into().unwrap());
        let (position, n) = (word() as u64, word());
        let index = |_| {
            let (db, from) = (word() as u64, word() as u64);
            let building = (word() == 1).then_some(());
            let (term, turns) = (word() as u64, word() as u64);
            Index {
                db,
                from,
                building: building.map(|()| (term, turns)),
                behind: word() == 1,
                packs: (0..word()).map(|_| (word(), word() as u64)).collect(),
            }
        };
        Indices {
            position,
            all: (0..n).map(index).collect(),
        }
    }

    pub(super) fn write(&self) -> Set {
        let mut words = vec![u128::from(self.position), self.all.len() as u128];
        for i in &self.all {
            let (term, turns) = i.building.unwrap_or_default();
            let building = i.building.is_some();
            words.extend(
                [i.db, i.from, building.into(), term, turns, i.behind.into()].map(u128::from),
            );
            words.push(i.packs.len() as u128);
            words.extend(i.packs.iter().flat_map(|p| [p.0, p.1.into()]));
        }
        Set {
            bytes: words.into_iter().flat_map(u128::to_be_bytes).collect(),
            packs: self
                .all
                .iter()
                .flat_map(|i| &i.packs)
                .map(|p| p.0)
                .collect(),
        }
    }

    pub(super) fn of(m: Option<&Manifest>) -> Option<Self> {
        Some(Self::read(&m?.search.as_ref()?.set))
    }
}

/// Rows as the pack of this number has them.
pub(super) fn pack<'a>(
    number: u64,
    rows: impl IntoIterator<Item = (&'a [u8], u64, Option<&'a [u8]>)>,
) -> Bytes {
    let mut out = number.to_be_bytes().to_vec();
    for (k, t, v) in rows {
        out.push(k.len() as u8);
        out.extend_from_slice(k);
        out.extend_from_slice(&t.to_be_bytes());
        out.push(v.map_or(255, |v| v.len() as u8));
        out.extend_from_slice(v.unwrap_or_default());
    }
    out.into()
}

pub(super) fn number(b: &[u8]) -> u64 {
    u64::from_be_bytes(b[..8].try_into().unwrap())
}

pub(super) fn unpack(b: &[u8]) -> Vec<Row> {
    let mut b = &b[8..];
    let mut rows = Vec::new();
    let mut take = |n: usize| {
        let (some, rest) = b.split_at(n);
        b = rest;
        (some.to_vec(), rest.is_empty())
    };
    loop {
        let n = take(1).0[0];
        let key = take(n.into()).0;
        let t = u64::from_be_bytes(take(8).0.try_into().unwrap());
        let (n, mut done) = take(1);
        let value = (n[0] != 255).then(|| {
            let v = take(n[0].into());
            done = v.1;
            v.0
        });
        rows.push((key, t, value));
        if done {
            return rows;
        }
    }
}
