//! Which databases there are and in which group each is.
//!
//! Group 1 keeps the directory. The node that serves it reads and writes it; the others ask that
//! node. A database never changes its group, so an answer is asked for once.

use std::collections::BTreeMap;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};

use pscale_catalog::{Directory, Home};
use pscale_store::{Store, StoreError};
use pscale_wire::{PgError, code};
use tokio::sync::Mutex as AsyncMutex;

use crate::error::{Failure, elsewhere};

/// The group that keeps the directory.
pub const DIRECTORY: u64 = 1;
/// Names whose group is remembered. A name has at most 63 bytes.
const KNOWN: usize = 65_536;
/// What a question about databases comes to.
pub type Asked<'a, T> = Pin<Box<dyn Future<Output = Result<T, PgError>> + Send + 'a>>;

/// What a `CREATE DATABASE` asks for beside the name.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Wanted {
    /// The group it is to be in; none leaves that to the server.
    pub anchor: Option<u64>,
    /// Whether its tables may lie in other groups than that.
    pub spread: bool,
}

/// The way to the directory from a node that does not serve it. An error `57P03` says that nobody
/// was found who does, and that nothing was done.
pub trait Elsewhere: Send + Sync {
    /// Where database `name` is, `None` if there is none.
    fn find<'a>(&'a self, name: &'a str) -> Asked<'a, Option<Home>>;
    /// Looks for the node that serves the directory, for the next [`create`](Self::create).
    fn seek(&self) -> Asked<'_, ()>;
    /// Creates database `name`. It may be done though nobody waits for it any more.
    fn create<'a>(&'a self, name: &'a str, wanted: Wanted) -> Asked<'a, ()>;
}

/// The databases of a server, as one of its nodes finds them.
pub struct Databases {
    /// Group 1, if this node has a voter of it.
    store: Option<Store>,
    /// The directory as the last term that this node served it in has it.
    here: AsyncMutex<Option<(u64, Arc<Directory>)>>,
    elsewhere: Option<Box<dyn Elsewhere>>,
    /// All groups of the server.
    groups: Vec<u64>,
    known: Mutex<BTreeMap<String, Home>>,
}

/// The group of `groups` that database `id` lies in if none was named: the highest of their
/// hashes with it, so each gets its share.
fn share(id: u64, groups: &[u64]) -> u64 {
    // SplitMix64's last step.
    let mix = |mut x: u64| {
        x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        x ^ (x >> 31)
    };
    let of = |g: u64| mix(id ^ mix(g.wrapping_mul(0x9e37_79b9_7f4a_7c15)));
    let best = groups.iter().copied().max_by_key(|g| of(*g));
    best.unwrap_or(DIRECTORY)
}

impl Databases {
    /// Those of a server with one group, `store`.
    pub fn alone(store: Store) -> Self {
        Self::of(Some(store), vec![DIRECTORY], None)
    }

    /// Those of a server with `groups`, asked for `elsewhere` when this node does not serve group 1,
    /// `store`.
    pub fn among(
        store: Option<Store>,
        groups: Vec<u64>,
        elsewhere: impl Elsewhere + 'static,
    ) -> Self {
        Self::of(store, groups, Some(Box::new(elsewhere)))
    }

    fn of(store: Option<Store>, groups: Vec<u64>, elsewhere: Option<Box<dyn Elsewhere>>) -> Self {
        Databases {
            store,
            here: AsyncMutex::default(),
            elsewhere,
            groups,
            known: Mutex::default(),
        }
    }

    fn refused(&self, e: pscale_catalog::Error) -> PgError {
        match &self.store {
            Some(store) => elsewhere(store, e).into(),
            None => Failure::from(e).into(),
        }
    }

    /// The directory if this node serves it now, read now if this is its first use in the term.
    async fn here(&self) -> Result<Arc<Directory>, PgError> {
        let Some(store) = &self.store else {
            return Err(Failure::from(StoreError::NotServing).into());
        };
        let not = || self.refused(StoreError::NotServing.into());
        // Not only under the lock: who asks the wrong node must not wait for a directory.
        store.in_this_term().ok_or_else(not)?;
        let mut last = self.here.lock().await;
        let (term, store) = store.in_this_term().ok_or_else(not)?;
        if let Some((t, d)) = &*last
            && *t == term
        {
            return Ok(Arc::clone(d));
        }
        let read = Arc::new(Directory::open(store).await.map_err(|e| self.refused(e))?);
        *last = Some((term, Arc::clone(&read)));
        Ok(read)
    }

    /// What this node remembers of database `name`.
    fn known(&self, name: &str) -> Option<Home> {
        let known = self.known.lock().unwrap_or_else(PoisonError::into_inner);
        known.get(name).copied()
    }

    /// Where database `name` is, `None` if there is none. An error `57P03` if nobody serves the
    /// directory now.
    pub async fn find(&self, name: &str) -> Result<Option<Home>, PgError> {
        if let Some(home) = self.known(name) {
            return Ok(Some(home));
        }
        let found = match (self.find_here(name).await, &self.elsewhere) {
            (Err(e), Some(to)) if e.code == code::CANNOT_CONNECT_NOW => to.find(name).await,
            (r, _) => r,
        };
        if let Ok(Some(home)) = found {
            let mut known = self.known.lock().unwrap_or_else(PoisonError::into_inner);
            if known.len() >= KNOWN {
                // Those in use are soon back.
                known.clear();
            }
            known.insert(name.into(), home);
        }
        found
    }

    /// The same if this node serves the directory; else `57P03`.
    pub async fn find_here(&self, name: &str) -> Result<Option<Home>, PgError> {
        self.here()
            .await?
            .find(name)
            .await
            .map_err(|e| self.refused(e))
    }

    /// Creates database `name`. An error `57P03` if nobody
    /// serves the directory now; then nothing was done.
    pub async fn create(&self, name: &str, wanted: Wanted) -> Result<(), PgError> {
        match (self.create_here(name, wanted).await, &self.elsewhere) {
            (Err(e), Some(to)) if e.code == code::CANNOT_CONNECT_NOW => {
                to.create(name, wanted).await
            }
            (r, _) => r,
        }
    }

    /// All groups of the server.
    pub(crate) fn groups(&self) -> &[u64] {
        &self.groups
    }

    /// Whether another node may serve the directory.
    pub(crate) fn is_shared(&self) -> bool {
        self.elsewhere.is_some()
    }

    /// Looks for who serves the directory: what may take long before a [`create`](Self::create), and
    /// changes nothing.
    pub(crate) async fn seek(&self) -> Result<(), PgError> {
        match &self.elsewhere {
            Some(to) if !self.store.as_ref().is_some_and(Store::serves) => to.seek().await,
            _ => Ok(()),
        }
    }

    /// The same if this node serves the directory; else `57P03`.
    pub async fn create_here(&self, name: &str, wanted: Wanted) -> Result<(), PgError> {
        if let Some(g) = wanted.anchor
            && !self.groups.contains(&g)
        {
            return Err(PgError::error(
                *b"22023",
                format!("the server has no group {g}"),
            ));
        }
        let pick = |id| {
            let share = || share(id, &self.groups);
            wanted.anchor.unwrap_or_else(share)
        };
        let made = self.here().await?.create(name, wanted.spread, pick).await;
        made.map(|_| ()).map_err(|e| self.refused(e))
    }

    /// Creates database `name` unless it exists, if this node serves the directory.
    pub async fn ensure_here(&self, name: &str) -> Result<(), PgError> {
        if self.find_here(name).await?.is_none() {
            self.create_here(name, Wanted::default()).await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Another node with the directory, which has one database, and what it was asked.
    #[derive(Clone, Default)]
    struct There(Arc<Mutex<Vec<String>>>);

    impl There {
        fn asked(&self, what: String) {
            self.0.lock().unwrap().push(what);
        }

        fn heard(&self) -> Vec<String> {
            std::mem::take(&mut self.0.lock().unwrap())
        }
    }

    impl Elsewhere for There {
        fn find<'a>(&'a self, name: &'a str) -> Asked<'a, Option<Home>> {
            self.asked(format!("find {name}"));
            let home = Home { id: 9, group: 2 };
            Box::pin(async move { Ok((name != "b").then_some(home)) })
        }

        fn seek(&self) -> Asked<'_, ()> {
            self.asked("seek".into());
            Box::pin(async { Ok(()) })
        }

        fn create<'a>(&'a self, name: &'a str, _: Wanted) -> Asked<'a, ()> {
            self.asked(format!("create {name}"));
            Box::pin(async { Ok(()) })
        }
    }

    #[test]
    fn a_node_without_the_directory_asks_the_one_that_has_it() {
        let rt = tokio::runtime::Builder::new_current_thread().build();
        rt.unwrap().block_on(asks());
    }

    async fn asks() {
        let there = There::default();
        let d = Databases::among(None, vec![1, 2], there.clone());
        assert!(d.is_shared());
        assert_eq!(d.groups(), [1, 2]);
        // Once: a database stays where it is.
        for name in ["a", "c", "a", "c"] {
            assert_eq!(
                d.find(name).await.unwrap().map(|h| (h.id, h.group)),
                Some((9, 2))
            );
        }
        assert_eq!(there.heard(), ["find a", "find c"]);
        // One that is not there may be the next time.
        for _ in 0..2 {
            assert!(d.find("b").await.unwrap().is_none());
        }
        assert_eq!(there.heard(), ["find b", "find b"]);
        d.seek().await.unwrap();
        d.create("c", Wanted::default()).await.unwrap();
        assert_eq!(there.heard(), ["seek", "create c"]);
        // What is wrong with it this node can say.
        let wanted = Wanted {
            anchor: Some(3),
            ..Wanted::default()
        };
        assert_eq!(d.create("c", wanted).await.unwrap_err().code, *b"22023");
        assert_eq!(there.heard(), [""; 0]);
    }

    #[test]
    fn databases_are_spread_over_the_groups() {
        let mut each = BTreeMap::<u64, u32>::new();
        for id in 2..3_002 {
            *each.entry(share(id, &[1, 2, 7])).or_default() += 1;
        }
        assert_eq!(each.len(), 3);
        assert!(each.values().all(|n| (900..1_100).contains(n)), "{each:?}");
        // Whatever order they are listed in.
        assert!((2..100).all(|id| share(id, &[1, 2, 7]) == share(id, &[7, 1, 2])));
        assert_eq!(share(9, &[1]), 1);
    }
}
