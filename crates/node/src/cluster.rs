//! The cluster file: which nodes make one server, and which groups they hold. It is the same on
//! every node.

use std::collections::BTreeMap;
use std::fmt::Write;
use std::time::Duration;

/// Where a node is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    /// `host:port` at which its peers reach it.
    pub address: String,
    /// Its availability zone.
    pub zone: String,
}

/// The cluster file, read. A line is `node ID HOST:PORT ZONE` `group ID NODE...`
/// or `max_offset MICROSECONDS`; empty ones and what follows a `#` are skipped.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ClusterFile {
    /// The nodes.
    pub nodes: BTreeMap<u64, Place>,
    /// The groups' voters.
    pub groups: BTreeMap<u64, Vec<u64>>,
    /// How far apart the nodes' clocks may ever be, if it says so.
    pub max_offset: Option<Duration>,
}

/// The most voters of a group: each more is one more to wait for.
const VOTERS: usize = 7;
/// The group whose data says which databases there are.
const FIRST: u64 = 1;

fn id(word: &str) -> Result<u64, String> {
    match word.parse() {
        Ok(n) if n > 0 => Ok(n),
        _ => Err(format!("\"{word}\" is no number above 0")),
    }
}

fn is_address(a: &str) -> bool {
    a.rsplit_once(':')
        .is_some_and(|(host, port)| !host.is_empty() && port.parse::<u16>().is_ok_and(|p| p > 0))
}

impl ClusterFile {
    /// Reads the file's `text`.
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut c = ClusterFile::default();
        for (at, line) in text.lines().enumerate() {
            let line = line.split('#').next().unwrap_or_default();
            let words: Vec<&str> = line.split_whitespace().collect();
            let read = c.line(&words);
            read.map_err(|e| format!("line {}: {e}", at + 1))?;
        }
        for (g, voters) in &c.groups {
            if let Some(n) = voters.iter().find(|n| !c.nodes.contains_key(n)) {
                return Err(format!(
                    "group {g} is on node {n}, which the file does not have"
                ));
            }
        }
        if !c.groups.contains_key(&FIRST) {
            return Err(format!("there is no group {FIRST}"));
        }
        Ok(c)
    }

    fn line(&mut self, words: &[&str]) -> Result<(), String> {
        let twice = |what, n| Err(format!("{what} {n} is there twice"));
        match words {
            [] => Ok(()),
            ["node", n, address, zone] => {
                let n = id(n)?;
                if !is_address(address) {
                    return Err(format!("\"{address}\" is no HOST:PORT"));
                }
                if self.nodes.values().any(|p| p.address == *address) {
                    return Err(format!("two nodes are at {address}"));
                }
                let place = Place {
                    address: (*address).into(),
                    zone: (*zone).into(),
                };
                match self.nodes.insert(n, place) {
                    Some(_) => twice("node", n),
                    None => Ok(()),
                }
            }
            ["group", g, voters @ ..] => {
                let g = id(g)?;
                let mut all = voters
                    .iter()
                    .map(|n| id(n))
                    .collect::<Result<Vec<_>, _>>()?;
                all.sort_unstable();
                if let Some(w) = all.windows(2).find(|w| w[0] == w[1]) {
                    return twice("node", w[0]);
                }
                if all.is_empty() || all.len() > VOTERS {
                    return Err(format!("a group is on 1 to {VOTERS} nodes"));
                }
                match self.groups.insert(g, all) {
                    Some(_) => twice("group", g),
                    None => Ok(()),
                }
            }
            ["max_offset", _] if self.max_offset.is_some() => {
                Err("max_offset is there twice".into())
            }
            ["max_offset", micros] => {
                self.max_offset = Some(Duration::from_micros(id(micros)?));
                Ok(())
            }
            _ => Err(
                "neither \"node ID HOST:PORT ZONE\" nor \"group ID NODE...\" nor \"max_offset US\""
                    .into(),
            ),
        }
    }

    /// What `node`'s data directory holds, a line each: who it is, and its groups with their voters.
    /// Data of a group is only good among those it was made with.
    pub(crate) fn held_by(&self, node: u64) -> String {
        let mut s = format!("node {node}\n");
        for (g, voters) in self.groups.iter().filter(|(_, v)| v.contains(&node)) {
            let _ = write!(s, "group {g}");
            for n in voters {
                let _ = write!(s, " {n}");
            }
            s.push('\n');
        }
        s
    }

    /// What it says, in one way: files that differ in nothing else than order, spaces and remarks
    /// give the same.
    pub(crate) fn meaning(&self) -> String {
        let mut s = String::new();
        for (n, p) in &self.nodes {
            let _ = writeln!(s, "node {n} {} {}", p.address, p.zone);
        }
        for (g, voters) in &self.groups {
            let _ = writeln!(s, "group {g} {voters:?}");
        }
        if let Some(d) = self.max_offset {
            let _ = writeln!(s, "max_offset {}", d.as_micros());
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const THREE: &str = "\
# the nodes
node 1 10.0.0.1:7000 a
node 2 db-2.internal:7000 b   # the second

node 3 [::1]:7000 c
group 1 3 1 2
group 2 2
";

    #[test]
    fn a_file_names_nodes_and_groups() {
        let c = ClusterFile::parse(THREE).unwrap();
        assert_eq!(c.nodes.len(), 3);
        let second = Place {
            address: "db-2.internal:7000".into(),
            zone: "b".into(),
        };
        assert_eq!(c.nodes[&2], second);
        assert_eq!(c.groups[&1], [1, 2, 3]);
        assert_eq!(c.groups[&2], [2]);
    }

    #[test]
    fn only_what_a_file_means_counts() {
        let meaning = |s: &str| ClusterFile::parse(s).unwrap().meaning();
        let same = "group 2 2\ngroup 1 1 2 3\nnode 3 [::1]:7000 c\nnode 2 db-2.internal:7000 b\n\
                    node 1 10.0.0.1:7000   a";
        assert_eq!(meaning(THREE), meaning(same));
        for (was, is) in [
            ("7000 a", "7001 a"),
            ("7000 a", "7000 b"),
            ("group 2 2", "group 2 3"),
            ("group 2 2", "group 3 2"),
            ("group 2 2", "group 2 2\nmax_offset 5000"),
        ] {
            assert_ne!(meaning(THREE), meaning(&THREE.replace(was, is)), "{is}");
        }
    }

    #[test]
    fn a_file_that_says_nonsense_is_refused() {
        let nodes = "node 1 a:1 z\nnode 2 b:1 z\n";
        for (lines, want) in [
            ("what 1", "line 3: neither \"node"),
            ("node 3 c:1", "line 3: neither \"node"),
            ("node 3 c:1 z z", "line 3: neither \"node"),
            ("node 0 c:1 z", "line 3: \"0\" is no number above 0"),
            ("node x c:1 z", "line 3: \"x\" is no number above 0"),
            ("node 3 c z", "\"c\" is no HOST:PORT"),
            ("node 3 :1 z", "\":1\" is no HOST:PORT"),
            ("node 3 c:0 z", "\"c:0\" is no HOST:PORT"),
            ("node 3 c:65536 z", "\"c:65536\" is no HOST:PORT"),
            ("node 3 a:1 z", "two nodes are at a:1"),
            ("node 1 c:1 z", "node 1 is there twice"),
            ("group 1", "a group is on 1 to 7 nodes"),
            ("group 1 1 2 3 4 5 6 7 8", "a group is on 1 to 7 nodes"),
            ("group 1 1 2 1", "node 1 is there twice"),
            ("group 1 1\ngroup 1 2", "line 4: group 1 is there twice"),
            (
                "group 1 1 3",
                "group 1 is on node 3, which the file does not have",
            ),
            ("group 2 1", "there is no group 1"),
            ("", "there is no group 1"),
            ("max_offset 0", "line 3: \"0\" is no number above 0"),
            (
                "max_offset 1\nmax_offset 2",
                "line 4: max_offset is there twice",
            ),
        ] {
            let e = ClusterFile::parse(&format!("{nodes}{lines}")).unwrap_err();
            assert!(e.contains(want), "{lines}: {e}");
        }
        let most = (1..=7).map(|n| format!("node {n} h{n}:1 z\n"));
        let most: String = most.collect::<String>() + "group 1 1 2 3 4 5 6 7";
        assert_eq!(ClusterFile::parse(&most).unwrap().groups[&1].len(), 7);
    }
}
