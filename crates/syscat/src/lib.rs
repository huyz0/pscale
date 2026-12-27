//! Postgres's system catalogs (decision OQ-90): the objects every database has, recorded from
//! Postgres, and what a session calls them and the database's own.

mod describe;
mod directory;
mod files;
mod fixed;
mod lists;
mod made;
mod names;
mod objects;
mod reader;
mod rights;
mod rows;
mod split;
mod tables;
mod tsv;
mod views;
mod whole;

pub use directory::Directory;
pub use names::Path;
pub use reader::{Reader, is_system, rows, table};
pub use views::{is_built_in, own_view, view};
pub use whole::Whole;
