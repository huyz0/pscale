//! What the items of a query and their columns are called where it is written back: every name stands
//! for one thing, whatever was renamed since (`set_deparse_for_query`).

use std::collections::{BTreeMap, BTreeSet};

use crate::bind::drawn::{From, Item, Join, What};
use crate::ir::ColId;

/// `NAMEDATALEN` less the byte that ends a name.
const LONGEST: usize = 63;

/// An item of `FROM` or a join: `RangeTblEntry` and `deparse_columns`.
#[derive(Debug, Default)]
pub(super) struct Entry {
    /// What it is called; an unnamed join is not.
    pub name: Option<String>,
    /// Whether it was given that name.
    pub aliased: bool,
    /// What each column that the query knows of is called; one that is gone is not.
    pub columns: Vec<Option<String>>,
    /// The names of the columns that it has today, and whether each is new to the query.
    pub today: Vec<(String, bool)>,
    /// The names of the columns that its `USING` merges.
    pub using: Vec<String>,
    /// Whether the columns' names are to be written.
    pub lists: bool,
    ids: Vec<Option<ColId>>,
    /// Whether the query knew of each column when the view was made.
    known: Vec<bool>,
    /// The names of its columns, and the last number that was put behind each that was taken.
    used: BTreeSet<String>,
    numbers: BTreeMap<String, u32>,
    /// The sides of a join, and the places there of what each of its columns stands for.
    sides: Option<[usize; 2]>,
    places: Vec<[Option<usize>; 2]>,
    merged: usize,
    /// The names that the joins around it merge columns under.
    around: Vec<String>,
}

/// The entries of a query, those of a join after its sides.
#[derive(Debug, Default)]
pub(super) struct Entries {
    pub all: Vec<Entry>,
    /// Those of the items of `FROM`.
    pub tops: Vec<usize>,
    /// The joins that what is written now is in.
    pub within: Vec<usize>,
    /// Names that are to be used once in the whole query.
    once: Option<Vec<String>>,
}

/// `name` with a number behind it, more than `last`, that makes it one that is not `taken`.
fn unique(name: &str, last: &mut u32, taken: impl Fn(&str) -> bool) -> String {
    if !taken(name) {
        return name.to_string();
    }
    let mut keep = name.len();
    for n in *last + 1.. {
        *last = n;
        let end = format!("_{n}");
        while keep + end.len() > LONGEST || !name.is_char_boundary(keep) {
            keep -= 1;
        }
        let new = format!("{}{end}", &name[..keep]);
        if !taken(&new) {
            return new;
        }
    }
    name.to_string()
}

impl Entries {
    /// Names the items of `from`, none as one of `taken`: those of the queries around.
    pub fn new(from: &[From], taken: impl Iterator<Item = String>) -> Entries {
        let mut out = Entries::default();
        let mut dangerous = false;
        let mut joins = Vec::new();
        for f in from {
            let at = out.add(f, &mut joins, &mut dangerous);
            out.tops.push(at);
        }
        let mut names: BTreeSet<String> = taken.collect();
        let mut numbers = BTreeMap::<String, u32>::new();
        for e in &mut out.all {
            if let Some(name) = &mut e.name {
                let last = numbers.entry(name.clone()).or_default();
                *name = unique(name, last, |n| names.contains(n));
                names.insert(name.clone());
            }
        }
        out.once = dangerous.then(Vec::new);
        // From the outermost join, which says what its sides' columns are called.
        for at in out.tops.clone() {
            out.name_using(at, &joins);
        }
        let mut joins = joins.into_iter().peekable();
        let mut items = Vec::new();
        from.iter().for_each(|f| each_item(f, &mut items));
        let mut items = items.into_iter();
        for at in 0..out.all.len() {
            match joins.next_if(|j| j.0 == at) {
                Some((_, join)) => out.name_joined(at, join),
                None => {
                    if let Some(item) = items.next() {
                        out.name_own(at, item);
                    }
                }
            }
        }
        out
    }

    fn add<'f>(
        &mut self,
        f: &'f From,
        joins: &mut Vec<(usize, &'f Join)>,
        dangerous: &mut bool,
    ) -> usize {
        let entry = match f {
            From::Item(i) => Entry {
                // A relation is called what it is today.
                name: Some(i.alias.as_ref().unwrap_or(&i.name).clone()),
                aliased: i.alias.is_some(),
                columns: vec![None; i.cols.len()],
                ids: i.cols.iter().map(|c| c.id).collect(),
                known: i.cols.iter().map(|c| c.known).collect(),
                ..Entry::default()
            },
            From::Join(j) => {
                let sides = [
                    self.add(&j.left, joins, dangerous),
                    self.add(&j.right, joins, dangerous),
                ];
                let place = |side: usize, id: ColId| {
                    let ids = &self.all[sides[side]].ids;
                    ids.iter().position(|i| *i == Some(id))
                };
                let mut ids = Vec::new();
                let mut places = Vec::new();
                for m in &j.using {
                    // One that is neither side's is computed of it.
                    *dangerous |= j.alias.is_none() && m.shown != m.left && m.shown != m.right;
                    ids.push(Some(m.shown));
                    places.push([place(0, m.left), place(1, m.right)]);
                }
                for side in 0..2 {
                    for (i, id) in self.all[sides[side]].ids.iter().enumerate() {
                        let merged = places[..j.using.len()].iter().any(|p| p[side] == Some(i));
                        // One that is gone keeps its place among the names given to them.
                        if self.all[sides[side]].known[i] && !merged {
                            ids.push(*id);
                            let mut place = [None; 2];
                            place[side] = Some(i);
                            places.push(place);
                        }
                    }
                }
                joins.push((self.all.len(), j));
                Entry {
                    name: j.alias.as_ref().map(|a| a.0.clone()),
                    aliased: j.alias.is_some(),
                    columns: vec![None; ids.len()],
                    known: vec![true; ids.len()],
                    ids,
                    sides: Some(sides),
                    places,
                    merged: j.using.len(),
                    ..Entry::default()
                }
            }
        };
        self.all.push(entry);
        self.all.len() - 1
    }

    /// `make_colname_unique`.
    fn unique_column(&mut self, at: usize, name: &str) -> String {
        let e = &mut self.all[at];
        let last = e.numbers.entry(name.to_string()).or_default();
        unique(name, last, |n| {
            e.used.contains(n)
                || self.once.iter().flatten().any(|c| c == n)
                || e.around.iter().any(|c| c == n)
        })
    }

    /// Column `i` of entry `at` is called `name`.
    fn call(&mut self, at: usize, i: usize, name: &str) {
        self.all[at].used.insert(name.to_string());
        self.all[at].columns[i] = Some(name.to_string());
    }

    /// Column `i` of join `at` is called so in its sides, too.
    fn push_down(&mut self, at: usize, i: usize, name: &str) {
        let Some(sides) = self.all[at].sides else {
            return;
        };
        for (side, place) in sides.into_iter().zip(self.all[at].places[i]) {
            if let Some(p) = place {
                self.call(side, p, name);
            }
        }
    }

    /// `set_using_names` of what is in entry `at`; `joins` are in the order of their places.
    fn name_using(&mut self, at: usize, joins: &[(usize, &Join)]) {
        if let (Some(sides), Ok(j)) = (self.all[at].sides, joins.binary_search_by_key(&at, |j| j.0))
        {
            self.name_merged(at, joins[j].1);
            sides.into_iter().for_each(|s| self.name_using(s, joins));
        }
    }

    /// The same for join `at` itself.
    fn name_merged(&mut self, at: usize, j: &Join) {
        if j.alias.is_none() {
            for i in 0..self.all[at].columns.len() {
                if let Some(name) = self.all[at].columns[i].clone() {
                    self.push_down(at, i, &name);
                }
            }
        }
        for (i, m) in j.using.iter().enumerate() {
            let name = match self.all[at].columns[i].clone() {
                Some(name) => name,
                None => {
                    let given = j.alias.as_ref().and_then(|a| a.1.get(i));
                    let name = self.unique_column(at, given.unwrap_or(&m.name));
                    if let Some(once) = &mut self.once {
                        once.push(name.clone());
                    }
                    self.call(at, i, &name);
                    name
                }
            };
            self.all[at].using.push(name.clone());
            self.push_down(at, i, &name);
        }
        let mut around = self.all[at].around.clone();
        around.extend(self.all[at].using.iter().cloned());
        for side in self.all[at].sides.into_iter().flatten() {
            self.all[side].around = around.clone();
        }
    }

    /// `set_relation_column_names`.
    fn name_own(&mut self, at: usize, item: &Item) {
        let mut changed = false;
        let mut today = Vec::new();
        for (i, c) in item.cols.iter().enumerate() {
            let Some(real) = &c.name else {
                self.all[at].columns[i] = None;
                continue;
            };
            let name = match self.all[at].columns[i].take() {
                Some(name) => name,
                None => self.unique_column(at, c.given.as_ref().unwrap_or(real)),
            };
            changed |= name != *real;
            today.push((name.clone(), c.id.is_none()));
            self.call(at, i, &name);
        }
        self.all[at].today = today;
        self.all[at].lists = match item.what {
            What::Relation { .. } => changed,
            What::Functions { .. } => true,
            _ => changed || item.names_columns,
        };
    }

    /// `set_join_column_names`.
    fn name_joined(&mut self, at: usize, j: &Join) {
        let Some(sides) = self.all[at].sides else {
            return;
        };
        let mut changed = false;
        for i in self.all[at].merged..self.all[at].columns.len() {
            let own = |side: usize| {
                let place = self.all[at].places[i][side]?;
                self.all[sides[side]].columns[place].clone()
            };
            let real = own(0).or_else(|| own(1));
            let name = match (&real, &j.alias) {
                (None, _) => None,
                (Some(real), None) => Some(real.clone()),
                (Some(real), Some((_, given))) => {
                    let name = match self.all[at].columns[i].take() {
                        Some(name) => name,
                        None => self.unique_column(at, given.get(i).unwrap_or(real)),
                    };
                    changed |= name != *real;
                    Some(name)
                }
            };
            if let Some(name) = name {
                self.call(at, i, &name);
            }
        }
        // The columns it has today: those of its sides, in whose midst are new ones.
        let merged = self.all[at].merged;
        let first = { self.all[at].columns[..merged].iter().flatten() };
        let first: Vec<_> = first.map(|c| (c.clone(), false)).collect();
        self.all[at].today = first;
        for (n, side) in sides.into_iter().enumerate() {
            let known = |c: &Option<String>| c.is_some();
            let mut old = self.all[side].columns.iter().enumerate();
            let mut cols: Vec<(Option<usize>, String)> = Vec::new();
            for (name, is_new) in &self.all[side].today {
                let place = match is_new {
                    true => None,
                    false => old.find(|(i, c)| known(c) && self.is_old(side, *i)),
                };
                cols.push((place.map(|(i, _)| i), name.clone()));
            }
            // The join's column that each of the side's is.
            let mut of_side = vec![None; self.all[side].columns.len()];
            for (i, place) in self.all[at].places.iter().enumerate().rev() {
                if let Some(p) = place[n] {
                    of_side[p] = Some(i);
                }
            }
            for (place, name) in cols {
                let of_join = place.and_then(|p| of_side[p]);
                let entry = match (place, of_join) {
                    (Some(_), Some(i)) if i < merged => continue,
                    (Some(_), Some(i)) => (self.all[at].columns[i].clone(), false),
                    (Some(_), None) => continue,
                    (None, _) if j.alias.is_none() => (Some(name), true),
                    (None, _) => {
                        let new = self.unique_column(at, &name);
                        changed |= new != name;
                        (Some(new), true)
                    }
                };
                if let (Some(name), is_new) = entry {
                    self.all[at].used.insert(name.clone());
                    self.all[at].today.push((name, is_new));
                }
            }
        }
        self.all[at].lists = j.alias.is_some() && changed;
    }

    /// Whether the query knows column `i` of entry `at`.
    fn is_old(&self, at: usize, i: usize) -> bool {
        self.all[at].ids[i].is_some()
    }

    /// The entry and the place there that column `id` is read as.
    pub fn find(&self, id: ColId) -> Option<(usize, usize)> {
        let inside = self.within.iter().rev();
        let mut inside = inside.filter_map(|&j| self.all[j].sides).flatten();
        let mut tops = self.tops.iter().copied();
        let found = inside.find_map(|e| self.find_in(e, id));
        found.or_else(|| tops.find_map(|e| self.find_in(e, id)))
    }

    fn find_in(&self, at: usize, id: ColId) -> Option<(usize, usize)> {
        let e = &self.all[at];
        // An unnamed join only has what is computed of a column.
        let below = match e.sides {
            Some(sides) if !e.aliased => sides.into_iter().find_map(|s| self.find_in(s, id)),
            _ => None,
        };
        let own = || e.ids.iter().position(|i| *i == Some(id));
        below.or_else(|| Some((at, own()?)))
    }
}

fn each_item<'f>(f: &'f From, out: &mut Vec<&'f Item>) {
    match f {
        From::Item(i) => out.push(i),
        From::Join(j) => {
            each_item(&j.left, out);
            each_item(&j.right, out);
        }
    }
}
