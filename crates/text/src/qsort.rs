//! Postgres's sort. It decides which of several equal things comes first, and
//! that can be seen: which weight a place gets that is there twice, or
//! whether `a` or `a:*` counts for a rank.

use std::cmp::Ordering;

/// Sorts as Postgres's `qsort` does. What would take it time in the square of
/// the length ends another way, with equal things in another order.
pub(crate) fn qsort<T>(all: &mut [T], order: &impl Fn(&T, &T) -> Ordering) {
    // A good pivot halves what is left.
    let turns = 4 * (usize::BITS - all.len().leading_zeros());
    sort(all, order, turns);
}

fn sort<T>(mut all: &mut [T], order: &impl Fn(&T, &T) -> Ordering, mut turns: u32) {
    loop {
        let n = all.len();
        if n < 7 {
            for end in 1..n {
                let mut at = end;
                while at > 0 && order(&all[at - 1], &all[at]).is_gt() {
                    all.swap(at, at - 1);
                    at -= 1;
                }
            }
            return;
        }
        if all.is_sorted_by(|a, b| order(a, b).is_le()) {
            return;
        }
        if turns == 0 {
            all.sort_by(order);
            return;
        }
        turns -= 1;
        all.swap(0, pivot(all, order));
        let (less, more) = part(all, order);
        let (low, rest) = all.split_at_mut(less);
        let high = rest.len() - more;
        let high = &mut rest[high..];
        // The longer part takes the next turn, so the stack stays short.
        let (short, long) = if less <= more {
            (low, high)
        } else {
            (high, low)
        };
        sort(short, order, turns);
        all = long;
    }
}

/// The place of the middle one of a few.
fn pivot<T>(all: &[T], order: &impl Fn(&T, &T) -> Ordering) -> usize {
    let middle = |a: usize, b: usize, c: usize| {
        let of = |a: usize, b: usize| order(&all[a], &all[b]);
        if of(a, b).is_lt() {
            if of(b, c).is_lt() {
                b
            } else if of(a, c).is_lt() {
                c
            } else {
                a
            }
        } else if of(b, c).is_gt() {
            b
        } else if of(a, c).is_lt() {
            a
        } else {
            c
        }
    };
    let n = all.len();
    let (mut low, mut mid, mut high) = (0, n / 2, n - 1);
    if n == 7 {
        return mid;
    }
    if n > 40 {
        let d = n / 8;
        low = middle(low, low + d, low + 2 * d);
        mid = middle(mid - d, mid, mid + d);
        high = middle(high - 2 * d, high - d, high);
    }
    middle(low, mid, high)
}

/// Puts what is less than the first to the front and what is greater to the
/// end, and gives how many each are.
fn part<T>(all: &mut [T], order: &impl Fn(&T, &T) -> Ordering) -> (usize, usize) {
    let n = all.len();
    // Equal ones gather at both ends: before `a` and from `d` on. `b` and `c`
    // are where the looking goes on, `c` and `d` one past it.
    let (mut a, mut b, mut c, mut d) = (1, 1, n, n);
    loop {
        while b < c {
            match order(&all[b], &all[0]) {
                Ordering::Greater => break,
                Ordering::Equal => {
                    all.swap(a, b);
                    a += 1;
                }
                Ordering::Less => {}
            }
            b += 1;
        }
        while b < c {
            match order(&all[c - 1], &all[0]) {
                Ordering::Less => break,
                Ordering::Equal => {
                    d -= 1;
                    all.swap(c - 1, d);
                }
                Ordering::Greater => {}
            }
            c -= 1;
        }
        if b >= c {
            break;
        }
        all.swap(b, c - 1);
        (b, c) = (b + 1, c - 1);
    }
    let (less, more) = (b - a, d - c);
    let front = a.min(less);
    swap_all(all, 0, b - front, front);
    let end = more.min(n - d);
    swap_all(all, b, n - end, end);
    (less, more)
}

fn swap_all<T>(all: &mut [T], a: usize, b: usize, count: usize) {
    for n in 0..count {
        all.swap(a + n, b + n);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// McIlroy's adversary: it decides what is less as it is asked, so that
    /// each pivot is a bad one.
    #[test]
    fn a_bad_order_ends_soon() {
        use std::cell::{Cell, RefCell};
        const N: usize = 20_000;
        let gas = usize::MAX;
        let values = RefCell::new(vec![gas; N]);
        let (solid, candidate, asked) = (Cell::new(0), Cell::new(0), Cell::new(0usize));
        let order = |a: &usize, b: &usize| {
            asked.set(asked.get() + 1);
            let mut values = values.borrow_mut();
            if values[*a] == gas && values[*b] == gas {
                let freeze = if *a == candidate.get() { *a } else { *b };
                values[freeze] = solid.replace(solid.get() + 1);
            }
            if values[*a] == gas {
                candidate.set(*a);
            } else if values[*b] == gas {
                candidate.set(*b);
            }
            values[*a].cmp(&values[*b])
        };
        let mut all: Vec<_> = (0..N).collect();
        qsort(&mut all, &order);
        assert!(asked.get() < 100 * N, "{}", asked.get());
        let values = values.into_inner();
        assert!(all.is_sorted_by_key(|n| values[*n]));
    }
}
