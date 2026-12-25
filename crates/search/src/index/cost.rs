//! What lucene-rust takes of the heap, reserved before it does. The files it writes are not in
//! here: a [`PackDirectory`](crate::PackDirectory) holds their bytes itself. The numbers are from
//! `tests/heap.rs`, which measures all of it.

use lucene_codecs::stored_fields::FieldValue;
use lucene_index::index_writer::VectorValue;
use lucene_index::merge::SegmentFormat;
use lucene_mvcc::{Change, Document};

/// A file grows by as much as it has, up to this much ([`PackDirectory`](crate::PackDirectory)).
const PIECE_MAX: usize = 8 << 20;
/// Whatever is written or merged.
const FIXED: usize = 1 << 20;
/// An open index, however little is in it.
pub(super) const INDEX: usize = 512 << 10;

/// An open index whose buffers take `bytes` by lucene-rust's count, which is up to a third short.
pub(super) fn buffers(bytes: usize) -> usize {
    INDEX.saturating_add(bytes).saturating_add(bytes / 2)
}

pub(super) fn small(n: u64) -> usize {
    usize::try_from(n).unwrap_or(usize::MAX)
}

/// An open segment with `rows` versions and ends of others, whose files have these names and
/// lengths, once all of the versions ended.
pub(super) fn open(rows: usize, files: impl IntoIterator<Item = (String, u64)>) -> u64 {
    // The keys that the ends are of are decoded, and sorted by when they ended.
    let of = |(name, len): (String, u64)| match name.as_str() {
        "mvcc.versions" => len.saturating_mul(2),
        _ => len / 8,
    };
    let files = files
        .into_iter()
        .map(of)
        .fold(128 << 10, u64::saturating_add);
    files.saturating_add((rows as u64).saturating_mul(80))
}

/// Writing a segment of `versions` versions with `fields` fields from buffers of `bytes`, of which
/// `ends` are ends of others.
pub(super) fn seal(versions: usize, fields: usize, bytes: usize, ends: usize) -> usize {
    let each = fields.saturating_mul(128).saturating_add(384);
    let versions = versions.saturating_mul(each);
    bytes
        .saturating_add(ends.saturating_mul(3))
        .saturating_add(versions)
        .saturating_add(FIXED)
}

/// The files with `rows` vectors of `dims` dimensions, beyond what these take once: they are there a second
/// time in their clusters, with a code of a bit for each dimension, and the last that ends takes its bytes
/// twice for a moment, and some for how it grew ([`PackDirectory`](crate::PackDirectory)).
pub(super) fn vectors(rows: usize, dims: usize) -> usize {
    if dims == 0 {
        return 0;
    }
    let bytes = rows.saturating_mul(4 * dims);
    let codes = rows.saturating_mul(dims / 4 + 64);
    let grown = bytes.min(PIECE_MAX);
    bytes
        .saturating_mul(2)
        .saturating_add(codes)
        .saturating_add(grown)
}

/// The files with keys of `bytes`, beyond what these take once: one has them by number and one in their order,
/// and the last that ends takes its bytes twice for a moment, and some for how it grew.
pub(super) fn keys(bytes: usize) -> usize {
    bytes.saturating_mul(2).saturating_add(bytes.min(PIECE_MAX))
}

/// Merging segments that take `heap` while they are open, whose files have these names and lengths.
pub(super) fn merge(heap: usize, files: impl IntoIterator<Item = (String, u64)>) -> usize {
    // Terms and columns are decoded; vectors are copied, and clustered from a sample.
    let of = |(name, len): (String, u64)| {
        let format = name.rsplit('.').next().map(SegmentFormat::for_extension);
        let vectors = format == Some(Some(SegmentFormat::KnnVectors));
        len.saturating_mul(if vectors { 2 } else { 5 })
    };
    let files = files.into_iter().map(of).fold(0, u64::saturating_add);
    small(files)
        .saturating_add(heap.saturating_mul(2))
        .saturating_add(2 * FIXED)
}

/// The most that applying `changes` adds to the buffers, with what growing them takes.
pub(super) fn changes(changes: &[Change]) -> usize {
    let of = |c: &Change| 256 + c.key.len() + c.doc.as_ref().map_or(0, document);
    2 * changes.iter().map(of).sum::<usize>()
}

fn document(doc: &Document) -> usize {
    let Document {
        inverted,
        points,
        vectors,
        doc_values,
    } = doc;
    let terms = inverted.iter().flat_map(|f| f.terms.iter());
    let terms = terms.map(|t| 96 + t.term.len() + 4 * t.positions.len());
    let values = points.iter().chain(doc_values);
    let values = values.map(|v| match &v.value {
        FieldValue::Binary(b) => 32 + b.len(),
        _ => 40,
    });
    let vectors = vectors.iter().map(|v| match &v.value {
        VectorValue::Float32(v) => 64 + 4 * v.len(),
        VectorValue::Byte(v) => 64 + v.len(),
    });
    terms.chain(values).chain(vectors).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `tests/heap.rs` shows that these are enough. This holds them, since a set keeps what
    /// [`open`] said, for whoever opens the segment later.
    #[test]
    fn the_formulas_stay_as_they_were_measured() {
        const KIB: usize = 1 << 10;
        let files = |names: &[(&str, u64)]| -> Vec<(String, u64)> {
            names.iter().map(|(n, len)| ((*n).into(), *len)).collect()
        };
        assert_eq!(buffers(1_000), 512 * KIB + 1_500);
        let sizes = files(&[("mvcc.versions", 1_000), ("_0.cfs", 8_000)]);
        assert_eq!(open(10, sizes), 128 * 1024 + 2_000 + 1_000 + 800);
        assert_eq!(seal(10, 3, 5_000, 700), 1024 * KIB + 5_000 + 2_100 + 7_680);
        let sizes = files(&[("_0.vec", 1_000), ("_0.doc", 100)]);
        assert_eq!(merge(5_000, sizes), 2048 * KIB + 10_000 + 2_000 + 500);

        assert_eq!(vectors(1_000, 0), 0);
        assert_eq!(vectors(10, 1_000), 80_000 + 3_140 + 40_000);
        assert_eq!(vectors(10_000, 1_000), 80_000_000 + 3_140_000 + (8 << 20));

        let of = |doc: Document| {
            changes(&[Change {
                key: b"key".to_vec(),
                doc: Some(doc),
            }])
        };
        let empty = of(Document::default());
        assert_eq!(empty, 2 * 259);
        let text = ["a", "bcd", "a"].map(str::to_owned);
        let text = of(Document::default().with_text(0, &text));
        assert_eq!(text - empty, 2 * (97 + 8 + 99 + 4));
        let vector = of(Document::default().with_vector("v", vec![0.0; 10]));
        assert_eq!(vector - empty, 2 * 104);
        let mut small = Document::default().with_vector("v", vec![0.0]);
        small.vectors[0].value = VectorValue::Byte(vec![0; 10].into());
        assert_eq!(of(small) - empty, 2 * 74);
        let bytes = of(Document::default().with_bytes(1, b"12345"));
        assert_eq!(bytes - empty, 2 * 37);
        let number = of(Document::default().with_number(1, 7));
        assert_eq!(number - empty, 2 * 40);
    }
}
