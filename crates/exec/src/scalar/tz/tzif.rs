//! A compiled zone file (RFC 8536), as `tzloadbody` of Postgres's
//! `localtime.c` reads it.

use super::posix;
use super::state::{Kind, State};

/// The header's length, and where its six counts start.
const HEADER: usize = 44;
const COUNTS: usize = 20;

fn be32(b: &[u8], at: usize) -> Option<i32> {
    let b = b.get(at..at + 4)?;
    Some(i32::from_be_bytes(b.try_into().ok()?))
}

fn be64(b: &[u8], at: usize) -> Option<i64> {
    let b = b.get(at..at + 8)?;
    Some(i64::from_be_bytes(b.try_into().ok()?))
}

/// The six counts of a header: `isutcnt`, `isstdcnt`, `leapcnt`,
/// `timecnt`, `typecnt`, `charcnt`.
fn counts(b: &[u8]) -> Option<[usize; 6]> {
    let mut c = [0; 6];
    for (i, c) in c.iter_mut().enumerate() {
        *c = usize::try_from(be32(b, COUNTS + 4 * i)?).ok()?;
    }
    b.starts_with(b"TZif").then_some(c)
}

/// The zone in `file`, a version 2 file without leap seconds.
pub(super) fn read(file: &[u8]) -> Option<State> {
    // The first block repeats the second in 32 bits.
    let [ut, std, leap, times, types, chars] = counts(file)?;
    let skipped = HEADER + times * 5 + types * 6 + chars + leap * 8 + std + ut;
    let b = file.get(skipped..)?;
    let [ut, std, leap, times, types, chars] = counts(b)?;
    if leap != 0 {
        return None;
    }
    let mut s = State::default();
    let mut at = HEADER;
    for i in 0..times {
        s.ats.push(be64(b, at + 8 * i)?);
    }
    at += 8 * times;
    s.types = b.get(at..at + times)?.to_vec();
    at += times;
    for i in 0..types {
        s.kinds.to_mut().push(Kind {
            offset: be32(b, at + 6 * i)?,
            dst: b.get(at + 6 * i + 4)? != &0,
            name: *b.get(at + 6 * i + 5)?,
        });
    }
    at += 6 * types;
    s.chars = b.get(at..at + chars)?.to_vec().into();
    at += chars + std + ut;
    if let Some(rest) = posix::parse(b.get(at..)?.trim_ascii()) {
        extend(&mut s, rest);
    }
    let known = |n: &u8| usize::from(*n) < s.kinds.len();
    if s.kinds.is_empty() || !s.types.iter().all(known) {
        return None;
    }
    s.settle();
    Some(s)
}

/// Continues the table by the rule at the file's end.
fn extend(s: &mut State, rest: State) {
    let base = s.kinds.len();
    for k in rest.kinds.iter() {
        let name = [rest.abbreviation(*k).as_bytes(), b"\0"].concat();
        // Its abbreviation is one the file has, as a rule.
        let found = (0..s.chars.len()).find(|&i| s.chars[i..].starts_with(&name));
        let at = found.unwrap_or_else(|| {
            let end = s.chars.len();
            s.chars.to_mut().extend_from_slice(&name);
            end
        });
        s.kinds.to_mut().push(Kind {
            name: at as u8,
            ..*k
        });
    }
    // Trailing transitions that change nothing.
    while let [.., a, b] = s.types[..]
        && a == b
    {
        s.ats.pop();
        s.types.pop();
    }
    let last = s.ats.last().copied().unwrap_or(i64::MIN);
    for (at, ty) in rest.ats.iter().zip(&rest.types) {
        if *at > last {
            s.ats.push(*at);
            s.types.push(base as u8 + ty);
        }
    }
}
