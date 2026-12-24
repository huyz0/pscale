//! One query in place of another within a third: `ts_rewrite`.

use super::change::crc;
use super::{Failed, Item, Node, Operator, Query, assemble, nodes};
use crate::parser::Watch;
use crate::qsort::qsort;
use crate::refused::{LIMIT, refused};
use crate::steps::Steps;
use crate::vector::MAX_BYTES;
use std::cell::Cell;
use std::cmp::Ordering;
use std::ops::Range;

/// Appends `query` with `new` wherever it has `old`; without items there, that
/// part is left out.
///
/// The sides of `&` and `|` may be in any order, and `old` may be some of them.
pub fn rewrite<W: Watch>(
    query: Query<'_>,
    old: Query<'_>,
    new: Query<'_>,
    watch: W,
    out: &mut Vec<u8>,
) -> Result<(), Failed<W::Stop>> {
    if query.is_empty() || old.is_empty() {
        let more = query.len() * size_of::<Node>();
        Steps::new(watch).hold(more).map_err(Failed::Stopped)?;
        assemble(&nodes(query).collect::<Vec<_>>(), query.text, out);
        return Ok(());
    }
    let steps = &mut Steps::new(watch);
    let mut trees = Trees::default();
    let made = (|| {
        let root = trees.add(query, steps)?;
        trees.flatten(root.clone(), steps)?;
        trees.sort(root.clone(), steps)?;
        let old = trees.add(old, steps)?;
        trees.flatten(old.clone(), steps)?;
        trees.sort(old.clone(), steps)?;
        let new = if new.is_empty() {
            None
        } else {
            // Where it becomes one of several sides, Postgres sorts it too.
            let plain = trees.add(new, steps)?;
            let sorted = trees.add(new, steps)?;
            trees.sort(sorted.clone(), steps)?;
            Some([plain.end - 1, sorted.end - 1])
        };
        trees.replace(root.end - 1, old.end - 1, new, steps)
    })()
    .map_err(Failed::Stopped)?;
    let Some(root) = made else {
        assemble(&[], &[], out);
        return Ok(());
    };
    trees.write(root, out, steps)
}

/// A word, or an operator with its sides, of which `&` and `|` may have many.
struct Part<'a> {
    operator: Option<Operator>,
    distance: i16,
    flags: u8,
    lexeme: &'a [u8],
    crc: i32,
    /// The right side first, as in Postgres.
    sides: Vec<usize>,
}

/// Queries whose sides can be moved. A part comes after its sides.
#[derive(Default)]
struct Trees<'a> {
    parts: Vec<Part<'a>>,
    /// The steps of comparisons since they were last counted.
    compared: Cell<usize>,
}

/// What became of a part.
#[derive(Clone, Copy)]
enum Now {
    Same,
    Gone,
    /// Another is there.
    This(usize),
}

impl<'a> Trees<'a> {
    fn add<W: Watch>(
        &mut self,
        query: Query<'a>,
        steps: &mut Steps<W>,
    ) -> Result<Range<usize>, W::Stop> {
        let from = self.parts.len();
        steps.take(query.len())?;
        steps.grow(&mut self.parts, query.len())?;
        // The sides, at most two each.
        steps.hold(query.len() * 2 * size_of::<usize>())?;
        let mut open: Vec<usize> = vec![];
        for n in (0..query.len()).rev() {
            let part = match query.item(n) {
                Item::Word(word) => Part {
                    operator: None,
                    distance: 0,
                    flags: query.items[n][1],
                    lexeme: word.lexeme,
                    crc: crc(word.lexeme),
                    sides: vec![],
                },
                Item::Operator {
                    operator, distance, ..
                } => {
                    let count = if operator == Operator::Not { 1 } else { 2 };
                    let sides = open.split_off(open.len().saturating_sub(count));
                    Part {
                        operator: Some(operator),
                        distance,
                        flags: 0,
                        lexeme: b"",
                        crc: 0,
                        sides: sides.into_iter().rev().collect(),
                    }
                }
            };
            open.push(self.parts.len());
            self.parts.push(part);
        }
        Ok(from..self.parts.len())
    }

    /// `a & (b & c)` becomes one `&` with three sides: `QTNTernary`.
    fn flatten<W: Watch>(&mut self, of: Range<usize>, steps: &mut Steps<W>) -> Result<(), W::Stop> {
        // From the outermost ones.
        for n in of.rev() {
            let operator = self.parts[n].operator;
            let is_same = |side: &usize| self.parts[*side].operator == operator;
            if !matches!(operator, Some(Operator::And | Operator::Or))
                || !self.parts[n].sides.iter().any(is_same)
            {
                continue;
            }
            let mut all = vec![];
            let mut open = std::mem::take(&mut self.parts[n].sides);
            open.reverse();
            while let Some(side) = open.pop() {
                steps.take(1)?;
                let side_of = &mut self.parts[side];
                if side_of.operator == operator {
                    open.extend(std::mem::take(&mut side_of.sides).into_iter().rev());
                } else {
                    all.push(side);
                }
            }
            self.parts[n].sides = all;
        }
        Ok(())
    }

    /// `QTNSort`.
    fn sort<W: Watch>(&mut self, of: Range<usize>, steps: &mut Steps<W>) -> Result<(), W::Stop> {
        for n in of {
            if matches!(self.parts[n].operator, Some(Operator::And | Operator::Or)) {
                self.sort_sides(n);
                steps.take(self.compared.take())?;
            }
        }
        Ok(())
    }

    fn sort_sides(&mut self, n: usize) {
        let mut sides = std::mem::take(&mut self.parts[n].sides);
        qsort(&mut sides, &|a, b| self.compare(*a, *b));
        self.parts[n].sides = sides;
    }

    /// `QTNodeCompare`. Weights and stars do not count.
    fn compare(&self, a: usize, b: usize) -> Ordering {
        let mut open = vec![];
        let mut next = Some((a, b));
        while let Some((a, b)) = next {
            self.compared.update(|steps| steps + 1);
            let (a, b) = (&self.parts[a], &self.parts[b]);
            // Operators, the greatest first, are before words.
            let order = (b.operator.cmp(&a.operator))
                .then_with(|| b.sides.len().cmp(&a.sides.len()))
                .then_with(|| b.crc.cmp(&a.crc))
                .then_with(|| a.lexeme.cmp(b.lexeme));
            if order.is_ne() {
                return order;
            }
            if !a.sides.is_empty() {
                open.push((a, b, 0));
            }
            // The distance counts only once the sides are the same.
            next = loop {
                let Some((a, b, side)) = open.last_mut() else {
                    break None;
                };
                if let (Some(x), Some(y)) = (a.sides.get(*side), b.sides.get(*side)) {
                    *side += 1;
                    break Some((*x, *y));
                }
                let order = b.distance.cmp(&a.distance);
                if order.is_ne() {
                    return order;
                }
                open.pop();
            };
        }
        Ordering::Equal
    }

    /// Puts `new` wherever `old` is: `findsubquery`.
    fn replace<W: Watch>(
        &mut self,
        root: usize,
        old: usize,
        new: Option<[usize; 2]>,
        steps: &mut Steps<W>,
    ) -> Result<Option<usize>, W::Stop> {
        let mut now: Vec<Now> = vec![];
        steps.grow(&mut now, self.parts.len())?;
        now.resize(self.parts.len(), Now::Same);
        // Each operator that stays, before its sides.
        let mut kept: Vec<usize> = vec![];
        let mut open = vec![root];
        while let Some(n) = open.pop() {
            steps.take(1)?;
            if new.is_some_and(|new| new.contains(&n)) {
                continue;
            }
            if self.compare(n, old).is_eq() {
                now[n] = new.map_or(Now::Gone, |[plain, _]| Now::This(plain));
                continue;
            }
            self.replace_some(n, old, new.map(|new| new[1]));
            steps.take(self.compared.take())?;
            if self.parts[n].operator.is_some() {
                kept.push(n);
                open.extend(&self.parts[n].sides);
            }
        }
        for n in kept.into_iter().rev() {
            let mut sides = std::mem::take(&mut self.parts[n].sides);
            sides.retain_mut(|side| match now[*side] {
                Now::Same => true,
                Now::Gone => false,
                Now::This(other) => {
                    *side = other;
                    true
                }
            });
            match sides[..] {
                [] => now[n] = Now::Gone,
                [one] if self.parts[n].operator != Some(Operator::Not) => now[n] = Now::This(one),
                _ => {}
            }
            self.parts[n].sides = sides;
        }
        Ok(match now[root] {
            Now::Same => Some(root),
            Now::Gone => None,
            Now::This(other) => Some(other),
        })
    }

    /// Of an operator with more sides than `old`, those that `old` has.
    fn replace_some(&mut self, n: usize, old: usize, new: Option<usize>) {
        let (this, of) = (&self.parts[n], &self.parts[old]);
        if this.operator != of.operator || of.sides.is_empty() || this.sides.len() <= of.sides.len()
        {
            return;
        }
        // Both are sorted.
        let mut wanted = of.sides.iter().peekable();
        let mut rest = vec![];
        for side in &this.sides {
            let order = wanted
                .peek()
                .map_or(Ordering::Less, |want| self.compare(*side, **want));
            match order {
                Ordering::Less => rest.push(*side),
                Ordering::Equal => {
                    wanted.next();
                }
                Ordering::Greater => return,
            }
        }
        if wanted.peek().is_some() {
            return;
        }
        rest.extend(new);
        self.parts[n].sides = rest;
        self.sort_sides(n);
    }

    /// Appends the query, each operator with two sides again: `QTNBinary`.
    fn write<W: Watch>(
        &self,
        root: usize,
        out: &mut Vec<u8>,
        steps: &mut Steps<W>,
    ) -> Result<(), Failed<W::Stop>> {
        let mut nodes = vec![];
        let mut text = vec![];
        // What Postgres counts of the text: a zero byte more for each word.
        let mut bytes = 0;
        // An operator is before its right side, and that before the left one.
        let mut open = vec![root];
        while let Some(n) = open.pop() {
            let part = &self.parts[n];
            let count = part.sides.len();
            let mut room = || {
                steps.take(1)?;
                steps.grow(&mut nodes, count.max(1))?;
                steps.grow(&mut text, part.lexeme.len())?;
                steps.grow(&mut open, count)
            };
            room().map_err(Failed::Stopped)?;
            let Some(operator) = part.operator else {
                if bytes > MAX_BYTES {
                    return Err(refused(LIMIT, "tsquery is too large").into());
                }
                bytes += part.lexeme.len() + 1;
                nodes.push(Node {
                    operator: None,
                    distance: 0,
                    flags: part.flags,
                    at: text.len(),
                    len: part.lexeme.len(),
                });
                text.extend_from_slice(part.lexeme);
                continue;
            };
            // Of a, b, c, d and e, Postgres makes c & (d & (e & (b & a))).
            let one = Node::operator(operator, part.distance);
            nodes.extend((1..count.max(2)).map(|_| one));
            let (first, rest) = part.sides.split_at(count.min(2));
            open.extend(rest);
            open.extend(first.iter().rev());
        }
        nodes.reverse();
        assemble(&nodes, &text, out);
        Ok(())
    }
}
