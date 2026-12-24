//! `COPY FROM STDIN`: the messages that carry its rows, as `CopyGetData` (`copyfromparse.c`) takes
//! them. Between the first and the last, the statement waits in the connection.

use std::io;

use crate::conn::{Connection, Flow, Step, Transport};
use crate::engine::{Service, Session};
use crate::error::{PgError, code};
use crate::failure::Failure;
use crate::frontend;
use crate::output::Output;

/// A session, one of its portals, and where it writes.
type Reads<'a, S> = (
    &'a mut <S as Service>::Session,
    &'a mut <<S as Service>::Session as Session>::Portal,
    Output<'a>,
);

/// What reads rows from the client.
pub(crate) enum Copying<S: Service> {
    /// A simple query.
    Query(<S::Session as Session>::Portal),
    /// An `Execute` of this portal, and the rows that it may still send.
    Execute(Box<str>, u64),
}

impl<S: Service> Copying<S> {
    /// Whether messages are skipped until `Sync` once it fails.
    pub(crate) fn is_extended(&self) -> bool {
        matches!(self, Copying::Execute(..))
    }
}

impl<S: Service> Connection<S> {
    /// Waits for the rows of `copying`, which the client is told to send at once.
    pub(crate) async fn await_rows<T: Transport>(
        &mut self,
        copying: Copying<S>,
        io: &mut T,
    ) -> Result<(), Failure> {
        self.copying = Some(copying);
        self.flush(io).await?;
        Ok(())
    }

    async fn flush<T: Transport>(&mut self, io: &mut T) -> io::Result<()> {
        io.send(&mut self.out).await?;
        self.out.clear();
        Ok(())
    }

    /// Ends the connection if the message at `pos` is none that may come amid rows: whether what
    /// follows is a message cannot be known.
    pub(crate) fn not_of_copy(&mut self, pos: usize) -> Option<Step> {
        let tag = *self.input.get(pos)?;
        if matches!(tag, b'd' | b'c' | b'f' | b'H' | b'S') {
            return None;
        }
        let copying = self.copying.take()?;
        let e = format!("unexpected message type 0x{tag:02X} during COPY from stdin");
        let e = self.failed(&copying, PgError::error(code::PROTOCOL_VIOLATION, e));
        self.out.error(&e);
        let e = "terminating connection because protocol synchronization was lost";
        self.out.error(&PgError::fatal(code::PROTOCOL_VIOLATION, e));
        Some(Step::Stop(Flow::Close))
    }

    /// Hands a message amid the rows of `copying` on to it.
    pub(crate) async fn copy_message<T: Transport>(
        &mut self,
        mut copying: Copying<S>,
        tag: u8,
        body: &[u8],
        io: &mut T,
    ) -> Result<(), Failure> {
        let r = match tag {
            b'd' => match self.reads(&mut copying) {
                Some((session, portal, mut out)) => session.copy_data(portal, body, &mut out).await,
                None => Ok(()),
            },
            b'c' => match self.reads(&mut copying) {
                Some((session, portal, mut out)) => session.copy_done(portal, &mut out).await,
                None => Ok(()),
            },
            b'f' => Err(match frontend::copy_fail(body) {
                Ok(why) => {
                    let e = format!("COPY from stdin failed: {why}");
                    self.failed(&copying, PgError::error(code::QUERY_CANCELED, e))
                }
                Err(e) => self.failed(&copying, e),
            }),
            // A client that sends messages in advance ends them so, whatever they turn out to do.
            _ => {
                self.out.settled += u32::from(tag == b'S');
                Ok(())
            }
        };
        if let Err(e) = r {
            if let Copying::Execute(name, _) = copying {
                self.drop_portal(&name);
            }
            return Err(e.into());
        }
        if tag != b'c' {
            self.copying = Some(copying);
            return Ok(());
        }
        match copying {
            Copying::Query(portal) => self.run_query(portal, io).await,
            Copying::Execute(name, left) => self.run_portal(&name, left, io).await,
        }
    }

    /// The session and the portal that reads the rows.
    fn reads<'a>(&'a mut self, copying: &'a mut Copying<S>) -> Option<Reads<'a, S>> {
        let portal = match copying {
            Copying::Query(portal) => portal,
            Copying::Execute(name, _) => {
                let slot = match &**name {
                    "" => self.unnamed_portal.as_mut(),
                    name => self.portals.get_mut(name),
                };
                &mut slot?.portal
            }
        };
        let out = Output::simple(&mut self.out);
        Some((self.session.as_mut()?, portal, out))
    }

    /// `e`, for which `copying` reads no more.
    fn failed(&self, copying: &Copying<S>, e: PgError) -> PgError {
        let portal = match copying {
            Copying::Query(portal) => Some(portal),
            Copying::Execute(name, _) => {
                let slot = match &**name {
                    "" => self.unnamed_portal.as_ref(),
                    name => self.portals.get(name),
                };
                slot.map(|slot| &slot.portal)
            }
        };
        match (&self.session, portal) {
            (Some(session), Some(portal)) => session.copy_failed(portal, e),
            _ => e,
        }
    }
}
