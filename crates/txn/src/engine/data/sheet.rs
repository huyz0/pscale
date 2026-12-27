//! Rows of one commit that come in sorted pieces (decision OQ-109).

use std::sync::Arc;

use pscale_bucket::{ApplyError, Sheet};
use pscale_clock::Timestamp;

use super::Data;

impl Data {
    /// Applies rows of one commit that came in one piece, all of one bucket.
    pub(in crate::engine) fn apply_sheet(
        &mut self,
        ts: Timestamp,
        sheet: &Arc<Sheet>,
    ) -> Result<(), ApplyError> {
        let index = self.log_index;
        let b = self.of_mut(sheet.first());
        let before = b.parts.bytes();
        // Hardly ever: such rows go where none were.
        let noted = b.gone.next_after(sheet.first());
        if noted.is_some_and(|gone| *gone.start <= *sheet.last()) {
            sheet
                .rows(0, sheet.len())
                .for_each(|(key, _)| b.gone.put(key));
        }
        let done = b.parts.apply_sheet(ts, sheet);
        b.ledger.commit(index);
        let grown = b.parts.bytes() - before;
        self.bytes += grown;
        done
    }
}
