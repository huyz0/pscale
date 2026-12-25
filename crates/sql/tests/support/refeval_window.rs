//! The reference evaluator's window functions: for each row its frame, found by trying every row
//! of its partition.

use pscale_exec::error::{ExecError, SqlState};
use pscale_exec::expr::{Bound, Exclude, Expr, Frame, FrameMode, WindowFunc};
use pscale_exec::memory::MemoryBudget;
use pscale_exec::ops::run_query;
use pscale_exec::plan::{PhysicalPlan as P, Query, SortKey};
use pscale_exec::scalar::eval::Env;
use pscale_exec::testgen::source::MemSource;
use pscale_exec::types::{Datum, Field};

use super::{Eval, Result, same};

/// The rows of a partition with the place of each one's peers.
struct Part<'a> {
    rows: &'a [Vec<Datum>],
    /// For each row its group's number, first row and the row after its last.
    peers: Vec<(usize, usize, usize)>,
}

/// The distances of a frame's ends: whole numbers, none where the end has no distance.
type Offsets = (Option<i128>, Option<i128>);

fn int(d: &Datum) -> Option<i128> {
    match d {
        Datum::Int8(n) => Some((*n).into()),
        Datum::Int4(n) => Some((*n).into()),
        Datum::Int2(n) => Some((*n).into()),
        _ => None,
    }
}

impl Eval<'_, '_> {
    pub(super) fn window(&mut self, p: &P) -> Result<Vec<Vec<Datum>>> {
        let P::Window {
            input,
            partition,
            order,
            frame,
            calls,
        } = p
        else {
            unreachable!("a window")
        };
        let rows = self.node(input)?;
        let schema = input.schema()?;
        let of = |r: &Vec<Datum>, by: &[usize]| -> Vec<Datum> {
            by.iter().map(|&i| r[i].clone()).collect()
        };
        let mut offsets = [None, None];
        for (b, to) in [&frame.start, &frame.end].into_iter().zip(&mut offsets) {
            let Some(e) = b.offset() else { continue };
            *to = match int(&self.eval(e, &[])?) {
                Some(n @ 0..) => Some(n),
                // Other distances, and what is none, are the executor's own to say: the plan is
                // checked here, and that against Postgres's recorded results.
                _ => return self.computed(p, &schema, rows),
            };
        }
        let keys: Vec<usize> = order
            .iter()
            .map(|k| match k.expr {
                Expr::Column(i) => i,
                _ => unreachable!("a key is a column"),
            })
            .collect();
        let mut out = Vec::new();
        let mut from = 0;
        while from < rows.len() {
            let own = of(&rows[from], partition);
            let len = rows[from..]
                .iter()
                .take_while(|r| same(&of(r, partition), &own))
                .count();
            let part = &rows[from..from + len];
            let mut peers: Vec<(usize, usize, usize)> = Vec::new();
            let mut group = 0;
            while peers.len() < len {
                let at = peers.len();
                let own = of(&part[at], &keys);
                let alike = part[at..].iter();
                let n = alike.take_while(|r| same(&of(r, &keys), &own)).count();
                peers.extend(std::iter::repeat_n((group, at, at + n), n));
                group += 1;
            }
            let part = Part { rows: part, peers };
            for at in 0..len {
                let framed = part.framed(at, frame, order, (offsets[0], offsets[1]));
                let mut row = part.rows[at].clone();
                let given = row.len();
                row.resize(given + calls.len(), Datum::Null);
                // `ExecWindowAgg` comes to the aggregates last, which tells where two would fail.
                for aggregates in [false, true] {
                    for (i, (f, _)) in calls.iter().enumerate() {
                        if matches!(f, WindowFunc::Agg(_)) == aggregates {
                            row[given + i] = self.windowed(f, &part, at, &framed, &schema)?;
                        }
                    }
                }
                out.push(row);
            }
            from += len;
        }
        Ok(out)
    }

    fn windowed(
        &self,
        f: &WindowFunc,
        part: &Part<'_>,
        at: usize,
        framed: &[usize],
        schema: &[Field],
    ) -> Result<Datum> {
        let n = part.rows.len();
        let (group, first, after) = part.peers[at];
        let count = |n: usize| Datum::Int8(n as i64);
        let value = |e: &Expr, row: Option<&usize>| match row {
            Some(&i) => self.eval(e, &part.rows[i]),
            None => Ok(Datum::Null),
        };
        let whole = |e: &Expr, row: usize| match self.eval(e, &part.rows[row])? {
            Datum::Int4(n) => Ok(Some(n)),
            _ => Ok::<_, super::Failure>(None),
        };
        Ok(match f {
            WindowFunc::RowNumber => count(at + 1),
            WindowFunc::Rank => count(first + 1),
            WindowFunc::DenseRank => count(group + 1),
            WindowFunc::PercentRank if n == 1 => Datum::Float8(0.0),
            WindowFunc::PercentRank => Datum::Float8(first as f64 / (n - 1) as f64),
            WindowFunc::CumeDist => Datum::Float8(after as f64 / n as f64),
            WindowFunc::Ntile(e) => match self.first_whole(e, part, at)? {
                None => Datum::Null,
                Some((since, b @ 1..)) => {
                    // The first `n % b` buckets have one row more.
                    let b = b as usize;
                    let sizes = (0..b).map(|i| n / b + usize::from(i < n % b));
                    let ends = sizes.scan(0, |sum, s| {
                        *sum += s;
                        Some(*sum)
                    });
                    let before = ends.take_while(|&end| end <= at - since).count();
                    Datum::Int4(before as i32 + 1)
                }
                Some(_) => {
                    return Err(ExecError::new(
                        SqlState::InvalidArgumentForNtile,
                        "argument of ntile must be greater than zero",
                    )
                    .into());
                }
            },
            WindowFunc::Shift {
                ahead,
                value: e,
                by,
                or,
            } => {
                let by = match by {
                    Some(by) => whole(by, at)?,
                    None => Some(1),
                };
                let Some(by) = by else {
                    return Ok(Datum::Null);
                };
                let by = if *ahead {
                    i64::from(by)
                } else {
                    -i64::from(by)
                };
                let to = usize::try_from(at as i64 + by).ok().filter(|&i| i < n);
                match (to, or) {
                    (None, Some(or)) => self.eval(or, &part.rows[at])?,
                    (to, _) => value(e, to.as_ref())?,
                }
            }
            WindowFunc::First(e) => value(e, framed.first())?,
            WindowFunc::Last(e) => value(e, framed.last())?,
            WindowFunc::Nth(e, n) => match whole(n, at)? {
                None => Datum::Null,
                Some(n @ 1..) => value(e, framed.get(n as usize - 1))?,
                Some(_) => {
                    return Err(ExecError::new(
                        SqlState::InvalidArgumentForNthValue,
                        "argument of nth_value must be greater than zero",
                    )
                    .into());
                }
            },
            WindowFunc::Agg(a) => {
                let rows: Vec<Vec<Datum>> = framed.iter().map(|&i| part.rows[i].clone()).collect();
                self.agg(a, schema, &rows, (&[], &[]))?
            }
        })
    }
}

impl Eval<'_, '_> {
    /// The first row up to `at` for which `e` is not null, from which on `ntile` counts, and the
    /// value there.
    fn first_whole(&self, e: &Expr, part: &Part<'_>, at: usize) -> Result<Option<(usize, i32)>> {
        for (i, r) in part.rows[..=at].iter().enumerate() {
            if let Datum::Int4(n) = self.eval(e, r)? {
                return Ok(Some((i, n)));
            }
        }
        Ok(None)
    }
}

impl Part<'_> {
    /// The rows of the frame of row `at`.
    fn framed(&self, at: usize, frame: &Frame, order: &[SortKey], by: Offsets) -> Vec<usize> {
        let inside = |i: usize| {
            let after = self.beyond(at, i, &frame.start, frame.mode, order, by.0);
            let before = self.beyond(at, i, &frame.end, frame.mode, order, by.1);
            let excluded = match frame.exclude {
                Exclude::Nothing => false,
                Exclude::Row => i == at,
                Exclude::Group => self.peers[i].0 == self.peers[at].0,
                Exclude::Ties => i != at && self.peers[i].0 == self.peers[at].0,
            };
            after >= 0 && before <= 0 && !excluded
        };
        (0..self.rows.len()).filter(|&i| inside(i)).collect()
    }

    /// Whether row `i` comes before, at or after the end `b` of the frame of row `at`: -1, 0, 1.
    fn beyond(
        &self,
        at: usize,
        i: usize,
        b: &Bound,
        mode: FrameMode,
        order: &[SortKey],
        by: Option<i128>,
    ) -> i128 {
        let by = by.unwrap_or(0);
        let by = match b {
            Bound::First => return 1,
            Bound::Last => return -1,
            Bound::Preceding(_) => -by,
            Bound::Following(_) => by,
            Bound::Current => 0,
        };
        let away = |x: usize, y: usize| (x as i128 - y as i128 - by).signum();
        match mode {
            FrameMode::Rows => away(i, at),
            FrameMode::Groups => away(self.peers[i].0, self.peers[at].0),
            FrameMode::Range if matches!(b, Bound::Current) => {
                away(self.peers[i].0, self.peers[at].0)
            }
            FrameMode::Range => {
                let key = &order[0];
                let Expr::Column(c) = key.expr else {
                    unreachable!("a key is a column")
                };
                let (own, other) = (&self.rows[at][c], &self.rows[i][c]);
                match (int(own), int(other)) {
                    // Nulls are at no distance from one another, and at any from the rest.
                    (None, None) => 0,
                    (None, _) | (_, None) => (i as i128 - at as i128).signum(),
                    (Some(own), Some(other)) => {
                        let gap = other - own;
                        (if key.descending { -gap } else { gap } - by).signum()
                    }
                }
            }
        }
    }
}

impl Eval<'_, '_> {
    /// The executor's own answer for the window `p` over `rows`.
    fn computed(&self, p: &P, schema: &[Field], rows: Vec<Vec<Datum>>) -> Result<Vec<Vec<Datum>>> {
        let literal = |(d, f): (Datum, &Field)| match d {
            Datum::Null => Expr::null(f.ty),
            d => Expr::Literal { value: d, ty: f.ty },
        };
        let rows = rows.into_iter();
        let rows = rows.map(|r| r.into_iter().zip(schema).map(literal).collect());
        let values = P::Values {
            schema: schema.to_vec(),
            rows: rows.collect(),
        };
        let mut root = p.clone();
        if let P::Window { input, frame, .. } = &mut root {
            **input = values;
            // Distances may be values that were computed before.
            for e in frame.exprs_mut() {
                let ty = e.ty(&[])?;
                *e = literal((self.eval(e, &[])?, &Field::new("", ty, true)));
            }
        }
        let q = Query { init: vec![], root };
        let env = Env {
            params: self.env.params,
            ..Env::default()
        };
        let budget = MemoryBudget::new(1 << 24);
        Ok(run_query(&q, &budget, env, &MemSource::new())?)
    }
}
