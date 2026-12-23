//! [`PackDirectory`]: the files of one segment, in locked memory, as the directory that
//! lucene-rust reads and writes.

use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
use std::io;
use std::ops::Range;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use lucene_store::directory::temp_file_name;
use lucene_store::{
    Directory, FsIndexOutput, Input, Lock, LockFactory, OutputSink, SingleInstanceLockFactory,
};
use pscale_blob::BlobError;
use pscale_pager::Space;

use crate::memory::{Kept, Locked, Room};
use crate::pack::{PackWriter, Placed};
use crate::{Error, Result};

/// The first piece of a file that is being written. Each next one is as large as the file is
/// by then, up to [`PIECE_MAX`].
const PIECE_MIN: usize = 8 << 10;
const PIECE_MAX: usize = 8 << 20;

/// Where files lie.
enum Body {
    /// All of them are in memory.
    Whole(Kept),
    /// Some are read a page at a time.
    Paged {
        space: Space,
        /// The memory of what stays.
        _head: Locked,
    },
}

/// A finished file.
#[derive(Clone)]
struct File {
    body: Arc<Body>,
    at: Range<usize>,
}

impl File {
    fn bytes(&self) -> &[u8] {
        let all = match &*self.body {
            Body::Whole(span) => span.as_ref(),
            // SAFETY: what is read may turn to zeros, so lucene-rust checks what it finds in a file where it
            // uses it, and a reader asks at its end whether it was there: a search its watch, and what reads
            // the head alone, which stays until the pages are closed, `Pages::check`.
            #[allow(unsafe_code)]
            Body::Paged { space, .. } => unsafe { space.bytes() },
        };
        &all[self.at.clone()]
    }
}

impl AsRef<[u8]> for File {
    #[inline]
    fn as_ref(&self) -> &[u8] {
        self.bytes()
    }
}

/// By name; none while it is being written.
type Files = Arc<Mutex<BTreeMap<String, Option<File>>>>;

fn lock(files: &Files) -> MutexGuard<'_, BTreeMap<String, Option<File>>> {
    files
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// One segment's files. Those that lucene-rust has open outlive it, and everything stays in
/// memory until the last is dropped, which zeroes it.
///
/// One made by [`PackDirectory::create`] is for a seal or a merge to write; one that
/// [`open`](crate::open::open) reads from a pack cannot be written. Once the database is
/// revoked, no file opens and no write succeeds.
pub struct PackDirectory {
    room: Room,
    files: Files,
    /// Of one that was read from a pack.
    body: Option<Arc<Body>>,
    writable: bool,
    temp: AtomicU64,
    locks: SingleInstanceLockFactory,
}

impl PackDirectory {
    /// An empty one to write to, for `room`'s database.
    pub fn create(room: Room) -> Self {
        Self::with(room, None, Vec::new())
    }

    /// The segment whose plaintext is `span`, with its files in `files`.
    pub(crate) fn read_only(room: Room, span: Kept, files: Vec<(String, Range<usize>)>) -> Self {
        Self::with(room, Some(Body::Whole(span)), files)
    }

    /// The segment that `space` has, whose head takes `head`.
    pub(crate) fn paged(
        room: Room,
        space: Space,
        head: Locked,
        files: Vec<(String, Range<usize>)>,
    ) -> Self {
        Self::with(room, Some(Body::Paged { space, _head: head }), files)
    }

    /// Its pages, if it has any.
    pub(crate) fn space(&self) -> Option<&Space> {
        match self.body.as_deref()? {
            Body::Whole(_) => None,
            Body::Paged { space, .. } => Some(space),
        }
    }

    fn with(room: Room, body: Option<Body>, files: Vec<(String, Range<usize>)>) -> Self {
        let body = body.map(Arc::new);
        let file = |(name, at)| {
            let file = body.clone().map(|body| File { body, at });
            (name, file)
        };
        PackDirectory {
            room,
            files: Arc::new(Mutex::new(files.into_iter().map(file).collect())),
            writable: body.is_none(),
            body,
            temp: AtomicU64::new(0),
            locks: SingleInstanceLockFactory::new(),
        }
    }

    /// The finished files' names and lengths, for [`PackWriter::estimate`].
    pub fn sizes(&self) -> Vec<(String, u64)> {
        let files = lock(&self.files);
        let sizes = files.iter().filter_map(|(name, file)| {
            let len = file.as_ref()?.at.len() as u64;
            Some((name.clone(), len))
        });
        sizes.collect()
    }

    /// Seals the files into `pack`, as one segment of the directory's database. Refused while a
    /// file is being written.
    pub fn seal_into(&self, pack: &mut PackWriter<'_>) -> Result<Placed> {
        let db = self.room.db();
        self.room.check().map_err(|_| Error::Revoked(db))?;
        if self.space().is_some() {
            // It came from a pack, and reading it here might read zeros.
            return Err(Error::Internal("a search segment is written again"));
        }
        let files = lock(&self.files).clone();
        let mut of: Vec<(&str, &[u8])> = Vec::with_capacity(files.len());
        for (name, file) in &files {
            let file = file.as_ref();
            let file = file.ok_or(Error::Internal("a search file is still being written"))?;
            of.push((name, file.bytes()));
        }
        pack.add(db, &of)
    }

    fn check(&self) -> io::Result<()> {
        self.room.check().map_err(told)?;
        let closed = self.space().map_or(Ok(()), Space::check);
        closed.map_err(io::Error::other)
    }

    fn check_writable(&self) -> io::Result<()> {
        if self.writable {
            return self.check();
        }
        let why = "a segment read from a pack is not written to";
        Err(io::Error::new(io::ErrorKind::ReadOnlyFilesystem, why))
    }

    fn output(&self, name: &str) -> FsIndexOutput {
        let sink = Writing {
            room: self.room.clone(),
            pieces: Vec::new(),
            left: 0,
            len: 0,
            name: name.to_owned(),
            files: Arc::clone(&self.files),
        };
        FsIndexOutput::from_sink(name, Box::new(sink))
    }
}

/// What a directory's caller gets for `e`, which stays in the error's sources: those of an
/// `io::Error` begin below what it holds, and lucene-rust's own errors show none above it.
#[derive(Debug)]
struct Told(BlobError);

impl std::fmt::Display for Told {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

impl std::error::Error for Told {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.0)
    }
}

pub(crate) fn told(e: BlobError) -> io::Error {
    io::Error::other(Told(e))
}

fn not_found(name: &str) -> io::Error {
    io::Error::new(io::ErrorKind::NotFound, name.to_owned())
}

impl Directory for PackDirectory {
    fn list_all(&self) -> lucene_store::Result<Vec<String>> {
        Ok(lock(&self.files).keys().cloned().collect())
    }

    fn open(&self, name: &str) -> lucene_store::Result<Input> {
        self.check()?;
        let file = lock(&self.files).get(name).cloned().flatten();
        let file = file.ok_or_else(|| not_found(name))?;
        Ok(Input::external(file))
    }

    fn file_length(&self, name: &str) -> lucene_store::Result<u64> {
        let files = lock(&self.files);
        let file = files.get(name).ok_or_else(|| not_found(name))?;
        Ok(file.as_ref().map_or(0, |f| f.at.len() as u64))
    }

    fn create_output(&self, name: &str) -> lucene_store::Result<FsIndexOutput> {
        self.check_writable()?;
        match lock(&self.files).entry(name.to_owned()) {
            Entry::Vacant(free) => free.insert(None),
            Entry::Occupied(_) => {
                return Err(io::Error::new(io::ErrorKind::AlreadyExists, name).into());
            }
        };
        Ok(self.output(name))
    }

    fn create_temp_output(
        &self,
        prefix: &str,
        suffix: &str,
    ) -> lucene_store::Result<FsIndexOutput> {
        self.check_writable()?;
        loop {
            let n = self.temp.fetch_add(1, Ordering::Relaxed);
            let name = temp_file_name(prefix, suffix, n);
            if let Entry::Vacant(free) = lock(&self.files).entry(name.clone()) {
                free.insert(None);
                return Ok(self.output(&name));
            }
        }
    }

    /// Nothing: a segment is durable once its pack is.
    fn sync(&self, _names: &[String]) -> lucene_store::Result<()> {
        Ok(self.check_writable()?)
    }

    fn rename(&self, source: &str, dest: &str) -> lucene_store::Result<()> {
        self.check_writable()?;
        let mut files = lock(&self.files);
        let file = files.remove(source).ok_or_else(|| not_found(source))?;
        files.insert(dest.to_owned(), file);
        Ok(())
    }

    fn delete_file(&self, name: &str) -> lucene_store::Result<()> {
        self.check_writable()?;
        let file = lock(&self.files).remove(name);
        file.map(drop).ok_or_else(|| not_found(name).into())
    }

    fn sync_meta_data(&self) -> lucene_store::Result<()> {
        Ok(self.check_writable()?)
    }

    fn obtain_lock(&self, name: &str) -> lucene_store::Result<Box<dyn Lock>> {
        self.locks.obtain_lock(self, name)
    }
}

/// A file being written: pieces, since its length is not known, copied into one span at the end.
struct Writing {
    room: Room,
    pieces: Vec<Kept>,
    /// Bytes left in the last piece.
    left: usize,
    len: usize,
    name: String,
    files: Files,
}

impl Writing {
    fn write(&mut self, mut bytes: &[u8]) -> std::result::Result<(), BlobError> {
        self.room.check()?;
        while !bytes.is_empty() {
            if self.left == 0 {
                let len = self.len.clamp(PIECE_MIN, PIECE_MAX);
                self.pieces.push(self.room.span(len)?);
                self.left = len;
            }
            let Some(piece) = self.pieces.last_mut() else {
                break;
            };
            let to = piece.span.bytes_mut();
            let at = to.len() - self.left;
            let (now, later) = bytes.split_at(bytes.len().min(self.left));
            to[at..at + now.len()].copy_from_slice(now);
            self.left -= now.len();
            self.len += now.len();
            bytes = later;
        }
        Ok(())
    }

    fn join(&mut self) -> std::result::Result<Kept, BlobError> {
        if self.pieces.len() == 1
            && self.left == 0
            && let Some(whole) = self.pieces.pop()
        {
            return Ok(whole);
        }
        let mut whole = self.room.span(self.len)?;
        let mut rest = whole.span.bytes_mut();
        // Each piece goes as soon as it is copied.
        for piece in self.pieces.drain(..) {
            let from = piece.as_ref();
            let (to, next) = rest.split_at_mut(from.len().min(rest.len()));
            to.copy_from_slice(&from[..to.len()]);
            rest = next;
        }
        Ok(whole)
    }
}

impl OutputSink for Writing {
    fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.write(bytes).map_err(told)
    }

    fn finish(mut self: Box<Self>) -> io::Result<()> {
        let span = self.join().map_err(told)?;
        self.room.check().map_err(told)?;
        let at = 0..self.len;
        let body = Arc::new(Body::Whole(span));
        // A file deleted meanwhile stays deleted.
        if let Some(file) = lock(&self.files).get_mut(&self.name) {
            *file = Some(File { body, at });
        }
        Ok(())
    }
}
