//! What a session does around parsing and planning.

use pscale_store::blocking;

/// Parses or plans `text`; one so long that it takes a while moves the other sessions' tasks off
/// the thread first.
pub(crate) fn planning<T>(text: &str, f: impl FnOnce() -> T) -> T {
    if text.len() > 16 << 10 {
        blocking(f)
    } else {
        f()
    }
}
