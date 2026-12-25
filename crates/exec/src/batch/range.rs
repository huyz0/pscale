//! Runs of a column's rows: appended, dropped from the front, and picked with nulls between.

use super::{Column, Values, offset};
use crate::bitmap::Bitmap;
use crate::error::Result;

impl Column {
    /// Appends rows `from..to` of `src`, which has this type.
    pub(crate) fn extend_range(&mut self, src: &Column, from: usize, to: usize) -> Result<()> {
        let had = self.len();
        macro_rules! each {
            ($($kind:ident)*) => {
                match (&mut self.values, &src.values) {
                    $((Values::$kind(o), Values::$kind(v)) => o.extend_from_slice(&v[from..to]),)*
                    (Values::Bytes { offsets, data }, Values::Bytes { offsets: o, data: d }) => {
                        let (first, last) = (o[from], o[to]);
                        let shift = data.len();
                        offset(shift + (last - first) as usize)?;
                        data.extend_from_slice(&d[first as usize..last as usize]);
                        let ends = o[from + 1..=to].iter();
                        offsets.extend(ends.map(|end| end - first + shift as u32));
                    }
                    _ => unreachable!("columns of one type are laid out alike"),
                }
            };
        }
        each!(Bool I16 I32 I64 F32 F64 U128 Interval Numeric);
        if self.validity.is_some() || src.validity.is_some() {
            let bits = self.validity.get_or_insert_with(|| Bitmap::all_set(had));
            // An emptied one stands for rows that are all valid.
            bits.extend_set(had);
            (from..to).for_each(|i| bits.push(src.is_valid(i)));
        }
        Ok(())
    }

    /// Drops the first `n` rows.
    pub(crate) fn drop_front(&mut self, n: usize) {
        let len = self.len();
        macro_rules! each {
            ($($kind:ident)*) => {
                match &mut self.values {
                    $(Values::$kind(v) => drop(v.drain(..n)),)*
                    Values::Bytes { offsets, data } => {
                        let first = offsets[n];
                        data.drain(..first as usize);
                        offsets.drain(..n);
                        offsets.iter_mut().for_each(|o| *o -= first);
                    }
                }
            };
        }
        each!(Bool I16 I32 I64 F32 F64 U128 Interval Numeric);
        if let Some(bits) = &mut self.validity {
            // In place: where it goes is never after where it comes from.
            (n..len).for_each(|i| bits.set(i - n, bits.get(i)));
            bits.truncate(len - n);
        }
    }

    /// The rows at `picks`, null where that is [`Column::NO_ROW`].
    pub(crate) fn pick(&self, picks: &[u32]) -> Result<Column> {
        if !picks.contains(&Column::NO_ROW) {
            return Ok(self.gather(picks));
        }
        let mut out = Column::with_capacity(self.ty, picks.len())?;
        let mut bits = Bitmap::all_clear(picks.len());
        let some = |i: u32| i != Column::NO_ROW;
        macro_rules! each {
            ($($kind:ident)*) => {
                match (&mut out.values, &self.values) {
                    $((Values::$kind(o), Values::$kind(v)) => {
                        let none = Default::default();
                        o.extend(picks.iter().map(|&i| if some(i) { v[i as usize] } else { none }));
                    })*
                    (Values::Bytes { offsets, data }, v @ Values::Bytes { .. }) => {
                        for &i in picks {
                            if some(i) {
                                data.extend_from_slice(v.bytes(i as usize));
                            }
                            offsets.push(offset(data.len())?);
                        }
                    }
                    _ => unreachable!("columns of one type are laid out alike"),
                }
            };
        }
        each!(Bool I16 I32 I64 F32 F64 U128 Interval Numeric);
        for (to, &i) in picks.iter().enumerate() {
            if some(i) && self.is_valid(i as usize) {
                bits.set(to, true);
            }
        }
        out.validity = Some(bits);
        Ok(out)
    }

    /// What [`Column::pick`] takes for a row that is not there.
    pub(crate) const NO_ROW: u32 = u32::MAX;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{Datum, SqlType};

    fn both() -> [Column; 2] {
        let ints =
            [Some(1), None, Some(3), Some(4), None].map(|v| v.map_or(Datum::Null, Datum::Int4));
        let text = [Some("a"), Some(""), None, Some("long one"), Some("z")]
            .map(|v| v.map_or(Datum::Null, |s| Datum::Text(s.into())));
        [
            Column::from_datums(SqlType::INT4, &ints).unwrap(),
            Column::from_datums(SqlType::TEXT, &text).unwrap(),
        ]
    }

    fn rows(c: &Column) -> Vec<Datum> {
        (0..c.len()).map(|i| c.datum(i)).collect()
    }

    #[test]
    fn runs_are_appended_dropped_and_picked() {
        for c in both() {
            let all = rows(&c);
            for from in 0..=5 {
                for to in from..=5 {
                    // Behind rows that are all valid, and behind none.
                    let mut out = c.gather(&[0]);
                    out.extend_range(&c, from, to).unwrap();
                    assert_eq!(rows(&out)[1..], all[from..to]);
                    assert_eq!(rows(&out)[0], all[0]);
                }
                let mut rest = c.clone();
                rest.drop_front(from);
                assert_eq!(rows(&rest), all[from..]);
                rest.extend_range(&c, 0, 2).unwrap();
                assert_eq!(rows(&rest)[5 - from..], all[..2]);
            }
            let got = rows(&c.pick(&[3, Column::NO_ROW, 1, 3]).unwrap());
            assert_eq!(
                got,
                [all[3].clone(), Datum::Null, all[1].clone(), all[3].clone()]
            );
            assert_eq!(
                rows(&c.pick(&[3, 0]).unwrap()),
                [all[3].clone(), all[0].clone()]
            );
        }
    }
}
