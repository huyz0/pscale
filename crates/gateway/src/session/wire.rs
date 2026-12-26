//! The session as the front end drives it.

use pscale_wire::{
    Block as Resumed, Change, Field, Format, Named, Output, Params, PgError, Progress,
    StatementDesc, TxStatus,
};

use pscale_exec::batch::Batch;

use super::Session;
use crate::answer::{Rows, Tag};
use crate::error::Failure;
use crate::portal::{Portal, Run, Simple, Statement};

type Answer<T> = std::result::Result<T, PgError>;

impl pscale_wire::Session for Session {
    type Statement = Statement;
    type Portal = Portal;

    fn parameter_status(&self, report: &mut dyn FnMut(&str, &str)) {
        self.gucs.report_all(report);
    }

    fn changed_parameters(&mut self, report: &mut dyn FnMut(&str, &str)) {
        self.gucs.report_changes(report);
    }

    fn waits(&mut self) {
        for budget in [&self.queries, &self.reading, &self.kept] {
            budget.rest();
        }
    }

    fn tx_status(&self) -> TxStatus {
        self.block.status()
    }

    async fn query(&mut self, sql: &str) -> Answer<Portal> {
        self.calls.begin();
        Ok(Portal(Run::Simple(Box::new(Simple {
            rest: self.split(sql)?,
            sql: sql.into(),
            rows: None,
            copy: None,
        }))))
    }

    async fn parse(&mut self, sql: &str, types: &[u32]) -> Answer<(Statement, StatementDesc)> {
        self.calls.begin();
        Ok(self.prepare(sql, types).await?)
    }

    async fn bind(
        &mut self,
        statement: &Statement,
        params: Params<'_>,
        formats: &[Format],
    ) -> Answer<Portal> {
        self.calls.begin();
        Ok(self.bind_portal(statement, params, formats).await?)
    }

    async fn next(
        &mut self,
        portal: &mut Portal,
        max: u64,
        out: &mut Output<'_>,
    ) -> Answer<Progress> {
        let r = match &mut portal.0 {
            Run::Simple(q) => self.next_simple(q, out).await,
            Run::Bound(p) => {
                let begins = out.rows() == 0;
                self.may_run(p, begins)?;
                let r = self.next_bound(p, max, begins, out).await;
                if r.is_err() {
                    p.fail();
                }
                r
            }
        };
        r.map_err(Failure::into)
    }

    async fn copy_data(
        &mut self,
        portal: &mut Portal,
        data: &[u8],
        out: &mut Output<'_>,
    ) -> Answer<()> {
        if let (Some(copy), _) = portal.copy() {
            let r = self.copy_more(copy, Some(data), out).await;
            if r.is_err() {
                portal.fail();
            }
            r?;
        }
        Ok(())
    }

    async fn copy_done(&mut self, portal: &mut Portal, out: &mut Output<'_>) -> Answer<()> {
        if let (copy @ Some(_), rows) = portal.copy()
            && let Some(mut c) = copy.take()
        {
            match self.copy_more(&mut c, None, out).await {
                Ok(n) => *rows = Some(Rows::kept(Batch::empty(), Tag::Wrote("COPY", Some(n)))),
                Err(e) => {
                    portal.fail();
                    return Err(e.into());
                }
            }
        }
        Ok(())
    }

    fn copy_failed(&self, portal: &mut Portal, e: PgError) -> PgError {
        let e = match portal.reads() {
            Some(copy) => copy.within(e.into()).into(),
            None => e,
        };
        portal.fail();
        e
    }

    async fn sync(&mut self) -> Answer<()> {
        Ok(self.end_batch().await?)
    }

    fn has_portal(&self, portal: &Portal) -> bool {
        match &portal.0 {
            Run::Simple(_) => true,
            Run::Bound(p) => self.block.has(p.mark),
        }
    }

    fn changed_statement(&mut self) -> Option<Change<Statement>> {
        self.statements.change()
    }

    fn note_statement(&mut self, name: &str, now: Named<'_, Statement>) {
        self.statements.note(name, now);
    }

    fn cursor_fields(&self, name: &str) -> Option<Option<Vec<Field>>> {
        self.cursors.fields(name).map(|f| Some(f.to_vec()))
    }

    fn close_cursor(&mut self, name: &str) {
        self.cursors.close(name);
    }

    fn serves(&self) -> bool {
        // A transaction ends where it began.
        !self.block.is_bare(&self.gucs) || self.tenure.store.serves()
    }

    fn export(&mut self, to: &mut Vec<u8>) -> bool {
        self.gucs.export(self.block.before(), to)
    }

    fn modes(&self) -> u8 {
        self.block.modes().code()
    }

    fn resume(&mut self, settings: &[u8], block: Resumed, modes: u8) -> Answer<()> {
        let malformed = |_| PgError::fatal(*b"XX000", "malformed settings from another node");
        let told_more = matches!(block, Resumed::Lost | Resumed::Failed);
        self.gucs.import(settings, told_more).map_err(malformed)?;
        let now = self.calls.statement();
        self.block.resume(block, modes, &self.gucs, now);
        Ok(())
    }

    fn error_sent(&mut self) {
        self.deadline = None;
        self.block.error(&mut self.gucs);
        self.drop_cursors(false);
    }

    async fn revalidate(&mut self, statement: &Statement) -> Answer<Option<StatementDesc>> {
        self.calls.begin();
        Ok(self.recheck(statement).await?)
    }
}
