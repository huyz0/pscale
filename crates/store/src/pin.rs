//! Views that outlive their statement.

use pscale_txn::View;

use crate::group::Store;

/// A view kept readable ([`Txn::pin`](crate::Txn::pin)).
pub struct Pin {
    store: Store,
    view: View,
}

impl Pin {
    pub(crate) fn new(store: Store, view: View) -> Self {
        Self { store, view }
    }

    /// The view.
    pub fn view(&self) -> View {
        self.view
    }
}

impl Drop for Pin {
    fn drop(&mut self) {
        // A store that serves no more keeps no versions for anyone.
        let _ = self.store.with(|e| e.unpin(self.view));
    }
}
