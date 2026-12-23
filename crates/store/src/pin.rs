//! Views that outlive their statement.

use std::sync::Arc;

use pscale_txn::View;

use crate::part::{Across, Tell};
use crate::store::Store;

/// A view kept readable ([`Txn::pin`](crate::Txn::pin)).
pub struct Pin {
    store: Store,
    view: View,
    /// The parts in other groups keep it too.
    across: Option<Arc<Across>>,
}

impl Pin {
    pub(crate) fn new(store: Store, view: View, across: Option<Arc<Across>>) -> Self {
        if let Some(a) = &across {
            a.tell(Tell::Pin(view.into()));
        }
        Self {
            store,
            view,
            across,
        }
    }

    /// The view.
    pub fn view(&self) -> View {
        self.view
    }
}

impl Drop for Pin {
    fn drop(&mut self) {
        self.store.release(|e| e.unpin(self.view));
        if let Some(a) = &self.across {
            a.tell(Tell::Unpin(self.view.into()));
        }
    }
}
