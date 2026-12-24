//! The Postgres wire protocol front end (OQ-51): startup, SCRAM-SHA-256,
//! simple and extended query with pipelining and error recovery, and
//! `DataRow` encoding straight from column batches.
//!
//! The protocol is a [`Connection`]: bytes in through [`Connection::feed`],
//! bytes out through a [`Transport`], and calls into a [`Service`] and its
//! [`Session`]s, which the gateway implements over the SQL engine. [`Server`]
//! runs connections over TCP. Postgres 17 is the oracle: `tests/oracle.rs`
//! replays conversations recorded from it.

pub mod budget;
mod cancel;
mod conn;
mod copy;
mod engine;
mod error;
mod extended;
mod failure;
pub mod frontend;
mod movable;
mod net;
mod out;
mod output;
mod portable;
pub mod read;
pub mod rows;
mod run;
pub mod scram;
mod seat;
pub mod startup;
mod statements;
mod stream;
#[cfg(feature = "testkit")]
pub mod testkit;

pub use cancel::CancelFlag;
pub use conn::{Config, Connection, DEFAULT_MAX_MESSAGE, Flow, IDLE_BUFFER, Transport};
pub use engine::{
    Block, Change, Field, Format, Named, Param, ParamIter, Params, Progress, Service, Session,
    StatementDesc, TxStatus,
};
pub use error::{ErrorObject, PgError, Severity, code};
pub use movable::{Resume, moved};
pub use net::{DEFAULT_MESSAGE_BUDGET, Server, Watch, fill, listen, watched};
pub use out::Out;
pub use output::Output;
pub use portable::{Malformed, Pending, Portable};
pub use rows::copy::{CopyStyle, CsvStyle};
pub use rows::{Batch, Column, Values};
pub use seat::Seats;
pub use stream::{Rest, Stream};
