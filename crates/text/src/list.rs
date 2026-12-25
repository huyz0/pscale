//! A list that takes no memory while it is short, as that of a query's words.

use crate::parser::Watch;
use crate::steps::Steps;

/// How many need no memory.
const FEW: usize = 4;

pub(crate) struct List<T> {
    few: [T; FEW],
    len: usize,
    /// All of them, once there are more.
    many: Vec<T>,
}

impl<T: Copy> List<T> {
    /// Room for `len` of them, of which `each` gives the first ones. `none`
    /// stands where there is none.
    pub fn new<W: Watch>(
        none: T,
        len: usize,
        each: impl Iterator<Item = T>,
        steps: &mut Steps<W>,
    ) -> Result<Self, W::Stop> {
        let mut list = Self {
            few: [none; FEW],
            len: 0,
            many: vec![],
        };
        if len > FEW {
            steps.grow(&mut list.many, len)?;
        }
        each.for_each(|one| list.push(one));
        Ok(list)
    }

    #[inline]
    pub fn push(&mut self, one: T) {
        if self.many.capacity() > 0 {
            self.many.push(one);
        } else {
            self.few[self.len] = one;
            self.len += 1;
        }
    }

    #[inline]
    pub fn all(&mut self) -> &mut [T] {
        if self.many.capacity() > 0 {
            &mut self.many
        } else {
            &mut self.few[..self.len]
        }
    }

    /// Without those that `same` finds like the one before.
    pub fn dedup(&mut self, same: impl Fn(&T, &T) -> bool) {
        if self.many.capacity() > 0 {
            return self.many.dedup_by(|b, a| same(a, b));
        }
        let mut kept = 0;
        for n in 0..self.len {
            if kept == 0 || !same(&self.few[kept - 1], &self.few[n]) {
                self.few[kept] = self.few[n];
                kept += 1;
            }
        }
        self.len = kept;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_is_the_same_whether_it_took_memory_or_not() {
        let watch = crate::parser::Unwatched;
        for (len, room) in [(0, 0), (3, 3), (4, 4), (4, 5), (30, 30)] {
            let each = (0..len).map(|n| n / 3);
            let mut list = List::new(-1, room, each.clone(), &mut Steps::new(watch)).unwrap();
            assert_eq!(list.all(), each.clone().collect::<Vec<i32>>());
            list.dedup(|a, b| a == b);
            let mut want: Vec<i32> = each.collect();
            want.dedup();
            assert_eq!(list.all(), want);
            if room > want.len() {
                list.push(7);
                want.push(7);
            }
            assert_eq!(
                (list.all().to_vec(), room > FEW),
                (want, list.many.capacity() > 0)
            );
        }
    }
}
