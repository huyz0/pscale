//! The messages of a ready session: simple query, the extended protocol and
//! its error recovery, as Postgres 17's `PostgresMain` loop handles them.
//! After an error in an extended-protocol message every message up to `Sync`
//! is discarded, and each `Sync` gets one `ReadyForQuery`.

use std::io;
use std::sync::Arc;

use crate::conn::{Connection, FLUSH_AT, Flow, IDLE_BUFFER, Slot, Step, Transport};
use crate::engine::{Field, Format, Params, Progress, Service, Session, TxStatus};
use crate::error::{PgError, Severity, code};
use crate::failure::{Failure, no_portal, no_statement};
use crate::frontend::{self, Header, Msg, Target};
use crate::output::Output;
use crate::portable::{Portable, forget, moved};

impl<S: Service> Connection<S> {
    pub(crate) async fn ready_message<T: Transport>(
        &mut self,
        pos: &mut usize,
        io: &mut T,
    ) -> io::Result<Step> {
        let (tag, len) = match frontend::header(&self.input[*pos..], self.config.max_message_bytes)
        {
            Header::Partial => return Ok(Step::Wait),
            Header::BadLength => return Ok(Step::Stop(Flow::Close)),
            Header::Unknown(e) => return Ok(self.fatal(&e)),
            Header::Frame { tag, len } => (tag, len),
        };
        if 5 + len > IDLE_BUFFER && !self.make_room(pos, 5 + len) {
            let e = PgError::fatal(code::OUT_OF_MEMORY, "out of memory")
                .with_detail(format!("Failed on request of size {}.", 5 + len));
            return Ok(self.fatal(&e));
        }
        if self.input.len() - *pos < 5 + len {
            return Ok(Step::Wait);
        }
        let start = *pos + 5;
        *pos = start + len;
        // A cancel that arrived before this message was read in full cancels
        // nothing: Postgres drops it at the end of `ReadCommand`.
        self.cancel.clear();
        if self.skip_until_sync && tag != b'S' && tag != b'X' {
            if matches!(tag, b'Q' | b'F') {
                self.out.settled += 1;
            }
            return Ok(Step::More);
        }
        // The body is moved out of `self.input` for the length of this message only,
        // so handlers can borrow it beside `self`; it goes back before returning.
        let input = std::mem::take(&mut self.input);
        let result = self.handle(tag, &input[start..start + len], io).await;
        self.input = input;
        let flow = match result {
            Ok(flow) => flow,
            Err(Failure::Io(e)) => return Err(e),
            Err(Failure::Pg(mut e)) => {
                // The session goes on elsewhere, but not what it had begun.
                if self.movable && e.code == code::CANNOT_CONNECT_NOW {
                    e = moved();
                }
                if e.severity == Severity::Fatal {
                    return Ok(self.fatal(&e));
                }
                self.out.error(&e);
                if let Some(session) = self.session.as_mut() {
                    session.error_sent();
                }
                if frontend::is_extended(tag) {
                    self.skip_until_sync = true;
                    self.out.skipping = true;
                } else {
                    let status = self.tx_status();
                    self.ready(status);
                }
                None
            }
        };
        Ok(flow.map_or(Step::More, Step::Stop))
    }

    fn ready(&mut self, status: TxStatus) {
        if let Some(session) = self.session.as_mut() {
            let out = &mut self.out;
            session.changed_parameters(&mut |name, value| out.parameter_status(name, value));
            if self.movable {
                Portable::note_settings(&mut out.state, |to| session.export(to));
            }
        }
        self.out.ready(status);
        if status == TxStatus::Idle {
            // Portals end with their transaction (AtCommit_Portals); statements do not.
            self.portals.clear();
            if let Some(slot) = self.unnamed_portal.take() {
                self.spare = (slot.codes, slot.formats);
            }
        }
    }

    async fn handle<T: Transport>(
        &mut self,
        tag: u8,
        body: &[u8],
        io: &mut T,
    ) -> Result<Option<Flow>, Failure> {
        let msg = frontend::decode(tag, body)?;
        if let Msg::Bind { portal: name, .. }
        | Msg::Describe(Target::Portal, name)
        | Msg::Execute { portal: name, .. }
        | Msg::Close(Target::Portal, name) = &msg
        {
            self.drop_dead_portal(name);
        }
        match msg {
            Msg::Query(sql) => self.query(sql, io).await?,
            Msg::Parse { name, sql, types } => self.parse(name, sql, types).await?,
            Msg::Bind {
                portal,
                statement,
                rest,
            } => self.bind(portal, statement, rest).await?,
            Msg::Describe(target, name) => self.describe(target, name).await?,
            Msg::Execute { portal, max_rows } => self.execute(portal, max_rows, io).await?,
            Msg::Close(Target::Statement, name) => {
                if name.is_empty() {
                    self.unnamed_statement = None;
                } else {
                    self.statements.remove(name);
                }
                self.note_closed(name);
                self.out.close_complete();
            }
            Msg::Close(Target::Portal, name) => {
                if name.is_empty() {
                    self.unnamed_portal = None;
                } else if self.portals.remove(name).is_none() {
                    self.session_mut().close_cursor(name);
                }
                self.out.close_complete();
            }
            Msg::Sync => {
                self.skip_until_sync = false;
                self.session_mut().sync().await?;
                let status = self.tx_status();
                self.ready(status);
            }
            Msg::Flush => {
                io.send(&mut self.out).await?;
                self.out.clear();
            }
            Msg::Terminate => return Ok(Some(Flow::Close)),
            Msg::CopyIgnored => {}
            Msg::FunctionCall => {
                return Err(PgError::error(
                    code::FEATURE_NOT_SUPPORTED,
                    "fast-path function calls are not supported",
                )
                .into());
            }
        }
        Ok(None)
    }

    /// Forgets the portal `name` if its transaction or subtransaction took it along.
    fn drop_dead_portal(&mut self, name: &str) {
        let slot = if name.is_empty() {
            self.unnamed_portal.as_ref()
        } else {
            self.portals.get(name)
        };
        let session = self.session.as_ref();
        if let (Some(slot), Some(session)) = (slot, session)
            && !session.has_portal(&slot.portal)
        {
            if name.is_empty() {
                self.unnamed_portal = None;
            } else {
                self.portals.remove(name);
            }
        }
    }

    fn session_mut(&mut self) -> &mut S::Session {
        self.session
            .as_mut()
            .unwrap_or_else(|| unreachable!("a ready connection has a session"))
    }

    async fn query<T: Transport>(&mut self, sql: &str, io: &mut T) -> Result<(), Failure> {
        // A simple query drops the unnamed statement, as `exec_simple_query` does, and one with a
        // statement in it the unnamed portal.
        if self.unnamed_statement.take().is_some() || self.recalled.has("") {
            self.note_closed("");
        }
        if !sql.bytes().all(|b| b.is_ascii_whitespace() || b == b';') {
            self.unnamed_portal = None;
        }
        let Self {
            session,
            out,
            statements,
            recalled,
            movable,
            ..
        } = self;
        let session = session.as_mut().unwrap_or_else(|| unreachable!());
        let mut portal = session.query(sql).await?;
        loop {
            let mut output = Output::simple(out);
            let progress = session.next(&mut portal, u64::MAX, &mut output).await;
            forget::<S>(session, statements, recalled, out, *movable);
            let progress = progress?;
            if out.len() >= FLUSH_AT {
                io.send(out).await?;
                out.clear();
            }
            if progress == Progress::Done {
                break;
            }
        }
        let status = self.tx_status();
        self.ready(status);
        Ok(())
    }

    async fn parse(&mut self, name: &str, sql: &str, types: &[u8]) -> Result<(), Failure> {
        if name.is_empty() && (self.unnamed_statement.take().is_some() || self.recalled.has("")) {
            self.note_closed("");
        }
        self.param_types.clear();
        self.param_types.extend(
            types
                .chunks_exact(4)
                .map(|c| u32::from_be_bytes([c[0], c[1], c[2], c[3]])),
        );
        let Self {
            session,
            param_types,
            ..
        } = self;
        let session = session.as_mut().unwrap_or_else(|| unreachable!());
        let (stmt, desc) = session.parse(sql, param_types).await?;
        if self.statements.contains_key(name) || self.recalled.has(name) {
            return Err(PgError::error(
                code::DUPLICATE_STATEMENT,
                format!("prepared statement \"{name}\" already exists"),
            )
            .into());
        }
        self.keep(name, stmt, desc);
        if self.movable {
            Portable::note_parsed(&mut self.out.state, name, sql, &self.param_types);
        }
        self.out.parse_complete();
        Ok(())
    }

    async fn bind(&mut self, portal: &str, statement: &str, rest: &[u8]) -> Result<(), Failure> {
        self.recall(statement).await?;
        let stmt = if statement.is_empty() {
            self.unnamed_statement.as_ref()
        } else {
            self.statements.get(statement)
        };
        let stmt = stmt.ok_or_else(|| no_statement(statement))?;
        let body = frontend::bind_body(rest, portal, statement, stmt.desc.params.len())?;
        let ncols = stmt.desc.fields.as_ref().map_or(0, Vec::len);
        let nresult = body.result_formats.len() / 2;
        if nresult > 1 && nresult != ncols {
            return Err(PgError::error(
                code::PROTOCOL_VIOLATION,
                format!("bind message has {nresult} result formats but query has {ncols} columns"),
            )
            .into());
        }
        // SQL cursors share the portal namespace (one table in Postgres).
        if !portal.is_empty()
            && (self.portals.contains_key(portal)
                || self
                    .session
                    .as_ref()
                    .is_some_and(|s| s.cursor_fields(portal).is_some()))
        {
            return Err(PgError::error(
                code::DUPLICATE_CURSOR,
                format!("cursor \"{portal}\" already exists"),
            )
            .into());
        }
        // Rebinding the unnamed portal reuses its buffers; a named portal takes
        // the spare ones and leaves the unnamed portal where it is.
        let old = if portal.is_empty() {
            self.unnamed_portal.take()
        } else {
            None
        };
        let (mut codes, mut formats) = match old {
            Some(old) => (old.codes, old.formats),
            None => std::mem::take(&mut self.spare),
        };
        codes.clear();
        codes.extend(
            body.result_formats
                .chunks_exact(2)
                .map(|c| i16::from_be_bytes([c[0], c[1]])),
        );
        formats.clear();
        formats.extend(
            codes
                .iter()
                .map(|&c| Format::from_code(c).unwrap_or_default()),
        );
        let bad_code = codes
            .iter()
            .copied()
            .find(|&c| Format::from_code(c).is_none());
        let desc = Arc::clone(&stmt.desc);
        let params = Params {
            portal,
            formats: body.formats,
            count: body.count,
            values: body.values,
        };
        let Self {
            session,
            statements,
            unnamed_statement,
            ..
        } = self;
        let stmt = if statement.is_empty() {
            unnamed_statement.as_ref()
        } else {
            statements.get(statement)
        };
        let stmt = &stmt.unwrap_or_else(|| unreachable!()).stmt;
        let session = session.as_mut().unwrap_or_else(|| unreachable!());
        let bound = session.bind(stmt, params, &formats).await?;
        let slot = Slot {
            portal: bound,
            desc,
            codes,
            formats,
            bad_code,
        };
        if portal.is_empty() {
            self.unnamed_portal = Some(slot);
        } else {
            self.portals.insert(portal.into(), slot);
        }
        self.out.bind_complete();
        Ok(())
    }

    async fn describe(&mut self, target: Target, name: &str) -> Result<(), Failure> {
        let failed = self.session.as_ref().map(Session::tx_status) == Some(TxStatus::Failed);
        let in_failed_block = || {
            Failure::Pg(PgError::error(
                code::IN_FAILED_TRANSACTION,
                "current transaction is aborted, commands ignored until end of transaction block",
            ))
        };
        // Postgres refuses to describe rows in a failed block (they need the
        // catalog), before any reply; parameters and `NoData` still answer.
        match target {
            Target::Statement => {
                self.recall(name).await?;
                let stmt = if name.is_empty() {
                    self.unnamed_statement.as_mut()
                } else {
                    self.statements.get_mut(name)
                };
                let stmt = stmt.ok_or_else(|| no_statement(name))?;
                if stmt.desc.fields.is_some() && failed {
                    return Err(in_failed_block());
                }
                let session = self
                    .session
                    .as_mut()
                    .unwrap_or_else(|| unreachable!("a ready connection has a session"));
                // As `exec_describe_statement_message`: the parameters first, then
                // a statement with rows is revalidated, whose error follows them.
                self.out.parameter_description(&stmt.desc.params);
                if stmt.desc.fields.is_some()
                    && let Some(desc) = session.revalidate(&stmt.stmt).await?
                {
                    stmt.desc = Arc::new(desc);
                }
                let desc = Arc::clone(&stmt.desc);
                self.describe_rows(desc.fields.as_deref(), &[]);
            }
            Target::Portal => {
                let slot = if name.is_empty() {
                    self.unnamed_portal.as_ref()
                } else {
                    self.portals.get(name)
                };
                if let Some(slot) = slot {
                    if slot.desc.fields.is_some() && failed {
                        return Err(in_failed_block());
                    }
                    match &slot.desc.fields {
                        Some(fields) => self.out.row_description(fields, &slot.codes),
                        None => self.out.no_data(),
                    }
                } else {
                    let cursor = (!name.is_empty())
                        .then(|| self.session_mut().cursor_fields(name))
                        .flatten()
                        .ok_or_else(|| no_portal(name))?;
                    if cursor.is_some() && failed {
                        return Err(in_failed_block());
                    }
                    self.describe_rows(cursor.as_deref(), &[]);
                }
            }
        }
        Ok(())
    }

    fn describe_rows(&mut self, fields: Option<&[Field]>, formats: &[i16]) {
        match fields {
            Some(fields) => self.out.row_description(fields, formats),
            None => self.out.no_data(),
        }
    }

    async fn execute<T: Transport>(
        &mut self,
        name: &str,
        max_rows: i32,
        io: &mut T,
    ) -> Result<(), Failure> {
        let Self {
            session,
            out,
            portals,
            unnamed_portal,
            statements,
            recalled,
            movable,
            ..
        } = self;
        let slot = if name.is_empty() {
            unnamed_portal.as_mut()
        } else {
            portals.get_mut(name)
        };
        let slot = slot.ok_or_else(|| no_portal(name))?;
        if let (Some(c), Some(_)) = (slot.bad_code, &slot.desc.fields) {
            return Err(PgError::error(*b"22023", format!("unsupported format code: {c}")).into());
        }
        let session = session.as_mut().unwrap_or_else(|| unreachable!());
        let mut left = if max_rows <= 0 {
            u64::MAX
        } else {
            max_rows as u64
        };
        let result = loop {
            let mut output = Output::portal(out, &slot.formats);
            match session.next(&mut slot.portal, left, &mut output).await {
                Ok(progress) => {
                    left = left.saturating_sub(output.rows());
                    if out.len() >= FLUSH_AT {
                        io.send(out).await?;
                        out.clear();
                    }
                    if progress == Progress::Done {
                        break Ok(());
                    }
                }
                Err(e) => break Err(e),
            }
        };
        forget::<S>(session, statements, recalled, out, *movable);
        if result.is_err() {
            // A failed portal cannot run again.
            if name.is_empty() {
                self.unnamed_portal = None;
            } else {
                self.portals.remove(name);
            }
        }
        Ok(result?)
    }
}
