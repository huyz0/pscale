//! A node's disk: writes become durable in the order they were made.

use super::*;

/// What one node has durably.
#[derive(Clone, Debug, Default)]
pub struct Disk {
    pub hs: HardState,
    /// The entry the log begins after.
    pub base: (Index, Term),
    pub entries: Vec<Entry>,
}

impl Disk {
    pub fn apply(&mut self, w: &Write) {
        if let Some(base) = w.reset {
            self.base = base;
            self.entries.clear();
        }
        if let Some(t) = w.truncate {
            self.entries.retain(|e| e.index <= t);
        }
        if let Some(first) = w.entries.first() {
            self.entries.retain(|e| e.index < first.index);
            self.entries.extend(w.entries.iter().cloned());
        }
        if let Some(hs) = &w.hs {
            self.hs = hs.clone();
        }
        if let Some(c) = w.commit {
            self.hs.commit = c;
        }
        if let Some(base) = w.purge {
            self.base = base;
            self.entries.retain(|e| e.index > base.0);
        }
    }
}

#[derive(Debug, Default)]
pub struct Write {
    pub purge: Option<(Index, Term)>,
    pub reset: Option<(Index, Term)>,
    pub truncate: Option<Index>,
    pub entries: Vec<Entry>,
    pub hs: Option<HardState>,
    pub commit: Option<Index>,
    pub last: Option<(Term, Index)>,
    pub after: Vec<Message>,
}
