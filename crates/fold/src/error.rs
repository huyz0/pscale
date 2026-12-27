//! Why storage work stopped.

use pscale_blob::BlobError;
use pscale_bucket::ManifestError;
use pscale_bucket::manifest::Work;

/// Why a job did not finish. What it wrote is found again: by its next try, or by a later leader
/// through the log.
#[derive(Debug)]
pub enum FoldError {
    /// The tenure is over.
    Over,
    /// The object store failed.
    Blob(BlobError),
    /// The manifest could not be read or written.
    Manifest(ManifestError),
    /// An SST could not be read or built.
    Sst(pscale_sst::Error),
    /// A file did not pass its check, or did not get as far for what it is made of, and was not installed
    /// (OQ-121): this node's `times` in a row for `work`, 0 if that could not be noted.
    Refused {
        /// What it was for.
        work: Work,
        /// How often in a row.
        times: u32,
        /// What is wrong with it.
        why: pscale_sst::Error,
    },
    /// Other leaders keep replacing the manifest.
    Contended,
    /// A frozen part without the record that froze it: a bug in the host.
    Unclaimed,
    /// The bucket has a folder in this tenure already.
    Taken,
    /// A read below what compactions keep: `40001`.
    Stale,
    /// The group's log refused a record.
    Log,
}

impl std::fmt::Display for FoldError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Over => f.write_str("the leader's term is over"),
            Self::Blob(e) => write!(f, "object store: {e}"),
            Self::Manifest(e) => e.fmt(f),
            Self::Sst(e) => e.fmt(f),
            Self::Refused { work, times, why } => {
                let what = match work {
                    Work::Fold => "a file of new rows",
                    Work::Merge => "a merged file",
                };
                write!(
                    f,
                    "{what} did not pass its check ({why}) and was not installed, so no row is lost. \
                     In a row on this node: {times}. If no other node says so, suspect this one's \
                     processor or memory"
                )
            }
            Self::Contended => f.write_str("the manifest changed on every try"),
            Self::Taken => f.write_str("a second folder of one bucket in one term"),
            Self::Stale => f.write_str("the versions read were compacted away"),
            Self::Log => f.write_str("the group's log refused the record"),
            Self::Unclaimed => f.write_str("a frozen part without its freeze record"),
        }
    }
}

impl std::error::Error for FoldError {}

impl From<BlobError> for FoldError {
    fn from(e: BlobError) -> Self {
        Self::Blob(e)
    }
}

impl From<ManifestError> for FoldError {
    fn from(e: ManifestError) -> Self {
        Self::Manifest(e)
    }
}

impl From<pscale_sst::Error> for FoldError {
    fn from(e: pscale_sst::Error) -> Self {
        Self::Sst(e)
    }
}
