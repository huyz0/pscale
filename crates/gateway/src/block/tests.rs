//! What the block keeps for its portals.

use pscale_exec::memory::MemoryBudget;

use super::*;

#[test]
fn a_loop_of_savepoints_keeps_one_range() {
    let mut gucs = Gucs::new("db", "u", 1);
    let memory = MemoryBudget::new(1 << 20);
    let mut b = Block::new(1, None, Arc::default());
    b.begin(&[]).unwrap();
    b.enter(&gucs, 0);
    let first = b.mark();
    for _ in 0..100 {
        b.savepoint("s".into(), &gucs, memory.reservation())
            .unwrap();
        let inner = b.mark();
        b.rollback_to("s", &mut gucs).unwrap();
        assert!(b.has(first) && !b.has(inner));
        b.release("s").unwrap();
    }
    assert_eq!(b.undone.len(), 1);
}
