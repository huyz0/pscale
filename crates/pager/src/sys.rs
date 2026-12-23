//! What the pager asks of the kernel: `userfaultfd` and the mappings it serves. All of the
//! crate's `unsafe` is here, one call a block.

use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::ptr::{NonNull, null_mut};
use std::sync::Mutex;

/// The unit in which pages come and go: a whole number of the kernel's pages.
pub const PAGE: usize = 64 << 10;

const UFFD_API: u64 = 0xAA;
const UFFD_USER_MODE_ONLY: libc::c_int = 1;
const UFFD_EVENT_PAGEFAULT: u8 = 0x12;
const UFFDIO_API: libc::c_ulong = 0xC018_AA3F;
const UFFDIO_REGISTER: libc::c_ulong = 0xC020_AA00;
const UFFDIO_WAKE: libc::c_ulong = 0x8010_AA02;
const UFFDIO_COPY: libc::c_ulong = 0xC028_AA03;
const UFFDIO_ZEROPAGE: libc::c_ulong = 0xC020_AA04;
const REGISTER_MISSING: u64 = 1;

#[repr(C)]
struct Api {
    api: u64,
    features: u64,
    ioctls: u64,
}

#[repr(C)]
struct Range {
    start: u64,
    len: u64,
}

#[repr(C)]
struct Register {
    range: Range,
    mode: u64,
    ioctls: u64,
}

#[repr(C)]
struct Copy {
    dst: u64,
    src: u64,
    len: u64,
    mode: u64,
    copied: i64,
}

#[repr(C)]
struct Zero {
    range: Range,
    mode: u64,
    zeroed: i64,
}

/// `struct uffd_msg`: 32 bytes, of which a fault uses the kind and the address.
#[repr(C)]
#[derive(Default)]
struct Message {
    event: u8,
    _reserved: [u8; 7],
    _flags: u64,
    address: u64,
    _more: u64,
}

fn done(rc: libc::c_int) -> io::Result<()> {
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// The process's `userfaultfd`.
pub struct Faults(OwnedFd);

impl Faults {
    /// Refused where the kernel, or a container's rules, have none.
    pub fn open() -> io::Result<Self> {
        let flags = libc::O_CLOEXEC | libc::O_NONBLOCK;
        // For faults of user code only, which needs no privilege.
        let fd = Self::create(flags | UFFD_USER_MODE_ONLY).or_else(|_| Self::create(flags))?;
        let mut api = Api {
            api: UFFD_API,
            features: 0,
            ioctls: 0,
        };
        // SAFETY: `UFFDIO_API` reads and writes one `Api`, which `api` is.
        #[allow(unsafe_code)]
        done(unsafe { libc::ioctl(fd.as_raw_fd(), UFFDIO_API, &raw mut api) })?;
        Ok(Self(fd))
    }

    fn create(flags: libc::c_int) -> io::Result<OwnedFd> {
        // SAFETY: the call takes a number and no pointer.
        #[allow(unsafe_code)]
        let fd = unsafe { libc::syscall(libc::SYS_userfaultfd, flags) };
        let fd = libc::c_int::try_from(fd).ok().filter(|fd| *fd >= 0);
        let fd = fd.ok_or_else(io::Error::last_os_error)?;
        // SAFETY: the kernel just gave this descriptor to nobody else.
        #[allow(unsafe_code)]
        Ok(unsafe { OwnedFd::from_raw_fd(fd) })
    }

    /// The address of the next fault, or nothing once `millis` have passed (never, below 0).
    pub fn next(&self, millis: libc::c_int) -> io::Result<Option<usize>> {
        let mut poll = libc::pollfd {
            fd: self.0.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: `poll` is one `pollfd`, as the count says.
        #[allow(unsafe_code)]
        let ready = unsafe { libc::poll(&raw mut poll, 1, millis) };
        if ready <= 0 {
            return Ok(None);
        }
        let mut message = Message::default();
        let len = size_of::<Message>();
        // SAFETY: the kernel writes at most `len` bytes, the size of `message`, of which every
        // pattern of bits is a value.
        #[allow(unsafe_code)]
        let read = unsafe { libc::read(self.0.as_raw_fd(), (&raw mut message).cast(), len) };
        if usize::try_from(read).is_ok_and(|n| n == len) {
            let fault = message.event == UFFD_EVENT_PAGEFAULT;
            return Ok(fault.then_some(message.address as usize));
        }
        // Somebody's fault that was served meanwhile.
        match io::Error::last_os_error() {
            e if e.kind() == io::ErrorKind::WouldBlock => Ok(None),
            e if e.kind() == io::ErrorKind::Interrupted => Ok(None),
            e => Err(e),
        }
    }
}

/// Address space for `pages` pages, none of them there. A thread that touches a missing one waits
/// until it is put there.
///
/// Behind them, between two pages that nobody can touch, is the *exit*: where a page is moved to
/// when it is taken away. Left to choose a place, the kernel may take one next to a region without
/// pages, make both one mapping, and then forget to report the faults of all of it (seen on 6.18).
pub struct Region {
    base: NonNull<u8>,
    pages: usize,
    locked: bool,
    /// None once a move failed, since the kernel may have given the place to somebody else.
    pub exit: Mutex<Option<usize>>,
    /// Has the next page that leaves fail to give its place back, as without memory.
    #[cfg(test)]
    pub refuse: std::sync::atomic::AtomicBool,
}

// SAFETY: a region is an address and a length. What reaches its bytes is `bytes`, for whole pages
// that are there and that only `take` and `Drop` write, and calls of the kernel, which are atomic to each other.
#[allow(unsafe_code)]
unsafe impl Send for Region {}

// SAFETY: as for `Send`.
#[allow(unsafe_code)]
unsafe impl Sync for Region {}

impl Region {
    /// Registered with `faults`, out of core dumps, and locked in RAM page by page as they come if `locked`.
    pub fn new(faults: &Faults, pages: usize, locked: bool) -> io::Result<Self> {
        let invalid = || io::Error::new(io::ErrorKind::InvalidInput, "a region of this size");
        let len = pages.checked_mul(PAGE).filter(|len| *len > 0);
        let len = len.ok_or_else(invalid)?;
        // One page more than the exit and its neighbours need, so that a page of ours can begin at a
        // multiple of its size: what a fault's address says, then, is its page.
        let whole = len.checked_add(BEHIND + PAGE).ok_or_else(invalid)?;
        let at = reserve(null_mut(), whole, 0)?;
        let start = at.next_multiple_of(PAGE);
        let before = start - at;
        unmap(at, before);
        unmap(start + len + BEHIND, PAGE - before);
        let base = NonNull::new(start as *mut u8).ok_or_else(invalid)?;
        let region = Region {
            base,
            pages,
            locked,
            exit: Mutex::new(Some(start + len + PAGE)),
            #[cfg(test)]
            refuse: Default::default(),
        };
        let protection = libc::PROT_READ | libc::PROT_WRITE;
        // SAFETY: the mapping just made, up to what lies behind its pages.
        #[allow(unsafe_code)]
        done(unsafe { libc::mprotect(base.as_ptr().cast(), len, protection) })?;
        region.advise(0..pages, libc::MADV_DONTDUMP)?;
        region.lock(0..pages)?;
        let mut register = Register {
            range: region.range(0..pages),
            mode: REGISTER_MISSING,
            ioctls: 0,
        };
        // SAFETY: `UFFDIO_REGISTER` reads and writes one `Register`, for the mapping just made.
        #[allow(unsafe_code)]
        done(unsafe { libc::ioctl(faults.0.as_raw_fd(), UFFDIO_REGISTER, &raw mut register) })?;
        Ok(region)
    }

    /// Where it begins.
    pub fn base(&self) -> usize {
        self.base.as_ptr() as usize
    }

    /// Has the kernel keep every page of `pages` in RAM that is there or comes.
    fn lock(&self, pages: std::ops::Range<usize>) -> io::Result<()> {
        if !self.locked {
            return Ok(());
        }
        let Range { start, len } = self.range(pages);
        let at = start as *const libc::c_void;
        // SAFETY: a part of this region's mapping, which lives as long as `self`.
        #[allow(unsafe_code)]
        done(unsafe { libc::mlock2(at, len as usize, libc::MLOCK_ONFAULT) })
    }

    fn unlock(&self, pages: std::ops::Range<usize>) -> io::Result<()> {
        let Range { start, len } = self.range(pages);
        // SAFETY: a part of this region's mapping; nothing in it changes.
        #[allow(unsafe_code)]
        done(unsafe { libc::munlock(start as *const libc::c_void, len as usize) })
    }

    fn advise(&self, pages: std::ops::Range<usize>, advice: libc::c_int) -> io::Result<()> {
        let Range { start, len } = self.range(pages);
        // SAFETY: a part of this region's mapping. None of the kinds of advice in this module change
        // what is in it.
        #[allow(unsafe_code)]
        done(unsafe { libc::madvise(start as *mut libc::c_void, len as usize, advice) })
    }

    fn range(&self, pages: std::ops::Range<usize>) -> Range {
        assert!(pages.start <= pages.end && pages.end <= self.pages);
        Range {
            start: (self.base() + pages.start * PAGE) as u64,
            len: (pages.len() * PAGE) as u64,
        }
    }

    /// All of it. Whoever reads a page that is missing waits for it.
    pub fn bytes(&self) -> &[u8] {
        // SAFETY: the mapping lives as long as `self` and is initialized: a page is what was put
        // there, whole, before it can be read. Nothing writes to a page that is there: `take` moves it
        // out first, and what comes in its place is the same bytes, or zeros, which the caller
        // is told to throw away (`Watch`).
        #[allow(unsafe_code)]
        unsafe {
            std::slice::from_raw_parts(self.base.as_ptr(), self.pages * PAGE)
        }
    }

    /// Puts `bytes`, a whole page, at `page`, which is missing, and lets go on who waits for it. After an
    /// error a part of it may be there.
    pub fn put(&self, faults: &Faults, page: usize, bytes: &[u8]) -> io::Result<()> {
        assert_eq!(bytes.len(), PAGE);
        let mut at = 0;
        while at < PAGE {
            let mut copy = Copy {
                dst: self.range(page..page + 1).start + at as u64,
                src: bytes[at..].as_ptr() as u64,
                len: (PAGE - at) as u64,
                mode: 0,
                copied: 0,
            };
            // SAFETY: reads `len` bytes, which `bytes` has from `at` on, and writes missing pages of this
            // region, which nobody has a view of yet.
            #[allow(unsafe_code)]
            let rc = unsafe { libc::ioctl(faults.0.as_raw_fd(), UFFDIO_COPY, &raw mut copy) };
            match done(rc) {
                Ok(()) => return Ok(()),
                Err(_) if copy.copied > 0 => {
                    at += copy.copied as usize;
                }
                Err(e) => again(&e)?,
            }
        }
        Ok(())
    }

    /// Puts zeros at `page`, or at what is missing of it, and lets go on who waits for it.
    pub fn put_zeros(&self, faults: &Faults, page: usize) -> io::Result<()> {
        let mut range = self.range(page..page + 1);
        while range.len > 0 {
            let (start, len) = (range.start, range.len);
            let mut zero = Zero {
                range: Range { start, len },
                mode: 0,
                zeroed: 0,
            };
            // SAFETY: writes missing pages of this region, as `put` does.
            #[allow(unsafe_code)]
            let rc = unsafe { libc::ioctl(faults.0.as_raw_fd(), UFFDIO_ZEROPAGE, &raw mut zero) };
            match done(rc) {
                Ok(()) => return Ok(()),
                Err(_) if zero.zeroed > 0 => {
                    range.start += zero.zeroed as u64;
                    range.len -= zero.zeroed as u64;
                }
                Err(e) if e.raw_os_error() == Some(libc::EEXIST) => {
                    range.start += SMALLEST;
                    range.len -= SMALLEST.min(range.len);
                }
                Err(e) => again(&e)?,
            }
        }
        self.wake(faults, page);
        Ok(())
    }

    /// Lets go on who waits for `page`: it is there, or they fault again.
    pub fn wake(&self, faults: &Faults, page: usize) {
        let mut range = self.range(page..page + 1);
        // SAFETY: `UFFDIO_WAKE` reads one `Range`, which lies in this region.
        #[allow(unsafe_code)]
        let _ = unsafe { libc::ioctl(faults.0.as_raw_fd(), UFFDIO_WAKE, &raw mut range) };
    }

    /// Takes away `page`, which is there or zeros, in one step: a reader finds the page or waits for
    /// it. `wipe` sees what was there before it is given back.
    pub fn take(&self, page: usize, wipe: impl FnOnce(&mut [u8])) -> Result<(), NotTaken> {
        let stays = |error| NotTaken { left: false, error };
        let left = |error| NotTaken { left: true, error };
        let mut exit = self.exit.lock().unwrap_or_else(|e| e.into_inner());
        let from = self.range(page..page + 1).start as usize as *mut libc::c_void;
        let gone = || stays(io::Error::other("no place to move a page to"));
        let to = exit.ok_or_else(gone)?;
        if self.locked {
            // Moving a part of a locked mapping unlocks all of it, and the kernel goes on counting the part as
            // locked. For the time of the move this page alone is not.
            self.unlock(page..page + 1).map_err(stays)?;
        }
        // It comes back once all went well.
        *exit = None;
        let place = to as *mut libc::c_void;
        let flags = libc::MREMAP_MAYMOVE | libc::MREMAP_FIXED | libc::MREMAP_DONTUNMAP;
        // SAFETY: moves one page of this region to its exit, which nothing uses and nobody else has.
        // Its old place stays mapped and registered, and is missing.
        #[allow(unsafe_code)]
        let moved = unsafe { libc::mremap(from, PAGE, PAGE, flags, place) };
        if moved == libc::MAP_FAILED {
            let error = io::Error::last_os_error();
            // If that fails too, there is no more to do.
            let _ = self.lock(page..page + 1);
            return Err(stays(error));
        }
        // SAFETY: the page just moved, of `PAGE` bytes, that nobody else knows of.
        #[allow(unsafe_code)]
        wipe(unsafe { std::slice::from_raw_parts_mut(place.cast(), PAGE) });
        #[cfg(test)]
        if self.refuse.load(std::sync::atomic::Ordering::Relaxed) {
            return Err(left(io::Error::other("refused")));
        }
        // In its place, so that the exit is never free for others to map.
        reserve(place, PAGE, libc::MAP_FIXED).map_err(left)?;
        *exit = Some(to);
        if self.locked {
            self.lock(page..page + 1).map_err(left)?;
        }
        Ok(())
    }

    /// Zeroes `page`, which is there, where it is, for when the kernel does not move it. Whoever reads it
    /// meanwhile has to throw away what it finds.
    pub fn blank(&self, page: usize) {
        let at = self.range(page..page + 1).start as usize as *mut u64;
        for word in 0..PAGE / size_of::<u64>() {
            // SAFETY: a word of one page of this region, mapped as long as `self`, and aligned. Its readers have been
            // told of a failure (`Watch`): they see bytes or zeros, as if the kernel had put zeros there.
            #[allow(unsafe_code)]
            unsafe {
                at.wrapping_add(word).write_volatile(0);
            }
        }
    }

    /// Gives the address space back, with what is there. The region has no pages from then on.
    pub fn unmap(&mut self) {
        let len = std::mem::take(&mut self.pages) * PAGE;
        let exit = self.exit.get_mut().unwrap_or_else(|e| e.into_inner());
        if len == 0 {
            // It went before.
        } else if exit.is_some() {
            unmap(self.base(), len + BEHIND);
        } else {
            unmap(self.base(), len + PAGE);
            unmap(self.base() + len + 2 * PAGE, PAGE);
        }
    }

    /// Wipes `pages`, which are there. Nobody may read the region any more.
    pub fn wipe(&mut self, pages: impl Iterator<Item = usize>, mut wipe: impl FnMut(&mut [u8])) {
        for page in pages {
            let at = self.range(page..page + 1).start as usize as *mut u8;
            // SAFETY: one page of this region, and `&mut self` leaves no view of it.
            #[allow(unsafe_code)]
            wipe(unsafe { std::slice::from_raw_parts_mut(at, PAGE) });
        }
    }
}

impl Drop for Region {
    fn drop(&mut self) {
        self.unmap();
    }
}

/// Why a page could not be taken away.
pub struct NotTaken {
    /// Whether it is gone, wiped, all the same: then what comes in its place would not be locked, or
    /// could not leave.
    pub left: bool,
    /// What the kernel said.
    pub error: io::Error,
}

/// The kernel's smallest page, of which a page of ours is some.
const SMALLEST: u64 = 4 << 10;

/// The exit of a region and the pages around it.
const BEHIND: usize = 3 * PAGE;

/// Maps `len` bytes that nobody can touch: where the kernel likes it, or in place of what is at
/// `at` with `MAP_FIXED`, which has to be this module's.
fn reserve(at: *mut libc::c_void, len: usize, fixed: libc::c_int) -> io::Result<usize> {
    let flags = libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE | fixed;
    // SAFETY: a new mapping. It replaces one only if the caller says so, and then the exit of a
    // region, whose page nobody has a view of any more.
    #[allow(unsafe_code)]
    let at = unsafe { libc::mmap(at, len, libc::PROT_NONE, flags, -1, 0) };
    if at == libc::MAP_FAILED {
        return Err(io::Error::last_os_error());
    }
    Ok(at as usize)
}

/// Whether to try once more after `e`: the address space was changing.
fn again(e: &io::Error) -> io::Result<()> {
    match e.raw_os_error() {
        Some(libc::EAGAIN | libc::EINTR) => Ok(()),
        _ => Err(io::Error::from_raw_os_error(e.raw_os_error().unwrap_or(0))),
    }
}

/// Unmaps what this module mapped and nobody has a view of.
fn unmap(at: usize, len: usize) {
    if len > 0 {
        // SAFETY: a mapping of this module's: a region that is dropped, or its margins.
        #[allow(unsafe_code)]
        let gone = unsafe { libc::munmap(at as *mut libc::c_void, len) };
        debug_assert_eq!(gone, 0);
    }
}
