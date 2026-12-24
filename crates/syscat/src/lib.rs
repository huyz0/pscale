//! Postgres's system catalogs (decision OQ-90): the objects every database has, recorded from
//! Postgres, and what a session calls them and the database's own.

mod directory;
mod names;
mod objects;
mod split;
mod tsv;

pub use directory::Directory;
pub use names::Path;
