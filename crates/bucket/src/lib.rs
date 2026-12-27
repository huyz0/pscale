//! A bucket's state: its memory, the memtable's MVCC versions in an active part and frozen ones,
//! and (decision OQ-58) the files its manifest names.
//!
//! Each key's chain is held oldest-first and read newest-first, which is the
//! SST format's order (key ascending, then commit timestamp descending;
//! docs/design/storage-format.md, decisions OQ-44).

mod count;
mod cursor;
mod few;
mod gone;
pub mod manifest;
mod memtable;
mod merge;
mod parts;
pub mod sheet;
pub mod store;
mod tail;
mod tap;
mod view;
mod waste;

pub use cursor::{At, Cursor, READ_BLOCKS, SCAN_BYTES};
pub use few::FewRows;
pub use gone::{Gone, Passed, Trail};
pub use manifest::{
    Fence, Fold, Loaded, Manifest, ManifestError, Manifests, Retired, Search, Written,
};
pub use memtable::{
    ApplyError, Entry, KEYS_PER_MARK, Memtable, ScanVersions, TOGETHER, VersionRef, Write,
};
pub use merge::{CHUNK_BYTES, CHUNK_PASSED, CHUNK_ROWS, Chunk, MergeScan};
pub use parts::{Frozen, Marks, Merged, Parts};
pub use sheet::{Added, Sheet, SheetWriter};
pub use store::{ManifestStore, ObjectManifests, StoreError, Swap};
pub use tap::{COPIED_AT_ONCE, COPIED_BYTES, Taken, Tap, Tapped, Untapped};
pub use view::{Fences, Found, View, is_gone};
pub use waste::{LOOK, Reach, Waste, Wasted};
