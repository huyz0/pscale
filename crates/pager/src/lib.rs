//! Files in memory whose pages are fetched when they are first touched (OQ-72).
//!
//! A search over an index reads its files as slices. A [`Space`] is such a slice without its
//! pages: a thread that touches one that is missing waits in the kernel, whose message starts the
//! fetch of it from the space's [`Source`]. Putting the page there lets the thread go on. A reader
//! may [announce](Space::announce) what it is about to read, so that those pages come together.
//!
//! The spaces of one database are a [`Group`], which has a budget of pages and can be closed. A
//! read cannot return an error from a load, so a page that cannot be had is answered with zeros;
//! whoever reads does so within a [`Watch`], which says at its end whether that happened.

#[cfg(target_os = "linux")]
mod group;
#[cfg(target_os = "linux")]
mod member;
#[cfg(target_os = "linux")]
mod pager;
#[cfg(target_os = "linux")]
mod state;
#[cfg(target_os = "linux")]
mod sys;
#[cfg(all(test, target_os = "linux"))]
mod tests;

#[cfg(target_os = "linux")]
pub use group::{Fill, Group, PageError, Settings, Source, Space, Usage, Watch};
#[cfg(target_os = "linux")]
pub use pager::Pager;
#[cfg(target_os = "linux")]
pub use sys::PAGE;
