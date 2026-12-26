//! The numbers of what every database has, by its name.

use pscale_sql::utility::Fixed;

use crate::directory::Directory;
use crate::files;
use crate::objects::{OWNER, roles};

/// The system tables that these are in.
pub(crate) const DATABASE: u32 = 1262;
const SCHEMA: u32 = 2615;
const EXTENSION: u32 = 3079;

impl Directory {
    /// The number of role `name`.
    pub fn role(&self, name: &str) -> Option<u32> {
        if name == self.user {
            return Some(OWNER);
        }
        roles().named(name).next().map(|r| r.oid)
    }

    /// The numbers of the system table and of the object `name` in it. No other database is known
    /// here than the session's own, which is number `own`.
    pub fn numbered(&self, kind: Fixed, name: &str, own: u32) -> Option<(u32, u32)> {
        match kind {
            Fixed::Schema => Some((SCHEMA, self.schema(name)?)),
            Fixed::Database => (name == self.database).then_some((DATABASE, own)),
            Fixed::Extension => {
                let (f, mut rows) = files::rows("pg_extension");
                let [oid, called] = ["oid", "extname"].map(|c| f.column(c));
                let row = rows.find(|r| r.text(called) == name)?;
                Some((EXTENSION, row.number(oid)))
            }
        }
    }
}
