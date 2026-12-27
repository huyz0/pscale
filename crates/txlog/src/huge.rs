//! Large buffers in huge pages: the kernel hands out memory page by page as it is first written, which
//! costs as much as writing it does.

/// The size of a huge page.
const HUGE: usize = 2 << 20;

/// The fewest bytes that are worth a call.
const LARGE: usize = 2 * HUGE;

/// Asks for huge pages where the room of `v` that is not used yet has whole ones. It is a wish: `v` is as it
/// was, whatever becomes of it.
pub(crate) fn prefer_huge(v: &mut Vec<u8>) {
    let room = v.spare_capacity_mut();
    let from = room.as_ptr().align_offset(HUGE);
    if room.len() < LARGE || from > room.len() {
        return;
    }
    let len = (room.len() - from) / HUGE * HUGE;
    let whole = &mut room[from..from + len];
    #[cfg(target_os = "linux")]
    // SAFETY: the pages lie within a slice that is borrowed for the call, and this advice changes neither
    // what they hold nor who may use them.
    #[allow(unsafe_code)]
    unsafe {
        libc::madvise(whole.as_mut_ptr().cast(), whole.len(), libc::MADV_HUGEPAGE)
    };
    #[cfg(not(target_os = "linux"))]
    let _ = whole;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_buffer_is_as_it_was() {
        for size in [0, 1, LARGE - 1, LARGE, LARGE + 1, 5 * HUGE + 77] {
            let mut v = Vec::with_capacity(size + 3);
            v.extend_from_slice(b"abc");
            let (at, room) = (v.as_ptr(), v.capacity());
            prefer_huge(&mut v);
            assert_eq!((&v[..], v.as_ptr(), v.capacity()), (&b"abc"[..], at, room));
            v.resize(size + 3, 7);
            assert!(v[3..].iter().all(|b| *b == 7) && v.as_ptr() == at);
        }
    }
}
