//! What `sys` is where no kernel lets a process fetch its own pages: opening it is refused, so
//! nothing else here can be called.

use std::io;

/// See `crate::sys` on Linux.
pub const PAGE: usize = 64 << 10;

pub enum Faults {}

pub struct NotTaken {
    pub left: bool,
    pub error: io::Error,
}

impl Faults {
    pub fn open() -> io::Result<Self> {
        Err(io::ErrorKind::Unsupported.into())
    }

    pub fn next(&self, _millis: i32) -> io::Result<Option<usize>> {
        match *self {}
    }
}

pub enum Region {}

impl Region {
    pub fn new(faults: &Faults, _pages: usize, _locked: bool) -> io::Result<Self> {
        match *faults {}
    }

    pub fn base(&self) -> usize {
        match *self {}
    }

    pub fn bytes(&self) -> &[u8] {
        match *self {}
    }

    pub fn put(&self, _faults: &Faults, _page: usize, _bytes: &[u8]) -> io::Result<()> {
        match *self {}
    }

    pub fn put_zeros(&self, _faults: &Faults, _page: usize) -> io::Result<()> {
        match *self {}
    }

    pub fn wake(&self, _faults: &Faults, _page: usize) {
        match *self {}
    }

    pub fn take(&self, _page: usize, _wipe: impl FnOnce(&mut [u8])) -> Result<(), NotTaken> {
        match *self {}
    }

    pub fn blank(&self, _page: usize) {
        match *self {}
    }

    pub fn unmap(&mut self) {
        match *self {}
    }

    pub fn wipe(&mut self, _pages: impl Iterator<Item = usize>, _wipe: impl FnMut(&mut [u8])) {
        match *self {}
    }
}
