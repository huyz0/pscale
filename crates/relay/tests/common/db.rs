//! A stand-in for SQL: one database that one node serves.

use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard};

use pscale_rpc::NodeId;
use pscale_wire::scram::Verifier;
use pscale_wire::startup::Startup;
use pscale_wire::{
    Block, CancelFlag, Change, Format, Output, Params, PgError, Progress, Service, Session,
    StatementDesc, TxStatus,
};

use super::pipes::ms;

/// What all nodes know of the one database.
#[derive(Default)]
pub struct Facts {
    pub leader: Option<NodeId>,
    /// Statements that ran, and where.
    pub ran: Vec<(NodeId, String)>,
    /// Transactions open.
    pub open: usize,
}

#[derive(Clone, Default)]
pub struct World(Arc<Mutex<Facts>>);

impl World {
    pub fn lock(&self) -> MutexGuard<'_, Facts> {
        self.0.lock().unwrap()
    }

    pub fn lead(&self, node: impl Into<Option<NodeId>>) {
        self.lock().leader = node.into();
    }

    pub fn ran(&self) -> Vec<(NodeId, String)> {
        std::mem::take(&mut self.lock().ran)
    }
}

/// One node's service: it knows `begin <mode>`, `commit`, `rollback`, `chain` (rolls back and begins
/// another), `mode`, `set <x>`, `show`, `fail`, `drop` (all statements), `nap` 1.5 s, `hang` until
/// cancelled, `big` (100 KiB), `mid` (24 KiB) and else does nothing.
pub struct Db {
    pub node: NodeId,
    pub world: World,
    pub verifier: Verifier,
}

pub struct Work {
    node: NodeId,
    world: World,
    /// Set by the hook alone, as the gateway has it.
    cancelled: Arc<AtomicBool>,
    block: Block,
    status: TxStatus,
    /// Has a transaction.
    open: bool,
    /// An extended batch's.
    single: bool,
    /// The block's, and whether anything was done in it.
    mode: u8,
    used: bool,
    setting: String,
    changed: bool,
    dropped: bool,
}

fn error(code: &[u8; 5], message: impl Into<String>) -> PgError {
    PgError::error(*code, message.into())
}

impl Service for Db {
    type Session = Work;

    fn verifier(&self, user: &str, _: &str) -> Option<Verifier> {
        (user == "u").then(|| self.verifier.clone())
    }

    fn mock_secret(&self) -> [u8; 32] {
        [1; 32]
    }

    async fn open(&self, s: &Startup, _: u32, cancel: CancelFlag) -> Result<Work, PgError> {
        if self.world.lock().leader != Some(self.node) {
            return Err(PgError::fatal(*b"57P03", "not here"));
        }
        if s.database == "none" {
            return Err(PgError::fatal(*b"3D000", "no such database"));
        }
        let cancelled = Arc::<AtomicBool>::default();
        let hook = Arc::clone(&cancelled);
        cancel.on_cancel(move || hook.store(true, Relaxed));
        Ok(Work {
            node: self.node,
            world: self.world.clone(),
            cancelled,
            block: Block::None,
            status: TxStatus::Idle,
            open: false,
            single: false,
            mode: 0,
            used: false,
            setting: "first".into(),
            changed: false,
            dropped: false,
        })
    }
}

impl Work {
    fn set(&mut self, status: TxStatus) {
        let open = status == TxStatus::InBlock;
        let was = std::mem::replace(&mut self.open, open);
        let mut w = self.world.lock();
        w.open = w.open + usize::from(open) - usize::from(was);
        self.status = status;
    }

    fn check(&mut self, sql: &str) -> Result<(), PgError> {
        if matches!(sql, "rollback" | "chain") {
            return Ok(());
        }
        if self.block == Block::Lost {
            return Err(error(b"40001", "lost"));
        }
        if self.status == TxStatus::Failed {
            return Err(error(b"25P02", "failed block"));
        }
        Ok(())
    }

    async fn run(&mut self, sql: &str, out: &mut Output<'_>) -> Result<(), PgError> {
        self.check(sql)?;
        let ends = matches!(sql, "rollback" | "chain");
        if !ends && self.world.lock().leader != Some(self.node) {
            return Err(error(b"40001", "leads no more"));
        }
        self.world.lock().ran.push((self.node, sql.into()));
        let mut tag = sql.to_uppercase();
        self.used = true;
        match sql.split(' ').next().unwrap() {
            "begin" => {
                self.mode = sql.as_bytes().get(6).map_or(0, |m| m - b'0');
                self.used = false;
                self.set(TxStatus::InBlock);
            }
            "chain" => {
                self.block = Block::None;
                self.used = false;
                self.set(TxStatus::InBlock);
            }
            "mode" => tag = format!("MODE {}", self.mode),
            "commit" | "rollback" => {
                (self.block, self.single) = (Block::None, false);
                self.set(TxStatus::Idle);
            }
            "set" => {
                self.setting = sql[4..].into();
                self.changed = true;
            }
            "show" => tag = format!("SHOW {}", self.setting),
            "nap" => ms(1500).await,
            "drop" => self.dropped = true,
            "fail" => return Err(error(b"22012", "failed")),
            "big" => tag = "x".repeat(100 << 10),
            "mid" => tag = "x".repeat(24 << 10),
            "hang" => {
                self.cancelled.store(false, Relaxed);
                while !self.cancelled.load(Relaxed) {
                    ms(10).await;
                }
                return Err(error(b"57014", "cancelled"));
            }
            _ => {}
        }
        out.complete(&tag, None);
        Ok(())
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        self.set(TxStatus::Idle);
    }
}

impl Session for Work {
    type Statement = String;
    type Portal = String;

    fn parameter_status(&self, report: &mut dyn FnMut(&str, &str)) {
        report("setting", &self.setting);
    }

    fn tx_status(&self) -> TxStatus {
        self.status
    }

    async fn query(&mut self, sql: &str) -> Result<String, PgError> {
        Ok(sql.into())
    }

    async fn parse(&mut self, sql: &str, t: &[u32]) -> Result<(String, StatementDesc), PgError> {
        self.check(sql)?;
        self.world
            .lock()
            .ran
            .push((self.node, format!("parse {sql} {t:?}")));
        let desc = StatementDesc {
            params: t.to_vec(),
            fields: None,
        };
        Ok((sql.into(), desc))
    }

    async fn bind(&mut self, s: &String, _: Params<'_>, _: &[Format]) -> Result<String, PgError> {
        self.check(s)?;
        self.single = true;
        Ok(s.clone())
    }

    /// `a;b` runs both.
    async fn next(
        &mut self,
        p: &mut String,
        _: u64,
        out: &mut Output<'_>,
    ) -> Result<Progress, PgError> {
        let all = std::mem::take(p);
        let (now, later) = all.split_once(';').unwrap_or((&all, ""));
        self.run(now, out).await?;
        *p = later.into();
        Ok(if later.is_empty() {
            Progress::Done
        } else {
            Progress::More
        })
    }

    fn changed_statement(&mut self) -> Option<Change<Self::Statement>> {
        std::mem::take(&mut self.dropped).then_some(Change::DroppedAll)
    }

    async fn sync(&mut self) -> Result<(), PgError> {
        self.single = false;
        Ok(())
    }

    fn serves(&self) -> bool {
        let begun = match self.status {
            TxStatus::Idle => self.single,
            TxStatus::InBlock => self.used || self.block == Block::Lost,
            TxStatus::Failed => true,
        };
        begun || self.world.lock().leader == Some(self.node)
    }

    fn export(&mut self, to: &mut Vec<u8>) -> bool {
        if self.status != TxStatus::Idle || !std::mem::take(&mut self.changed) {
            return false;
        }
        to.extend_from_slice(self.setting.as_bytes());
        true
    }

    fn modes(&self) -> u8 {
        self.mode
    }

    fn resume(&mut self, settings: &[u8], block: Block, modes: u8) -> Result<(), PgError> {
        if !settings.is_empty() {
            self.setting = String::from_utf8(settings.to_vec()).unwrap();
        }
        (self.block, self.mode) = (block, modes);
        let status = match block {
            Block::None => TxStatus::Idle,
            Block::Begun => TxStatus::InBlock,
            Block::Lost => TxStatus::InBlock,
            Block::Failed => TxStatus::Failed,
        };
        if block == Block::Begun {
            self.set(status);
        }
        self.status = status;
        Ok(())
    }

    fn error_sent(&mut self) {
        self.single = false;
        self.block = Block::None;
        if self.status == TxStatus::InBlock {
            self.set(TxStatus::Failed);
        }
    }
}
