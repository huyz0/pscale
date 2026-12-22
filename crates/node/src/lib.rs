//! One node of the database, wired from its parts (decision OQ-57): a store in a directory, the
//! SQL service over it, a listener, and the clock tick that the store and the statements'
//! deadlines need. The `pscale` binary is a thin `main` over [`Node`].

mod args;
mod clock;
mod keys;
mod node;

pub use args::{Args, USAGE};
pub use node::{Config, Error, Node, runtime};
