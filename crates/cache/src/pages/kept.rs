//! Kept workspaces: a decoder's own state (zstd's decoding context, which holds the last
//! block's literals) in managed pages, handed from one decode to the next so the decoder is set
//! up once rather than on every miss. Each is tagged, like a decoded page, with the database and
//! generation of the decode that last used it: a revocation of that database drops (and so
//! zeroes) the idle ones, and one in use when the revocation came is dropped when its decode
//! ends rather than kept. A workspace goes as set up only to a decode of the database that
//! last used it: handed to another, it is zeroed and set up again, so one database's literals
//! never sit in a workspace tagged with another's.

use super::{Page, Pages, Ticket, lock};
use pscale_blob::BlobError;

/// Workspaces kept for the next decode, at most: one per decode that ran at once, up to the
/// worker threads a node runs.
pub const KEPT_MAX: usize = 64;

/// Which decoder a kept workspace belongs to. A workspace is handed back as set up only to the
/// decoder that set it up, matched by this value's address: a crate keeps its kind in a private
/// `static`, so no other code is handed a workspace it set up and may trust as such.
#[derive(Debug)]
pub struct KeptKind {
    /// A byte, so that every `static` of this type has an address of its own.
    _sized: u8,
}

impl KeptKind {
    /// A kind; give each decoder its own `static`.
    pub const fn new() -> Self {
        Self { _sized: 0 }
    }
}

impl Default for KeptKind {
    fn default() -> Self {
        Self::new()
    }
}

/// A workspace in managed pages, and whether its decoder set it up.
pub(crate) struct Kept {
    pub(super) page: Page,
    kind: &'static KeptKind,
    pub(super) ready: bool,
}

/// What [`PageSink::alloc_with_kept`](super::PageSink::alloc_with_kept) hands a decoder: its
/// workspace and whether it is as the same kind's decoder left it.
#[derive(Debug)]
pub struct KeptWork<'s> {
    /// The workspace, at the same address each time it is handed out.
    pub buf: &'s mut [u8],
    /// Whether `buf` is as a decoder of this kind left it, untouched since; the decoder sets
    /// it once it has set the workspace up, and it is kept only if set.
    pub ready: &'s mut bool,
}

impl Kept {
    /// Whether this workspace serves a decoder of `kind` asking for `len` bytes.
    pub(super) fn fits(&self, kind: &'static KeptKind, len: usize) -> bool {
        std::ptr::eq(self.kind, kind) && self.page.len == len
    }
}

impl Pages {
    /// A workspace of `len` bytes for a decoder of `kind`: a kept one last used for `ticket`'s
    /// database, as left; else another kept one, zeroed and not set up; else fresh zeroed
    /// pages. Counted for `ticket`'s database and generation from now on.
    pub(super) fn take_kept(
        &self,
        ticket: &Ticket,
        kind: &'static KeptKind,
        len: usize,
    ) -> Result<Kept, BlobError> {
        let found = {
            let mut pool = lock(&self.0.kept);
            let mine = pool
                .iter()
                .rposition(|k| k.fits(kind, len) && k.page.db == ticket.db);
            mine.or_else(|| pool.iter().rposition(|k| k.fits(kind, len)))
                .map(|i| pool.swap_remove(i))
        };
        match found {
            Some(mut k) => {
                if k.page.db != ticket.db {
                    super::wipe(k.page.fill());
                    k.ready = false;
                }
                k.page.retag(ticket);
                Ok(k)
            }
            None => Ok(Kept {
                page: self.alloc(ticket, len)?,
                kind,
                ready: false,
            }),
        }
    }

    /// Keeps `k` for the next decode if its decoder set it up, there is room, and no revocation
    /// of `ticket`'s database came after the decode began; drops it (zeroing it) otherwise. The
    /// check is made under the pool's lock, and a revocation bumps the generation before it
    /// sweeps the pool under the same lock, so a workspace is either refused here or swept.
    pub(super) fn give_back(&self, ticket: &Ticket, k: Kept) {
        let mut pool = lock(&self.0.kept);
        if k.ready && pool.len() < KEPT_MAX && self.valid(ticket) {
            pool.push(k);
            return;
        }
        drop(pool);
        drop(k);
    }

    /// Drops (zeroing) every kept workspace whose last decode was for `db`. Returns how many.
    pub fn drop_kept(&self, db: u64) -> usize {
        let gone: Vec<Kept> = {
            let mut pool = lock(&self.0.kept);
            let (gone, keep) = std::mem::take(&mut *pool)
                .into_iter()
                .partition(|k| k.page.db == db);
            *pool = keep;
            gone
        };
        gone.len()
    }

    /// Drops (zeroing) every kept workspace. Returns how many. The pool holds pages, and each
    /// page a handle on the pool's owner, so the owner clears it when it goes.
    pub fn clear_kept(&self) -> usize {
        let gone = std::mem::take(&mut *lock(&self.0.kept));
        gone.len()
    }

    /// Workspaces kept for the next decode.
    pub fn kept(&self) -> usize {
        lock(&self.0.kept).len()
    }
}

#[cfg(test)]
mod tests {
    use super::super::{PAGE, PageLock, PageSettings, PageSink};
    use super::*;

    static A: KeptKind = KeptKind::new();
    static B: KeptKind = KeptKind::new();

    fn pages() -> Pages {
        Pages::new(&PageSettings {
            arena_bytes: 16 * PAGE,
            overflow_bytes: 0,
            span_bytes: 0,
            lock: PageLock::AllowUnlocked,
        })
        .expect("an unlocked arena maps")
    }

    /// One decode of `db` that sets its workspace up as `fill` (when given) and reports where
    /// it was and whether it came set up.
    fn decode(p: &Pages, db: u64, kind: &'static KeptKind, fill: Option<u8>) -> (usize, bool) {
        let t = p.begin(db);
        let mut sink = PageSink::new(p, &t);
        let (_, _, w) = sink.alloc_with_kept(10, kind, 2 * PAGE).expect("pages");
        let seen = (w.buf.as_ptr().addr(), *w.ready);
        if let Some(f) = fill {
            assert!(w.buf.iter().all(|b| *b == f) || !*w.ready, "kept as left");
            w.buf.fill(f);
            *w.ready = true;
        }
        drop(sink.finish().expect("finish"));
        seen
    }

    #[test]
    fn a_set_up_workspace_is_handed_to_the_next_decode_of_its_kind_as_left() {
        let p = pages();
        let (at, ready) = decode(&p, 1, &A, Some(0x5A));
        assert!(!ready, "the first is fresh");
        assert_eq!((p.kept(), p.used_bytes()), (1, 2 * PAGE));
        assert_eq!(
            p.pinned(1, 1),
            1,
            "counted for the database that last used it"
        );
        assert_eq!(
            decode(&p, 1, &A, Some(0x5A)),
            (at, true),
            "same pages, set up"
        );
    }

    #[test]
    fn another_databases_decode_gets_the_workspace_zeroed_and_not_set_up() {
        let p = pages();
        let (at, _) = decode(&p, 1, &A, Some(0x5A));
        let t = p.begin(2);
        let mut sink = PageSink::new(&p, &t);
        let (_, _, w) = sink.alloc_with_kept(10, &A, 2 * PAGE).expect("pages");
        assert_eq!(w.buf.as_ptr().addr(), at, "the same pages");
        assert!(!*w.ready, "not set up for db 2");
        assert!(w.buf.iter().all(|b| *b == 0), "db 1's literals are gone");
        assert_eq!(
            (p.pinned(1, 1), p.pinned(2, 1)),
            (0, 3),
            "db 2's now: workspace, block and ticket"
        );
        w.buf.fill(0x77);
        *w.ready = true;
        drop(sink);
        drop(t);
        assert_eq!(
            decode(&p, 2, &A, Some(0x77)),
            (at, true),
            "db 2's own again"
        );
    }

    #[test]
    fn idle_workspaces_are_given_up_before_a_decode_is_refused_and_by_their_owner() {
        let p = pages();
        decode(&p, 1, &A, Some(1));
        let t = p.begin(1);
        let mut held = Vec::new();
        while let Ok(page) = p.alloc(&t, PAGE) {
            held.push(page);
        }
        assert_eq!(
            (held.len(), p.kept()),
            (16, 0),
            "the workspace's pages went too"
        );
        drop(held);
        drop(t);
        decode(&p, 1, &A, Some(1));
        assert_eq!(
            std::sync::Arc::strong_count(&p.0),
            2,
            "the kept page's handle"
        );
        assert_eq!(p.clear_kept(), 1);
        assert_eq!(std::sync::Arc::strong_count(&p.0), 1);
    }

    #[test]
    fn another_kind_or_an_unset_workspace_is_never_handed_out_as_set_up() {
        let p = pages();
        decode(&p, 1, &A, Some(0x5A));
        let t = p.begin(1);
        let mut sink = PageSink::new(&p, &t);
        let (_, _, w) = sink.alloc_with_kept(10, &B, 2 * PAGE).expect("pages");
        assert!(
            !*w.ready && w.buf.iter().all(|b| *b == 0),
            "fresh and zeroed"
        );
        drop(sink);
        assert_eq!(p.kept(), 1, "B's workspace was not set up: not kept");
        let t = p.begin(1);
        let mut sink = PageSink::new(&p, &t);
        let (_, _, w) = sink.alloc_with_kept(10, &A, 3 * PAGE).expect("pages");
        assert!(!*w.ready, "another length is a fresh workspace");
    }

    #[test]
    fn a_revocation_drops_and_zeroes_the_kept_workspaces_of_its_database_only() {
        let p = pages();
        decode(&p, 1, &A, Some(0xAA));
        // Two decodes at once: two workspaces, the second last used for db 2.
        let (t1, t2) = (p.begin(1), p.begin(2));
        let (mut s1, mut s2) = (PageSink::new(&p, &t1), PageSink::new(&p, &t2));
        for (s, f) in [(&mut s1, 0xAA), (&mut s2, 0xBB)] {
            let (_, _, w) = s.alloc_with_kept(10, &A, 2 * PAGE).expect("pages");
            w.buf.fill(f);
            *w.ready = true;
        }
        drop((s1, s2));
        drop((t1, t2));
        assert_eq!(p.kept(), 2);
        let g = p.bump(1);
        assert_eq!(p.drop_kept(1), 1);
        assert_eq!(
            (p.kept(), p.pinned(1, g)),
            (1, 0),
            "db 1's literals are gone"
        );
        assert!(decode(&p, 2, &A, Some(0xBB)).1, "db 2's is still kept");
        let t = p.begin(9);
        let mut held = Vec::new();
        while let Ok(page) = p.alloc(&t, PAGE) {
            assert!(
                page.as_ref().iter().all(|b| *b == 0),
                "every free page is zero"
            );
            held.push(page);
        }
        assert_eq!(
            (held.len(), p.kept()),
            (16, 0),
            "every page zero, db 2's given up last"
        );
    }

    #[test]
    fn a_workspace_in_use_when_its_database_is_revoked_is_not_kept() {
        let p = pages();
        let t = p.begin(1);
        let mut sink = PageSink::new(&p, &t);
        *sink
            .alloc_with_kept(10, &A, 2 * PAGE)
            .expect("pages")
            .2
            .ready = true;
        let g = p.bump(1);
        assert_eq!(p.drop_kept(1), 0, "not idle: the sweep cannot see it");
        drop(sink);
        drop(t);
        assert_eq!(
            (p.kept(), p.pinned(1, g)),
            (0, 0),
            "dropped when the decode ended"
        );
    }

    #[test]
    fn asking_again_in_one_decode_keeps_its_workspace_and_the_pool_is_bounded() {
        let p = Pages::new(&PageSettings {
            arena_bytes: (KEPT_MAX + 2) * PAGE,
            overflow_bytes: 0,
            span_bytes: 0,
            lock: PageLock::AllowUnlocked,
        })
        .expect("maps");
        let t = p.begin(1);
        let mut sinks: Vec<PageSink<'_>> = Vec::new();
        for _ in 0..=KEPT_MAX {
            let mut s = PageSink::new(&p, &t);
            let at = {
                let (_, _, w) = s.alloc_with_kept(0, &A, PAGE).expect("pages");
                *w.ready = true;
                w.buf.as_ptr().addr()
            };
            let (_, _, w) = s.alloc_with_kept(0, &A, PAGE).expect("again");
            assert_eq!(
                (w.buf.as_ptr().addr(), *w.ready),
                (at, true),
                "the same one"
            );
            sinks.push(s);
        }
        drop(sinks);
        assert_eq!(p.kept(), KEPT_MAX, "one more than the bound was dropped");
    }
}
