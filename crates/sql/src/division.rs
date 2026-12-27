//! Tables that are divided into partitions by a hash of some of their columns (decision OQ-102).

use pscale_exec::ExecError;
use pscale_exec::divide::{Share, Shares, hash};
use pscale_exec::types::Datum;

/// How a table is divided.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Division {
    /// The columns whose values tell the partition of a row, by ordinal.
    pub columns: Vec<usize>,
    /// The ids of the partitions, which are tables of their own, in Postgres's order.
    pub parts: Vec<u32>,
    /// Their shares, in the same order.
    pub shares: Shares,
    /// The groups that they are in, in the same order; none in a database that is not spread over several.
    pub groups: Vec<u64>,
}

impl Division {
    /// By `columns` into `parts`.
    pub fn new(columns: Vec<usize>, mut parts: Vec<(Share, u32)>) -> Division {
        // `qsort_partition_hbound_cmp`: by modulus, then by remainder.
        parts.sort_unstable();
        Division {
            columns,
            parts: parts.iter().map(|p| p.1).collect(),
            shares: Shares::new(parts.into_iter().map(|p| p.0).collect()),
            groups: Vec::new(),
        }
    }

    /// The same, with the group that `of` says each is in.
    #[must_use]
    pub fn in_groups(mut self, of: impl Fn(u32) -> u64) -> Division {
        self.groups = self.parts.iter().map(|p| of(*p)).collect();
        self
    }

    /// The place among the partitions of the one that `row` belongs to, if there is one.
    pub fn find(&self, row: &[Datum]) -> Result<Option<usize>, ExecError> {
        let key = self.columns.iter().map(|c| &row[*c]);
        Ok(self.shares.find(hash(key)?))
    }
}

/// Where the rows of a table are, in a database that may be spread over several groups.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Place {
    /// In the group that the database's sessions run in.
    #[default]
    Home,
    /// In this other one.
    Group(u64),
    /// A copy of all of them is in every group.
    Everywhere,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_row_is_found_among_partitions_in_the_order_of_postgres() {
        let share = |modulus, remainder| Share { modulus, remainder };
        let parts = vec![(share(4, 1), 9), (share(2, 0), 8), (share(4, 3), 7)];
        let d = Division::new(vec![1], parts);
        assert_eq!(d.parts, [8, 9, 7]);
        for n in 0..50 {
            let h = hash([&Datum::Int4(n)]).unwrap();
            let own = d.find(&[Datum::Null, Datum::Int4(n)]).unwrap().unwrap();
            let expected = [8, 9, 8, 7][(h % 4) as usize];
            assert_eq!(d.parts[own], expected, "{n}");
        }
        let half = Division::new(vec![0], vec![(share(2, 1), 5)]);
        assert_eq!(half.find(&[Datum::Null]).unwrap(), None);
    }
}
