//! The code of a batch that goes from one node to another: the live rows, column by column, each as its
//! buffers are, with the lowest byte first.

use super::{Batch, Bitmap, Column, Sel, Values};
use crate::row;
use crate::types::{Field, Interval, Numeric};

/// Appends the live rows of `batch` to `out`.
pub fn put(batch: &Batch, out: &mut Vec<u8>) {
    let live = batch.live();
    // A batch has some thousand rows.
    out.extend_from_slice(&(live.len() as u32).to_le_bytes());
    for c in &batch.columns {
        put_validity(c.validity.as_ref(), live, out);
        put_values(&c.values, live, out);
    }
}

/// Takes a batch of columns with the types of `schema` off the front of `bytes`. None if there is none.
pub fn take(bytes: &mut &[u8], schema: &[Field]) -> Option<Batch> {
    let rows = u32::from_le_bytes(some(bytes, 4)?.try_into().ok()?) as usize;
    let column = |f: &Field| {
        let validity = take_validity(bytes, rows)?;
        let mut values = Values::with_capacity(f.ty, 0).ok()?;
        take_values(bytes, rows, &mut values)?;
        if let Values::Bytes { offsets, data } = &values {
            let is_there = |i| validity.as_ref().is_none_or(|v: &Bitmap| v.get(i));
            row::are_whole(f.ty.kind, (offsets, data), is_there).then_some(())?;
        }
        Some(Column {
            ty: f.ty,
            values,
            validity,
            charge: None,
        })
    };
    let columns = schema.iter().map(column).collect::<Option<_>>()?;
    Some(Batch::new(columns, rows))
}

fn some<'a>(bytes: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
    let (some, left) = bytes.split_at_checked(n)?;
    *bytes = left;
    Some(some)
}

/// A byte that says whether there are nulls, then a bit for each row if so.
fn put_validity(bits: Option<&Bitmap>, live: Sel<'_>, out: &mut Vec<u8>) {
    let Some(bits) = bits.filter(|b| live.any(|i| !b.get(i))) else {
        out.push(0);
        return;
    };
    out.push(1);
    let gathered;
    let words = match live {
        Sel::All(n) if n == bits.len() => bits.words(),
        _ => {
            let mut some = Bitmap::all_set(0);
            live.for_each(|i| some.push(bits.get(i)));
            gathered = some;
            gathered.words()
        }
    };
    out.extend(words.iter().flat_map(|w| w.to_le_bytes()));
}

fn take_validity(bytes: &mut &[u8], rows: usize) -> Option<Option<Bitmap>> {
    match some(bytes, 1)? {
        [0] => Some(None),
        [1] => {
            let words = some(bytes, rows.div_ceil(64) * 8)?.as_chunks::<8>().0;
            let words = words.iter().map(|w| u64::from_le_bytes(*w));
            Some(Some(Bitmap::of_words(words, rows)))
        }
        _ => None,
    }
}

/// Appends the values of `v` at `live`, `N` bytes each.
fn put_fixed<const N: usize, T: Copy>(
    v: &[T],
    live: Sel<'_>,
    out: &mut Vec<u8>,
    bytes: impl Fn(T) -> [u8; N],
) {
    let start = out.len();
    out.resize(start + live.len() * N, 0);
    let to = out[start..].as_chunks_mut::<N>().0;
    match live {
        Sel::All(n) => to
            .iter_mut()
            .zip(&v[..n])
            .for_each(|(to, x)| *to = bytes(*x)),
        Sel::Some(s) => {
            let picked = s.iter().map(|i| v[*i as usize]);
            to.iter_mut().zip(picked).for_each(|(to, x)| *to = bytes(x));
        }
    }
}

fn put_values(values: &Values, live: Sel<'_>, out: &mut Vec<u8>) {
    match values {
        Values::Bool(v) => put_fixed(v, live, out, |x| [x]),
        Values::I16(v) => put_fixed(v, live, out, i16::to_le_bytes),
        Values::I32(v) => put_fixed(v, live, out, i32::to_le_bytes),
        Values::I64(v) => put_fixed(v, live, out, i64::to_le_bytes),
        Values::F32(v) => put_fixed(v, live, out, f32::to_le_bytes),
        Values::F64(v) => put_fixed(v, live, out, f64::to_le_bytes),
        Values::U128(v) => put_fixed(v, live, out, u128::to_le_bytes),
        Values::Interval(v) => {
            put_fixed(v, live, out, |x| x.months.to_le_bytes());
            put_fixed(v, live, out, |x| x.days.to_le_bytes());
            put_fixed(v, live, out, |x| x.micros.to_le_bytes());
        }
        Values::Numeric(v) => {
            put_fixed(v, live, out, |x| x.mantissa.to_le_bytes());
            put_fixed(v, live, out, |x| x.scale.to_le_bytes());
        }
        Values::Bytes { offsets, data } => {
            // Where each ends, then all of them.
            let (first, mut end) = (offsets[0], 0u32);
            if let Sel::All(n) = live {
                put_fixed(&offsets[1..], live, out, |o| (o - first).to_le_bytes());
                out.extend_from_slice(&data[first as usize..offsets[n] as usize]);
                return;
            }
            live.for_each(|i| {
                end += offsets[i + 1] - offsets[i];
                out.extend_from_slice(&end.to_le_bytes());
            });
            live.for_each(|i| out.extend_from_slice(values.bytes(i)));
        }
    }
}

/// `rows` values of `N` bytes each.
fn take_fixed<const N: usize, T>(
    bytes: &mut &[u8],
    rows: usize,
    of: impl Fn([u8; N]) -> T,
) -> Option<Vec<T>> {
    let all = some(bytes, rows.checked_mul(N)?)?.as_chunks::<N>().0;
    Some(all.iter().map(|b| of(*b)).collect())
}

fn take_values(bytes: &mut &[u8], rows: usize, values: &mut Values) -> Option<()> {
    match values {
        Values::Bool(v) => {
            *v = take_fixed(bytes, rows, |[x]| x)?;
            v.iter().all(|x| *x <= 1).then_some(())?;
        }
        Values::I16(v) => *v = take_fixed(bytes, rows, i16::from_le_bytes)?,
        Values::I32(v) => *v = take_fixed(bytes, rows, i32::from_le_bytes)?,
        Values::I64(v) => *v = take_fixed(bytes, rows, i64::from_le_bytes)?,
        Values::F32(v) => *v = take_fixed(bytes, rows, f32::from_le_bytes)?,
        Values::F64(v) => *v = take_fixed(bytes, rows, f64::from_le_bytes)?,
        Values::U128(v) => *v = take_fixed(bytes, rows, u128::from_le_bytes)?,
        Values::Interval(v) => {
            let months = take_fixed(bytes, rows, i32::from_le_bytes)?;
            let days = take_fixed(bytes, rows, i32::from_le_bytes)?;
            let micros = take_fixed(bytes, rows, i64::from_le_bytes)?;
            let all = months.into_iter().zip(days).zip(micros);
            *v = all
                .map(|((months, days), micros)| Interval {
                    months,
                    days,
                    micros,
                })
                .collect();
        }
        Values::Numeric(v) => {
            let mantissas = take_fixed(bytes, rows, i128::from_le_bytes)?;
            let scales = take_fixed(bytes, rows, u16::from_le_bytes)?;
            let all = mantissas.into_iter().zip(scales);
            *v = all
                .map(|(mantissa, scale)| Numeric::of_parts(mantissa, scale))
                .collect::<Option<_>>()?;
        }
        Values::Bytes { offsets, data } => {
            let mut last = 0;
            offsets.reserve_exact(rows);
            for end in some(bytes, rows.checked_mul(4)?)?.as_chunks::<4>().0 {
                let end = u32::from_le_bytes(*end);
                (end >= last).then_some(())?;
                offsets.push(end);
                last = end;
            }
            *data = some(bytes, last as usize)?.to_vec();
        }
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ExecError;
    use crate::testgen::{Rng, random_batch};
    use crate::types::array::{Dim, build};
    use crate::types::{Datum, SqlType, TypeKind};

    /// As text, in which a NaN is one.
    fn rows(b: &Batch) -> Vec<String> {
        (0..b.rows()).map(|i| format!("{:?}", b.row(i))).collect()
    }

    fn there(b: &Batch, schema: &[Field]) -> Batch {
        let mut out = vec![9];
        put(b, &mut out);
        let mut left = &out[1..];
        let got = take(&mut left, schema).unwrap();
        assert!(left.is_empty());
        for cut in (1..out.len()).step_by(1 + out.len() / 32) {
            assert_eq!(take(&mut &out[1..cut], schema), None, "cut at {cut}");
        }
        got
    }

    #[test]
    fn a_batch_comes_back_with_its_live_rows() {
        for seed in 0..60 {
            let mut rng = Rng::new(seed);
            let n = rng.below(150) as usize;
            let (schema, mut batch) = random_batch(&mut rng, n);
            assert_eq!(rows(&there(&batch, &schema)), rows(&batch), "seed {seed}");
            batch.sel = Some((0..n as u32).filter(|_| rng.chance(2)).collect());
            let got = there(&batch, &schema);
            assert_eq!((got.sel.is_none(), rows(&got)), (true, rows(&batch)));
        }
    }

    /// Those that the random tables have none of.
    #[test]
    fn columns_of_every_layout_come_back() {
        let of = |kind, some: &[Datum]| {
            let ty = SqlType::of(kind);
            let column = Column::from_datums(ty, some).unwrap();
            let batch = Batch::new(vec![column], some.len());
            assert_eq!(there(&batch, &[Field::new("", ty, true)]), batch);
        };
        let interval = Interval {
            months: -1,
            days: 2,
            micros: 1 << 40,
        };
        of(
            TypeKind::Interval,
            &[Datum::Interval(interval), Datum::Null],
        );
        of(TypeKind::Uuid, &[Datum::Uuid([3; 16])]);
        of(TypeKind::Int2, &[Datum::Int2(-7), Datum::Int2(7)]);
        of(TypeKind::Float4, &[Datum::Float4(1.5)]);
        of(TypeKind::Numeric, &[Datum::Numeric(Numeric::NAN)]);
        of(TypeKind::Bytea, &[Datum::Bytea([1, 2].into()), Datum::Null]);
    }

    fn array(of: &[Option<i32>]) -> Box<[u8]> {
        let dims = [Dim {
            len: of.len() as i32,
            lower: 1,
        }];
        let each = |i: usize| Ok::<_, ExecError>(of[i].map_or(Datum::Null, Datum::Int4));
        build(TypeKind::Int4, &dims, each).unwrap()
    }

    #[test]
    fn what_is_no_batch_is_refused() {
        let schema = [Field::new("", SqlType::TEXT, true)];
        let of = |bytes: &[u8]| take(&mut &bytes[..], &schema);
        assert!(of(&[1, 0, 0, 0, 0, 1, 0, 0, 0, b'a']).is_some());
        // Neither with nulls nor without.
        assert_eq!(of(&[1, 0, 0, 0, 2, 1, 0, 0, 0, b'a']), None);
        // The second ends before the first.
        let back = [2, 0, 0, 0, 0, 2, 0, 0, 0, 1, 0, 0, 0, b'a', b'b'];
        assert_eq!(of(&back), None);
        // Its parts are not what the type has.
        let array = Datum::Array(array(&[Some(1), None]));
        let of = |schema: &[Field], bytes: &[u8]| take(&mut &bytes[..], schema);
        let schema = [Field::new(
            "",
            SqlType::of(TypeKind::Int4.array().unwrap()),
            true,
        )];
        let column = Column::from_datums(schema[0].ty, &[array]).unwrap();
        let mut said = Vec::new();
        put(&Batch::new(vec![column], 1), &mut said);
        assert!(of(&schema, &said).is_some());
        *said.last_mut().unwrap() ^= 0x40;
        assert_eq!(of(&schema, &said), None);
        let text = [Field::new("", SqlType::TEXT, true)];
        assert_eq!(of(&text, &[1, 0, 0, 0, 0, 1, 0, 0, 0, 0xff]), None);
        let numeric = [Field::new("", SqlType::of(TypeKind::Numeric), true)];
        for (mantissa, scale, is_one) in [
            (i128::MAX, 0, true),
            (i128::MIN, 0, false),
            (-1, u16::MAX, true),
            (2, u16::MAX, false),
        ] {
            let parts = [&mantissa.to_le_bytes()[..], &scale.to_le_bytes()].concat();
            let said = [&[1, 0, 0, 0, 0], &parts[..]].concat();
            assert_eq!(of(&numeric, &said).is_some(), is_one, "{mantissa} {scale}");
        }
        // More rows than bytes.
        assert_eq!(of(&text, &[0xff; 12]), None);
        let schema = [Field::new("", SqlType::BOOL, true)];
        assert_eq!(take(&mut &[1, 0, 0, 0, 0, 2][..], &schema), None);
    }
}
