//! Nodes of one server in this process.
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::fs;
use std::time::{Duration, Instant};

use pscale_catalog::Unnamed;
use pscale_node::{Args, Close, Config, Error, Node, Objects, runtime};
use tokio::runtime::Runtime;

use crate::client::Client;
use crate::cluster::Files;
use crate::running::directory;

/// Nodes in this process, each on a runtime of its own.
pub struct Nodes {
    pub files: Files,
    pub up: BTreeMap<u64, (Node, Runtime)>,
    pub objects: Option<Objects>,
    /// What each says of its clock.
    pub clock_error: Option<Duration>,
    /// Where tables go that name no group.
    pub unnamed: Unnamed,
    /// Those that run no fragments of plans, as nodes of before there were any.
    pub old: Vec<u64>,
    /// What one statement may take, if not the default.
    pub query_memory: Option<usize>,
}

impl Nodes {
    pub fn new(name: &str, n: u64) -> Nodes {
        Nodes {
            files: Files::new(directory(name), n),
            up: BTreeMap::new(),
            objects: None,
            clock_error: None,
            unnamed: Unnamed::Home,
            old: Vec::new(),
            query_memory: None,
        }
    }

    /// `n` that run, with these `groups` in place of the one that all are in.
    pub fn in_groups(name: &str, n: u64, groups: &str) -> Nodes {
        let mut nodes = Nodes::new(name, n);
        let (places, _) = nodes.files.text.split_once("group").unwrap();
        nodes.files.text = format!("{places}{groups}");
        fs::write(nodes.files.path("cluster"), &nodes.files.text).unwrap();
        (1..=n).for_each(|i| nodes.start(i));
        nodes
    }

    /// Three that run with clocks they know, in each of three groups, whose tables go to all of
    /// them in turn; and a database `o` that is spread.
    pub fn spread(name: &str) -> Nodes {
        Nodes::spread_with(name, None, Unnamed::InTurn)
    }

    pub fn spread_with(name: &str, query_memory: Option<usize>, unnamed: Unnamed) -> Nodes {
        let mut nodes = Nodes::new(name, 3);
        nodes.query_memory = query_memory;
        let (places, _) = nodes.files.text.split_once("group").unwrap();
        nodes.files.text =
            format!("{places}group 1 1 2 3\ngroup 2 1 2 3\ngroup 3 1 2 3\nmax_offset 5000\n");
        fs::write(nodes.files.path("cluster"), &nodes.files.text).unwrap();
        nodes.clock_error = Some(Duration::from_micros(500));
        nodes.unnamed = unnamed;
        (1..=3).for_each(|n| nodes.start(n));
        // A group that nobody leads yet refuses its part of a transaction.
        for group in 1..=3 {
            nodes.leader_of(group);
        }
        let answer = nodes
            .client(1)
            .query("create database o with spread = true anchor = 1");
        assert_eq!(answer, ["done CREATE DATABASE", "ready I"]);
        nodes
    }

    /// Three that run.
    pub fn three(name: &str) -> Nodes {
        let mut nodes = Nodes::new(name, 3);
        (1..=3).for_each(|n| nodes.start(n));
        nodes
    }

    /// A node that is not `n`.
    pub fn other(&self, n: u64) -> u64 {
        *self.up.keys().find(|o| **o != n).unwrap()
    }

    /// Where node `n` listens for clients.
    pub fn address(&self, n: u64) -> String {
        self.up[&n].0.address().to_string()
    }

    pub fn config(&self, n: u64) -> Config {
        let data = format!("--data={}", self.files.data(n).display());
        let args = [data, "--listen=127.0.0.1:0".into(), "--buffered".into()];
        let args = args.into_iter().chain(self.files.options(n));
        let env = |_: &str| Some("secret".into());
        let read = |file: &str| fs::read_to_string(file);
        let Args::Run(mut c) = Args::parse(args, env, read).unwrap() else {
            panic!("help");
        };
        c.clock_error = self.clock_error;
        c.fragments = !self.old.contains(&n);
        c.sql.unnamed_tables = self.unnamed;
        c.sql.query_memory = self.query_memory.unwrap_or(c.sql.query_memory);
        if let Some(o) = &self.objects {
            c.objects = Some(o.clone());
            c.data_memory = 1 << 20;
            c.cache = Close {
                memory: 8 << 20,
                disk: 0,
                unlocked: true,
            };
        }
        *c
    }

    pub fn try_start(&self, n: u64) -> Result<(Node, Runtime), Error> {
        let rt = runtime(Some(2)).unwrap();
        let node = rt.block_on(Node::start(self.config(n)))?;
        Ok((node, rt))
    }

    pub fn start(&mut self, n: u64) {
        let node = self.try_start(n).unwrap();
        self.up.insert(n, node);
    }

    pub fn stop(&mut self, n: u64) {
        let (node, rt) = self.up.remove(&n).unwrap();
        drop(node);
        rt.shutdown_timeout(Duration::from_secs(5));
    }

    /// Who runs the sessions, once somebody does.
    pub fn leader(&self) -> u64 {
        self.leader_of(1)
    }

    /// Who runs those of the databases in `group`, once somebody does.
    pub fn leader_of(&self, group: u64) -> u64 {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(60) {
            if let Some((n, _)) = self
                .up
                .iter()
                .find(|(_, (node, _))| node.serves().contains(&group))
            {
                return *n;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("nobody leads");
    }

    /// Who leads each group, and in which term: group, node, term. Waits for those that nobody leads, and leaves
    /// them out if that lasts.
    pub fn led(&self) -> Vec<(u64, u64, u64)> {
        let lines = self.files.text.lines();
        let groups = lines.filter(|l| l.starts_with("group ")).count();
        let start = Instant::now();
        loop {
            let all = self.led_now();
            let of: std::collections::BTreeSet<_> = all.iter().map(|l| l.0).collect();
            if of.len() == groups || start.elapsed() > Duration::from_secs(60) {
                return all;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn led_now(&self) -> Vec<(u64, u64, u64)> {
        let of = |(n, (node, _)): (&u64, &(Node, Runtime))| {
            let terms = node.terms().into_iter();
            terms.map(|(g, t)| (g, *n, t)).collect::<Vec<_>>()
        };
        let mut all: Vec<_> = self.up.iter().flat_map(of).collect();
        all.sort_unstable();
        all
    }

    /// A client of node `n`.
    pub fn client(&self, n: u64) -> Client {
        self.client_of(n, "postgres")
    }

    /// A client of node `n` in `database`, which is there or soon will be.
    pub fn client_of(&self, n: u64, database: &str) -> Client {
        let address = self.address(n);
        let start = Instant::now();
        loop {
            match Client::login(&address, &[("database", database)]) {
                Ok(c) => return c,
                // The first leader has not made it yet.
                Err(e) if e.contains("3D000") => assert!(start.elapsed().as_secs() < 30),
                Err(e) => panic!("{e}"),
            }
        }
    }

    /// A client of the node that runs the sessions, and which that is.
    pub fn login(&self) -> (u64, Client) {
        let n = self.leader();
        (n, self.client(n))
    }
}

impl Drop for Nodes {
    fn drop(&mut self) {
        for n in self.up.keys().copied().collect::<Vec<_>>() {
            self.stop(n);
        }
        let _ = fs::remove_dir_all(&self.files.dir);
    }
}
