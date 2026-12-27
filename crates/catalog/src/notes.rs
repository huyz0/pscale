//! What a database keeps of what it learned: rows that change no definition and no version.

use pscale_store::Limits;
use pscale_txn::{BeginOptions, Isolation, LockMode};

use crate::numbers::commit;
use crate::stored::{At, Cursor, NOTES, id_datum, text};
use crate::{Database, Error};

/// One of them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Note {
    /// The table that it is on, or 0.
    pub table: u32,
    /// What it is about: there is one of each for a table.
    pub about: String,
    /// What it says. Nothing takes it away.
    pub says: String,
}

impl Database {
    /// All that it has.
    pub async fn notes(&self) -> Result<Vec<Note>, Error> {
        let txn = self.reader()?;
        let at = At::View(txn.view()?);
        let rows = NOTES.all(&txn, self.id(), at, None).await?;
        let note = |row| {
            let mut c = Cursor::new(row);
            Ok(Note {
                table: c.id()?,
                about: c.text()?,
                says: c.text()?,
            })
        };
        rows.iter().map(note).collect()
    }

    /// Writes `notes` in one commit, each over the one about the same, if there is one.
    pub async fn write_notes(&self, notes: &[Note]) -> Result<(), Error> {
        let opts = BeginOptions::new(Isolation::ReadCommitted);
        let txn = self.store().begin(opts, Limits::default())?;
        for n in notes {
            let row = [id_datum(n.table), text(&n.about), text(&n.says)];
            let key = NOTES.key(self.id(), &row)?;
            txn.lock_object(&key, LockMode::Update).await?;
            match n.says.is_empty() {
                true => txn.write(&key, None)?,
                false => NOTES.put(&txn, self.id(), &row)?,
            }
        }
        commit(&txn).await
    }
}
