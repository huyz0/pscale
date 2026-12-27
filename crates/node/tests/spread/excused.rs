//! What the isolation specs may answer otherwise once tables lie in several groups.

use crate::spec::orders::some_order_gives;
use crate::specs::Excused;

/// At SERIALIZABLE a transaction over several groups learns at `COMMIT` that it cannot go on, and which
/// of two that is may be the other (OQ-79): some order of those that committed gives what they saw.
pub const OTHERWISE: Excused = Excused {
    not: &[],
    by: &[
        ("classroom-scheduling", 6),
        ("insert-conflict-serializable", 1),
        ("matview-first-rows", 1),
        ("parts-moved-nothing-snapshot", 4),
        ("project-manager", 6),
        ("read-only-anomaly-2", 2),
        ("read-write-unique-4", 2),
        ("receipt-report", 66),
        ("referential-integrity", 13),
        ("temporal-range-integrity", 6),
        ("total-cash", 6),
        ("two-ids", 14),
        ("update-conflict-out", 2),
        ("upsert-free-key", 2),
    ],
    // One transaction read what the next deletes, and has just committed: where it only read, that may not be
    // known yet, and the next one is refused for it.
    up_to: &[("keys-left-serializable", 2)],
    check: some_order_gives,
};
