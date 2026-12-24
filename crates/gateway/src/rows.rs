//! A query's batches as the wire sends them.

use pscale_exec::batch::{Batch, Column, Values};
use pscale_exec::memory::MemoryBudget;
use pscale_exec::scalar::array::Printer;
use pscale_exec::scalar::bits::Bits;
use pscale_exec::scalar::bytes::{format_bytea, format_uuid};
use pscale_exec::scalar::datetime::{format_date, format_timestamp};
use pscale_exec::scalar::net::Net;
use pscale_exec::scalar::ops::{packed_out, word_out};
use pscale_exec::scalar::text::{format_float4, format_float8};
use pscale_exec::scalar::time::{format_time, format_timetz};
use pscale_exec::scalar::timestamptz::format_timestamptz;
use pscale_exec::scalar::{ByteaOutput, Style, format_interval};
use pscale_exec::types::array::ArrayRef;
use pscale_exec::types::{Numeric, TimeTz, TypeKind};
use pscale_sql::OutputColumn;
use pscale_wire::{Field, Format, Output};

use crate::arrays;
use crate::bits;
use crate::error::{Result, fail};
use crate::nets;
use crate::vectors;

/// What one column needs beside the batch's own buffers, kept from batch to batch.
#[derive(Default)]
struct Scratch {
    valid: Vec<u8>,
    offsets: Vec<u32>,
    data: Vec<u8>,
    text: String,
}

/// What `jsonb_send` writes first.
pub(crate) const JSONB_VERSION: u8 = 1;
/// What stands before a `jsonpath` in binary.
pub(crate) const JSONPATH_VERSION: u8 = 1;

/// The longest text a session keeps the memory of.
const KEPT: usize = 1 << 20;

/// Sends batches, keeping its buffers.
#[derive(Default)]
pub(crate) struct Sender {
    columns: Vec<Scratch>,
    rows: Vec<u32>,
}

impl Sender {
    /// Sends `n` of `batch`'s live rows, from the `from`th on. The text of arrays and
    /// documents counts against `budget`: it can be far longer than they are.
    pub(crate) fn send(
        &mut self,
        batch: &Batch,
        (from, n): (usize, usize),
        style: &Style,
        formats: &[Format],
        budget: &MemoryBudget,
        out: &mut Output<'_>,
    ) -> Result<()> {
        // What the texts of those take, until they are sent.
        let mut held = Vec::new();
        let sent = self.write(batch, (from, n), style, formats, budget, &mut held, out);
        // A session keeps what an ordinary batch needs.
        if !held.is_empty() {
            for s in &mut self.columns {
                if s.text.capacity() > KEPT {
                    s.text = String::new();
                }
                if s.data.capacity() > KEPT {
                    s.data = Vec::new();
                }
            }
        }
        sent
    }

    #[allow(clippy::too_many_arguments)]
    fn write<'b>(
        &mut self,
        batch: &Batch,
        (from, n): (usize, usize),
        style: &Style,
        formats: &[Format],
        budget: &'b MemoryBudget,
        held: &mut Vec<Printer<'b>>,
        out: &mut Output<'_>,
    ) -> Result<()> {
        self.rows.clear();
        let selection = match &batch.sel {
            Some(sel) => Some(&sel[from..from + n]),
            None if from == 0 && n == batch.len => None,
            None => {
                // A batch has at most a few thousand rows.
                self.rows.extend(from as u32..(from + n) as u32);
                Some(&*self.rows)
            }
        };
        if self.columns.len() < batch.columns.len() {
            self.columns
                .resize_with(batch.columns.len(), Scratch::default);
        }
        let columns: Vec<pscale_wire::Column<'_>> = self
            .columns
            .iter_mut()
            .zip(&batch.columns)
            .enumerate()
            .map(|(i, (s, c))| {
                let printer = || Printer::new(Some(budget));
                s.column(c, selection, style, Format::pick(formats, i), printer, held)
            })
            .collect::<Result<_>>()?;
        out.batch(&pscale_wire::Batch {
            columns: &columns,
            rows: batch.len,
            selection,
        });
        Ok(())
    }
}

impl Scratch {
    fn column<'a, 'b>(
        &'a mut self,
        c: &'a Column,
        rows: Option<&[u32]>,
        style: &Style,
        format: Format,
        printer: impl FnOnce() -> Printer<'b>,
        held: &mut Vec<Printer<'b>>,
    ) -> Result<pscale_wire::Column<'a>> {
        use pscale_wire::Values as W;
        let Scratch {
            valid,
            offsets,
            data,
            text,
        } = self;
        valid.clear();
        if let Some(v) = &c.validity {
            let words = v.words().iter();
            valid.extend(words.flat_map(|w| w.to_le_bytes()));
        }
        offsets.clear();
        data.clear();
        text.clear();
        let shown = format == Format::Text;
        if !shown && matches!(c.ty.kind.element().unwrap_or(c.ty.kind), TypeKind::AclItem) {
            return fail(
                b"42883",
                "no binary output function available for type aclitem",
            );
        }
        let values = match &c.values {
            Values::Bool(v) => {
                let byte = |b: &[u8]| (0..).zip(b).fold(0, |all, (i, one)| all | one << i);
                data.extend(v.chunks(8).map(byte));
                W::Bool(data)
            }
            Values::I16(v) => W::Int16(v),
            Values::I32(v) if c.ty.kind == TypeKind::Date => match shown {
                true => texts(v, (offsets, text), |d, out| {
                    format_date(*d, style.date, out)
                }),
                false => bytes(v, (offsets, data), |d, out| {
                    out.extend_from_slice(&d.to_be_bytes())
                }),
            },
            Values::I32(v) => W::Int32(v),
            Values::I64(v) if c.ty.kind == TypeKind::Timestamp && shown => {
                texts(v, (offsets, text), |t, out| {
                    format_timestamp(*t, style.date, out)
                })
            }
            Values::I64(v) if c.ty.kind == TypeKind::TimestampTz && shown => {
                texts(v, (offsets, text), |t, out| {
                    format_timestamptz(*t, style, out)
                })
            }
            Values::I64(v) if c.ty.kind == TypeKind::Time && shown => {
                texts(v, (offsets, text), |t, out| format_time(*t, out))
            }
            Values::I64(v) if c.ty.kind.is_oid() => match shown {
                true if c.ty.kind.is_reg() => texts(v, (offsets, text), |x, out| {
                    word_out(c.ty.kind, *x, style, out);
                }),
                true => W::Int64(v),
                false => bytes(v, (offsets, data), |x, out| {
                    out.extend_from_slice(&(*x as u32).to_be_bytes());
                }),
            },
            Values::I64(v)
                if matches!(
                    c.ty.kind,
                    TypeKind::Macaddr | TypeKind::Macaddr8 | TypeKind::Money | TypeKind::Char
                ) =>
            {
                match shown {
                    true => texts(v, (offsets, text), |x, out| {
                        word_out(c.ty.kind, *x, style, out)
                    }),
                    false => bytes(v, (offsets, data), |x, out| {
                        nets::send_word(*x, c.ty.kind, out);
                    }),
                }
            }
            // In binary a time or timestamp is its microseconds.
            Values::I64(v) => W::Int64(v),
            Values::F32(v) => match shown {
                true => texts(v, (offsets, text), |x, out| {
                    format_float4(*x, style.float_digits, out)
                }),
                false => bytes(v, (offsets, data), |x, out| {
                    out.extend_from_slice(&x.to_be_bytes());
                }),
            },
            Values::F64(v) if shown && style.float_digits < 1 => {
                texts(v, (offsets, text), |x, out| {
                    format_float8(*x, style.float_digits, out);
                })
            }
            Values::F64(v) => W::Float64(v),
            Values::Interval(v) => match shown {
                true => texts(v, (offsets, text), |x, out| {
                    format_interval(*x, style.interval, out);
                }),
                false => bytes(v, (offsets, data), |x, out| {
                    out.extend_from_slice(&x.micros.to_be_bytes());
                    out.extend_from_slice(&x.days.to_be_bytes());
                    out.extend_from_slice(&x.months.to_be_bytes());
                }),
            },
            Values::U128(v) if c.ty.kind == TypeKind::TimeTz => match shown {
                true => texts(v, (offsets, text), |x, out| {
                    format_timetz(TimeTz::from_key(*x), out);
                }),
                false => bytes(v, (offsets, data), |x, out| {
                    let t = TimeTz::from_key(*x);
                    out.extend_from_slice(&t.micros.to_be_bytes());
                    out.extend_from_slice(&t.zone.to_be_bytes());
                }),
            },
            Values::U128(v) => match shown {
                true => texts(v, (offsets, text), |x, out| {
                    format_uuid(x.to_be_bytes(), out);
                }),
                false => bytes(v, (offsets, data), |x, out| {
                    out.extend_from_slice(&x.to_be_bytes());
                }),
            },
            Values::Numeric(v) => match shown {
                true => texts(v, (offsets, text), |n, out| {
                    use std::fmt::Write;
                    let _ = write!(out, "{n}");
                }),
                false => bytes(v, (offsets, data), |n, out| numeric_send(*n, out)),
            },
            Values::Bytes { offsets: at, data } if c.ty.kind == TypeKind::Bytea => {
                if shown && style.bytea == ByteaOutput::Escape {
                    let each = at.windows(2).map(|w| &data[w[0] as usize..w[1] as usize]);
                    texts(each, (offsets, text), |b, out| {
                        format_bytea(b, style.bytea, out);
                    })
                } else {
                    W::Bytea { offsets: at, data }
                }
            }
            Values::Bytes {
                offsets: at,
                data: b,
            } if matches!(c.ty.kind, TypeKind::Bit | TypeKind::Varbit) => {
                // A null holds no bytes, and no bit string is so.
                let each = at.windows(2).map(|w| &b[w[0] as usize..w[1] as usize]);
                let each = each.map(|b| (!b.is_empty()).then(|| Bits::of(b)));
                if shown {
                    let mut printer = printer();
                    let len = each.clone().flatten().map(Bits::len).sum();
                    let counted = printer.count(len);
                    held.push(printer);
                    counted?;
                    text.reserve(len);
                }
                match shown {
                    true => texts(each, (offsets, text), |v, out| {
                        if let Some(v) = v {
                            v.write(out);
                        }
                    }),
                    false => bytes(each, (offsets, data), |v, out| {
                        if let Some(v) = v {
                            bits::send(v, out);
                        }
                    }),
                }
            }
            Values::Bytes {
                offsets: at,
                data: b,
            } if matches!(c.ty.kind, TypeKind::Inet | TypeKind::Cidr) => {
                // A null holds no bytes, and no address is so.
                let each = at.windows(2).map(|w| &b[w[0] as usize..w[1] as usize]);
                let each = each.map(Net::unpack);
                match shown {
                    true => texts(each, (offsets, text), |net, out| {
                        if let Some(net) = net {
                            net.write(c.ty.kind == TypeKind::Cidr, out);
                        }
                    }),
                    false => bytes(each, (offsets, data), |net, out| {
                        if let Some(net) = net {
                            nets::send(net, c.ty.kind, out);
                        }
                    }),
                }
            }
            Values::Bytes {
                offsets: at,
                data: b,
            } if c.ty.kind == TypeKind::Vector => {
                vectors::column((at, b), rows, shown, (offsets, text, data), printer(), held)?
            }
            Values::Bytes {
                offsets: at,
                data: b,
            } if shown && c.ty.kind.vector_element().is_some() => {
                // A null holds no bytes, and no array is so.
                let each = at.windows(2).map(|w| &b[w[0] as usize..w[1] as usize]);
                texts(each, (offsets, text), |b, out| {
                    if !b.is_empty() {
                        packed_out(c.ty.kind, b, out);
                    }
                })
            }
            Values::Bytes {
                offsets: at,
                data: b,
            } if let Some(element) = c.ty.kind.element().or(c.ty.kind.vector_element()) => {
                // A null holds no bytes, and no array is so.
                let each = at.windows(2).map(|w| &b[w[0] as usize..w[1] as usize]);
                let each = each.map(ArrayRef::new);
                let mut printer = printer();
                offsets.push(0);
                let mut done = Ok(());
                for a in each {
                    if let (Some(a), Ok(())) = (a, &done) {
                        done = match shown {
                            true => printer.print(&a, style, text).map_err(Into::into),
                            false => arrays::send(a, element, &mut printer, data),
                        };
                    }
                    let len = if shown { text.len() } else { data.len() };
                    offsets.push(len as u32);
                }
                // What was written before a refusal is still there.
                held.push(printer);
                done?;
                match shown {
                    true => W::Text {
                        offsets,
                        data: text.as_bytes(),
                    },
                    false => W::Bytea { offsets, data },
                }
            }
            Values::Bytes {
                offsets: at,
                data: b,
            } if matches!(c.ty.kind, TypeKind::Jsonb | TypeKind::JsonPath) => {
                let rows = at.windows(2).map(|w| &b[w[0] as usize..w[1] as usize]);
                offsets.push(0);
                let mut printer = printer();
                // In binary a version stands before the text.
                let before: &[u8] = match c.ty.kind {
                    _ if shown => b"",
                    TypeKind::Jsonb => &[JSONB_VERSION],
                    _ => &[JSONPATH_VERSION],
                };
                let done = printer.documents(c.ty.kind, rows, before, (offsets, data));
                held.push(printer);
                done?;
                match shown {
                    true => W::Text { offsets, data },
                    false => W::Bytea { offsets, data },
                }
            }
            Values::Bytes { offsets, data } => W::Text { offsets, data },
        };
        Ok(pscale_wire::Column {
            values,
            validity: c.validity.as_ref().map(|_| &**valid),
        })
    }
}

fn texts<'a, T>(
    v: impl IntoIterator<Item = T>,
    (offsets, text): (&'a mut Vec<u32>, &'a mut String),
    write: impl Fn(T, &mut String),
) -> pscale_wire::Values<'a> {
    offsets.push(0);
    for x in v {
        write(x, text);
        offsets.push(text.len() as u32);
    }
    pscale_wire::Values::Text {
        offsets,
        data: text.as_bytes(),
    }
}

/// Values already in their binary form, which the wire sends as they are.
fn bytes<'a, T>(
    v: impl IntoIterator<Item = T>,
    (offsets, data): (&'a mut Vec<u32>, &'a mut Vec<u8>),
    write: impl Fn(T, &mut Vec<u8>),
) -> pscale_wire::Values<'a> {
    offsets.push(0);
    for x in v {
        write(x, data);
        offsets.push(data.len() as u32);
    }
    pscale_wire::Values::Bytea { offsets, data }
}

/// `numeric_send`: how many digits in base 10,000, the first one's weight, the sign, the digits
/// after the point, then the digits.
pub(crate) fn numeric_send(n: Numeric, out: &mut Vec<u8>) {
    let mut head = |count: usize, weight: i16, sign: u16, scale: u16| {
        out.extend_from_slice(&(count as u16).to_be_bytes());
        out.extend_from_slice(&weight.to_be_bytes());
        out.extend_from_slice(&sign.to_be_bytes());
        out.extend_from_slice(&scale.to_be_bytes());
    };
    if n.is_special() {
        let sign = match n.mantissa {
            0 => 0xC000,
            1 => 0xD000,
            _ => 0xF000,
        };
        return head(0, 0, sign, if n.is_nan() { 0 } else { 0x20 });
    }
    // The digits from the last, whose group may be part filled by the scale.
    let scale = usize::from(n.scale);
    let mut groups = [0u16; 12];
    let (mut used, mut rest) = (0, n.mantissa.unsigned_abs());
    let partial = scale % 4;
    if partial > 0 {
        let unit = 10u128.pow(partial as u32);
        groups[0] = (rest % unit) as u16 * 10u16.pow(4 - partial as u32);
        rest /= unit;
        used = 1;
    }
    while rest > 0 {
        groups[used] = (rest % 10_000) as u16;
        rest /= 10_000;
        used += 1;
    }
    // Zero groups at the end are not sent; the first of a number is none.
    let low = groups[..used].iter().take_while(|g| **g == 0).count();
    let digits = &groups[low..used];
    let weight = if digits.is_empty() {
        0
    } else {
        used as i16 - 1 - scale.div_ceil(4) as i16
    };
    head(
        digits.len(),
        weight,
        if n.mantissa < 0 { 0x4000 } else { 0 },
        n.scale,
    );
    for d in digits.iter().rev() {
        out.extend_from_slice(&d.to_be_bytes());
    }
}

/// The columns as `RowDescription` tells them.
pub(crate) fn fields(columns: &[OutputColumn]) -> Vec<Field> {
    let one = |c: &OutputColumn| field(&c.name, c.ty.oid, c.ty.typmod);
    columns.iter().map(one).collect()
}

/// A column that is not a table's.
pub(crate) fn field(name: &str, oid: u32, typmod: i32) -> Field {
    Field {
        name: name.to_string(),
        table_oid: 0,
        column: 0,
        type_oid: oid,
        type_size: TypeKind::of_oid(oid).map_or(-1, TypeKind::typlen),
        type_modifier: typmod,
    }
}

#[cfg(test)]
mod tests;
