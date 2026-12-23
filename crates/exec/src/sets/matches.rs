//! `regexp_matches` and `regexp_split_to_table`: one match after another,
//! as rows are asked for.

use pscale_regex::Flags;

use super::{Args, valid};
use crate::arrays::push_groups;
use crate::batch::{Column, Values, offset};
use crate::error::Result;
use crate::eval::room::Room;
use crate::func::regex::{after, flags_of, options_of};
use crate::scalar::eval::Env;
use crate::scalar::patterns::matching;
use crate::types::TypeKind;
use crate::types::array::{ArrayWriter, Dim};

/// How far the matches of a pattern have been found.
#[derive(Debug)]
pub(crate) struct Found {
    flags: Flags,
    /// Whether there may be more than one.
    all: bool,
    /// Where the next is looked for; `None` after the last.
    from: Option<usize>,
    /// Where the last one that parts the text ended.
    done: usize,
    /// Where the last one ended.
    last: usize,
}

fn text(args: Args<'_>, i: usize) -> &[u8] {
    args.columns[i].values.bytes(args.row)
}

impl Found {
    /// Reads the options.
    pub(super) fn new(args: Args<'_>, splits: bool) -> Result<Found> {
        let options = match args.columns.len() {
            3 => text(args, 2),
            _ => b"",
        };
        let (flags, all) = match splits {
            true => (options_of(options, "regexp_split_to_table()")?, true),
            false => flags_of(options)?,
        };
        Ok(Found {
            flags,
            all,
            from: Some(0),
            done: 0,
            last: 0,
        })
    }

    /// Appends an array of the groups of each match.
    pub(super) fn matches(
        &mut self,
        args: Args<'_>,
        out: &mut Column,
        room: usize,
        env: &Env<'_>,
    ) -> Result<usize> {
        let (s, p) = (text(args, 0), text(args, 1));
        let mut writer = ArrayWriter::new(TypeKind::Text, env.budget);
        rows(out, env, |give| {
            matching(env, p, self.flags, s, |m| {
                let mut n = 0;
                while let (true, Some(from)) = (n < room, self.from) {
                    let Some(span) = m.find(from, m.groups())? else {
                        self.from = None;
                        break;
                    };
                    self.from = after(s, span).filter(|_| self.all);
                    give(&mut |data| {
                        writer.start(data);
                        push_groups(m, s, &mut writer, data)?;
                        let len = writer.len() as i32;
                        writer.finish(&[Dim { len, lower: 1 }], data);
                        Ok(())
                    })?;
                    n += 1;
                }
                Ok(n)
            })
        })
    }

    /// Appends the parts of the text between the matches, as
    /// `regexp_split_to_array` has them.
    pub(super) fn parts(
        &mut self,
        args: Args<'_>,
        out: &mut Column,
        room: usize,
        env: &Env<'_>,
    ) -> Result<usize> {
        let (s, p) = (text(args, 0), text(args, 1));
        rows(out, env, |give| {
            matching(env, p, self.flags | Flags::NOSUB, s, |m| {
                let mut n = 0;
                while n < room && self.done <= s.len() {
                    let found = match self.from {
                        Some(from) => m.find(from, 0)?,
                        None => None,
                    };
                    let Some(span) = found else {
                        // The rest is the last part.
                        let rest = &s[self.done..];
                        give(&mut |data| {
                            data.extend_from_slice(rest);
                            Ok(())
                        })?;
                        (self.from, self.done) = (None, s.len() + 1);
                        n += 1;
                        break;
                    };
                    self.from = after(s, span);
                    if span.start < s.len() && span.end > self.last {
                        let part = &s[self.done..span.start];
                        give(&mut |data| {
                            data.extend_from_slice(part);
                            Ok(())
                        })?;
                        self.done = span.end;
                        n += 1;
                    }
                    self.last = span.end;
                }
                Ok(n)
            })
        })
    }
}

/// Appends a string.
pub(super) type Write<'w> = &'w mut dyn FnMut(&mut Vec<u8>) -> Result<()>;

/// Has `f` append rows to a column of strings, whose memory counts: a match
/// may be long and each hold most of the text.
pub(super) fn rows(
    out: &mut Column,
    env: &Env<'_>,
    f: impl FnOnce(&mut dyn FnMut(Write<'_>) -> Result<()>) -> Result<usize>,
) -> Result<usize> {
    let Values::Bytes { offsets, data } = &mut out.values else {
        unreachable!("{} is not stored so", out.ty)
    };
    let before = (offsets.len(), data.len());
    let mut room = Room::new(env.budget);
    let n = f(&mut |write| {
        write(data)?;
        offsets.push(offset(data.len())?);
        room.grow(data.len())
    });
    let n = n.inspect_err(|_| {
        // The column goes on without these rows.
        offsets.truncate(before.0);
        data.truncate(before.1);
    })?;
    if let Some(charge) = room.charge() {
        out.charge = Some(charge);
    }
    valid(out);
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::super::{Gen, Paths, SetFunc};
    use super::*;
    use crate::arrays::{ArrayFunc, ArrayOp};
    use crate::memory::MemoryBudget;
    use crate::scalar::eval::Patterns;
    use crate::types::array::ArrayRef;
    use crate::types::{Datum, SqlType};

    fn column(s: &str) -> Column {
        Column::from_datums(SqlType::TEXT, &[Datum::Text(s.into())]).unwrap()
    }

    /// Every row of `func` over the arguments, so many at a time.
    fn all(func: SetFunc, args: &[&str], room: usize, env: &Env<'_>) -> Result<Vec<Datum>> {
        let columns: Vec<Column> = args.iter().map(|a| column(a)).collect();
        let args = Args {
            columns: &columns,
            row: 0,
        };
        let ty = match func {
            SetFunc::Matches => SqlType::of(TypeKind::Text.array().unwrap()),
            _ => SqlType::TEXT,
        };
        let mut out = [Column::with_capacity(ty, 1)?];
        let mut set = func.start(args, &mut Paths::default(), env)?;
        while !matches!(set, Gen::Done) {
            let before = out[0].len();
            let n = set.fill(args, &mut Paths::default(), &mut out, room, env, &mut None)?;
            assert_eq!(out[0].len() - before, n);
            assert!(n <= room, "{n} rows where {room} were asked for");
        }
        Ok((0..out[0].len()).map(|i| out[0].datum(i)).collect())
    }

    #[test]
    fn rows_are_the_same_however_many_are_asked_for() {
        let text = "aab b  éab,b ba";
        let patterns = Patterns::new(None);
        let kept = Env {
            patterns: Some(&patterns),
            ..Env::default()
        };
        for p in [
            "b", "", "a*", "(a)|b", "(?<=a)b", "\\s*", "$", "^", "z", "(?=b)",
        ] {
            let split = ArrayOp::Call(ArrayFunc::by_oid(2767).unwrap());
            let args = [text, p].map(|t| Datum::Text(t.into()));
            let ty = SqlType::of(TypeKind::Text.array().unwrap());
            let Datum::Array(b) = split.call(&args, ty, &kept).unwrap() else {
                panic!("an array")
            };
            let parts: Vec<Datum> = ArrayRef::of(&b).datums().collect();
            let found = all(SetFunc::Matches, &[text, p, "g"], 100, &kept).unwrap();
            let once = all(SetFunc::Matches, &[text, p], 100, &kept).unwrap();
            assert_eq!(once, found[..found.len().min(1)]);
            for room in [1, 2, 3, 7] {
                for env in [&kept, &Env::default()] {
                    assert_eq!(all(SetFunc::Split, &[text, p], room, env).unwrap(), parts);
                    let again = all(SetFunc::Matches, &[text, p, "g"], room, env).unwrap();
                    assert_eq!(again, found, "{p}");
                }
            }
        }
    }

    #[test]
    fn long_matches_count_against_the_query() {
        let text = "x".repeat(300_000);
        let budget = MemoryBudget::new(2 << 20);
        let env = Env {
            budget: Some(&budget),
            ..Env::default()
        };
        // Each of ten groups holds all of the text.
        let p = format!("{}x+{}", "(".repeat(10), ")".repeat(10));
        let e = all(SetFunc::Matches, &[&text, &p], 10, &env).unwrap_err();
        assert_eq!(e.state.code(), "53200");
        assert_eq!(budget.used(), 0);
        let few = all(SetFunc::Matches, &[&text[..1_000], &p], 10, &env);
        assert_eq!(few.unwrap().len(), 1);
    }
}
