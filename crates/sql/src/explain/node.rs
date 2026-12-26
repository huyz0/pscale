//! A plan's node as it is printed, whatever the format.

use pscale_exec::ops::Seen;

use super::cost::Cost;
use super::expr::Out;

/// A property's value.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Value {
    One(String),
    Many(Vec<String>),
    /// Rows that were counted: text says nothing of none.
    Count(u64),
    Is(bool),
}

/// The table or the function that a node reads.
#[derive(Clone, Debug, Default)]
pub(super) struct Target {
    /// `Relation Name` or `Function Name`.
    pub key: &'static str,
    pub schema: Option<String>,
    pub name: String,
    pub alias: String,
}

/// A node.
#[derive(Clone, Debug, Default)]
pub(super) struct Node {
    /// `Node Type`.
    pub kind: &'static str,
    /// What text calls it.
    pub title: &'static str,
    /// What follows its kind in a document: its strategy, its operation.
    pub of: Vec<(&'static str, &'static str)>,
    /// `Join Type`.
    pub join: Option<&'static str>,
    /// The indexes it reads by, and whether from their end.
    pub index: Option<(Vec<String>, bool)>,
    pub target: Option<Target>,
    pub cost: Cost,
    pub seen: Seen,
    /// Its columns.
    pub out: Vec<Out>,
    pub props: Vec<(&'static str, Value)>,
    /// The plans of the query's subqueries, below its first node, and what each is called.
    pub before: Vec<(String, Node)>,
    /// Those of the subqueries that its own expressions ask, below its inputs.
    pub after: Vec<(String, Node)>,
    /// Its inputs, the outer first.
    pub inputs: Vec<Node>,
    /// The index by which a join's keys may find its rows.
    pub keyed: Option<Keyed>,
}

/// An index that a join may find rows by.
#[derive(Clone, Debug)]
pub(super) struct Keyed {
    pub index: String,
    /// What the scan is then instead, if it is shown by search indexes.
    pub instead: Option<Box<Node>>,
    /// Its columns, each with the test of the value that the scan fixes it to.
    pub columns: Vec<(Out, Option<String>)>,
    /// What it does not stand for of the scan's tests.
    pub tests: String,
    /// What one key costs.
    pub cost: Cost,
}

impl Node {
    pub(super) fn new(kind: &'static str) -> Node {
        Node {
            kind,
            title: kind,
            ..Node::default()
        }
    }

    pub(super) fn set(&mut self, key: &'static str, value: impl Into<Value>) {
        self.props.push((key, value.into()));
    }

    pub(super) fn has(&self, key: &str) -> bool {
        self.props.iter().any(|p| p.0 == key)
    }

    /// Has columns named without their relation, here and below.
    pub(super) fn plain(&mut self) {
        for o in &mut self.out {
            o.full.clone_from(&o.plain);
        }
        let before = self.before.iter_mut().chain(&mut self.after);
        let before = before.map(|(_, n)| n);
        for n in self.inputs.iter_mut().chain(before) {
            n.plain();
        }
    }

    /// Conditions on its rows, and those it dropped.
    pub(super) fn tests(&mut self, key: &'static str, tests: String, dropped: Option<u64>) {
        self.set(key, tests);
        if let Some(n) = dropped {
            let key = match key {
                "Join Filter" => "Rows Removed by Join Filter",
                _ => "Rows Removed by Filter",
            };
            self.set(key, Value::Count(n));
        }
    }
}

impl From<String> for Value {
    fn from(s: String) -> Value {
        Value::One(s)
    }
}

impl From<Vec<String>> for Value {
    fn from(s: Vec<String>) -> Value {
        Value::Many(s)
    }
}
