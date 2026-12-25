//! Running what a query or an `Execute` asks for until it is done or reads rows from the client.

use crate::conn::{Connection, Transport};
use crate::copy::Copying;
use crate::engine::{Progress, Service, Session};
use crate::error::PgError;
use crate::failure::{Failure, no_portal};
use crate::output::Output;

impl<S: Service> Connection<S> {
    /// Runs the simple query `portal` to its end, or until it reads rows from the client.
    pub(crate) async fn run_query<T: Transport>(
        &mut self,
        mut portal: <S::Session as Session>::Portal,
        io: &mut T,
    ) -> Result<(), Failure> {
        let Self {
            session,
            out,
            prepared,
            movable,
            ..
        } = self;
        let session = session.as_mut().unwrap_or_else(|| unreachable!());
        loop {
            let mut output = Output::simple(out);
            let progress = session.next(&mut portal, u64::MAX, &mut output).await;
            let followed = prepared.follow(session, movable.then_some(&mut out.state));
            let progress = progress?;
            followed?;
            if out.is_full() {
                io.send(out).await?;
                out.clear();
            }
            match progress {
                Progress::More => {}
                Progress::Done => break,
                Progress::CopyIn => return self.await_rows(Copying::Query(portal), io).await,
            }
        }
        let status = self.tx_status();
        self.ready(status);
        Ok(())
    }

    /// Runs portal `name` until it has sent `left` rows, is done or reads rows from the client.
    pub(crate) async fn run_portal<T: Transport>(
        &mut self,
        name: &str,
        mut left: u64,
        io: &mut T,
    ) -> Result<(), Failure> {
        let Self {
            session,
            out,
            portals,
            unnamed_portal,
            prepared,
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
        let result = loop {
            let mut output = Output::portal(out, &slot.formats);
            match session.next(&mut slot.portal, left, &mut output).await {
                Ok(progress) => {
                    left = left.saturating_sub(output.rows());
                    if out.is_full() {
                        io.send(out).await?;
                        out.clear();
                    }
                    match progress {
                        Progress::More => {}
                        Progress::Done => {
                            // With as many rows as were asked for, more may follow.
                            slot.ran = left > 0;
                            break Ok(());
                        }
                        Progress::CopyIn => {
                            let portal = Copying::Execute(name.into(), left);
                            return self.await_rows(portal, io).await;
                        }
                    }
                }
                Err(e) => break Err(e),
            }
        };
        let followed = prepared.follow(session, movable.then_some(&mut out.state));
        let result = result.and(followed);
        if result.is_err() {
            self.drop_portal(name);
        }
        Ok(result?)
    }

    /// Drops portal `name`, which failed: it cannot run again.
    pub(crate) fn drop_portal(&mut self, name: &str) {
        if name.is_empty() {
            self.unnamed_portal = None;
        } else {
            self.portals.remove(name);
        }
    }
}
