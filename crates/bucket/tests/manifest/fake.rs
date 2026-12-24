//! A store of one manifest, whose answers get lost and whose writes come late.

use super::*;

/// What the store does to the next write.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Fate {
    Fine,
    /// Takes effect, the answer lost.
    LostAfter,
    /// Does not take effect, the answer lost.
    LostBefore,
    /// The answer is lost, and it takes effect only once the next call ends.
    Late,
    /// Certain failure.
    Error,
}

#[derive(Default)]
pub struct Inner {
    pub now: Option<(Bytes, u64)>,
    pub versions: u64,
    pub fates: VecDeque<Fate>,
    /// Loads that fail.
    pub blind: usize,
    /// Written by someone else right after our next write.
    pub after: Option<Bytes>,
    pub calls: usize,
    pub late: Option<(Option<Version>, Bytes)>,
}

#[derive(Clone, Default)]
pub struct Fake(Arc<Mutex<Inner>>);

impl Fake {
    pub fn with<T>(&self, f: impl FnOnce(&mut Inner) -> T) -> T {
        f(&mut self.0.lock().unwrap())
    }
    pub fn put(i: &mut Inner, b: Bytes) -> Version {
        i.versions += 1;
        i.now = Some((b, i.versions));
        Version::new(&i.versions.to_string())
    }
    /// The late write reaches the store, if there is one.
    pub fn land(i: &mut Inner) {
        if let Some((expect, b)) = i.late.take()
            && i.now.as_ref().map(|(_, v)| Version::new(&v.to_string())) == expect
        {
            Self::put(i, b);
        }
    }
}

pub fn down() -> StoreError {
    StoreError(Arc::new(std::io::Error::other("down")))
}

pub type Stored = Option<(Bytes, Version)>;

impl ManifestStore for Fake {
    fn load(&self, _: u64) -> BoxFuture<'_, Result<Stored, StoreError>> {
        let got = self.with(|i| {
            i.calls += 1;
            if i.blind > 0 {
                i.blind -= 1;
                return Err(down());
            }
            let v = i.now.clone();
            Self::land(i);
            Ok(v.map(|(b, v)| (b, Version::new(&v.to_string()))))
        });
        Box::pin(async { got })
    }
    fn swap(
        &self,
        _: u64,
        expect: Option<Version>,
        bytes: Bytes,
    ) -> BoxFuture<'_, Result<Swap, StoreError>> {
        let got = self.with(|i| {
            i.calls += 1;
            let fate = i.fates.pop_front().unwrap_or(Fate::Fine);
            let there = i.now.as_ref().map(|(_, v)| Version::new(&v.to_string()));
            match fate {
                Fate::Error => return Err(down()),
                Fate::LostBefore => return Ok(Swap::Unknown),
                Fate::Late => {
                    i.late = Some((expect, bytes));
                    return Ok(Swap::Unknown);
                }
                _ if there != expect => return Ok(Swap::Refused),
                _ => {}
            }
            let v = Self::put(i, bytes);
            if let Some(b) = i.after.take() {
                Self::put(i, b);
            }
            Ok(match fate {
                Fate::LostAfter => Swap::Unknown,
                _ => Swap::Done(v),
            })
        });
        Box::pin(async { got })
    }
}
