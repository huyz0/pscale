//! A node whose databases may share plans, and its sessions.

use std::collections::BTreeMap;

use pscale_gateway::{Gateway, Settings};
use pscale_wire::scram::Verifier;
use pscale_wire::startup::Startup;
use pscale_wire::testkit::{CountingRandom, message, messages};
use pscale_wire::{CancelFlag, Config, Connection};

use crate::server::common;
use crate::sessions::{Still, random};

/// A node with its databases in memory.
pub struct Node(Gateway);

impl Node {
    pub fn new(settings: Settings) -> Node {
        let verifier = Verifier::from_password("p", b"0123456789abcdef", 4096);
        let users = BTreeMap::from([("ann".to_string(), verifier)]);
        let store = common::open(&common::Disk::default());
        Node(Gateway::new(store, Still, users, [7; 32], random, settings))
    }

    pub fn held(&self) -> usize {
        self.0.definitions().plans_held()
    }

    pub async fn login(&self, database: &str) -> Client<'_> {
        self.0.databases().ensure_here(database).await.unwrap();
        let startup = Startup {
            user: "ann".into(),
            database: database.into(),
            ..Startup::default()
        };
        let config = Config {
            max_message_bytes: 1 << 20,
            pid: 1,
            key: 1,
        };
        let c = Connection::<Gateway>::new(config, CancelFlag::new());
        let mut c = c.movable().authenticated(startup);
        c.begin(&self.0, None).await.unwrap();
        c.greet(&mut Vec::new()).await.unwrap();
        Client(&self.0, c)
    }
}

/// A session.
pub struct Client<'a>(&'a Gateway, Connection<Gateway>);

impl Client<'_> {
    /// All that is answered to `sent`, as text.
    pub async fn send(&mut self, sent: &[u8]) -> Vec<String> {
        let mut out = Vec::new();
        self.1.feed(sent);
        let mut random = CountingRandom(0);
        let done = self.1.process(self.0, &mut random, &mut out).await;
        done.unwrap();
        let text = |(tag, body): (u8, &[u8])| {
            let body: String = body.iter().map(|b| b.escape_ascii().to_string()).collect();
            format!("{} {body}", tag as char)
        };
        messages(&out).into_iter().map(text).collect()
    }

    pub async fn query(&mut self, sql: &str) -> Vec<String> {
        self.send(&message(b'Q', format!("{sql}\0").as_bytes()))
            .await
    }

    /// `sql`, which must not fail.
    pub async fn done(&mut self, sql: &str) -> Vec<String> {
        let answer = self.query(sql).await;
        assert!(
            !answer.iter().any(|m| m.starts_with('E')),
            "{sql}: {answer:?}"
        );
        answer
    }

    /// `sql` with a parameter, as a driver sends it.
    pub async fn prepared(&mut self, sql: &str, param: &str) -> Vec<String> {
        let mut bind = b"\0\0\0\0\0\x01".to_vec();
        bind.extend((param.len() as u32).to_be_bytes());
        bind.extend([param.as_bytes(), b"\0\0"].concat());
        let sent = [
            message(b'P', &[b"\0", sql.as_bytes(), b"\0\0\0"].concat()),
            message(b'B', &bind),
            message(b'D', b"P\0"),
            message(b'E', b"\0\0\0\0\0"),
            message(b'S', &[]),
        ];
        self.send(&sent.concat()).await
    }
}

/// Runs `f` where a session may wait for the disk.
pub fn over_threads(f: impl Future<Output = ()>) {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(f);
}
