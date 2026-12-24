//! A client's connection: whole while its session runs here, in two directions while it is passed on.

use std::io;

use pscale_wire::{Rest, Stream};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};

/// A client's connection.
pub trait Line: AsyncRead + Send + Unpin + Sized + 'static {
    /// The direction from the client, and the one to it, each used on its own.
    type From: AsyncRead + Send + Unpin + 'static;
    /// See [`From`](Self::From).
    type To: AsyncWrite + Send + Unpin + 'static;
    /// What makes the two one again.
    type Rest: Send + 'static;

    /// Sends `bytes` to the client.
    fn say(&mut self, bytes: &[u8]) -> impl Future<Output = io::Result<()>> + Send;
    /// Takes it apart.
    fn part(self) -> io::Result<(Self::From, Self::To, Self::Rest)>;
    /// Both directions, made anew for the runtime this is called on.
    fn renew(from: Self::From, to: Self::To) -> io::Result<(Self::From, Self::To)>;
    /// Makes it whole.
    fn join(from: Self::From, to: Self::To, rest: Self::Rest) -> io::Result<Self>;
}

/// A socket, whose client has a thread of its own while it is busy and its session runs here.
impl Line for Stream {
    type From = OwnedReadHalf;
    type To = OwnedWriteHalf;
    type Rest = Rest;

    fn say(&mut self, bytes: &[u8]) -> impl Future<Output = io::Result<()>> + Send {
        Stream::say(self, bytes)
    }

    fn part(self) -> io::Result<(OwnedReadHalf, OwnedWriteHalf, Rest)> {
        Stream::part(self)
    }

    fn renew(
        from: OwnedReadHalf,
        to: OwnedWriteHalf,
    ) -> io::Result<(OwnedReadHalf, OwnedWriteHalf)> {
        let whole = from.reunite(to).map_err(io::Error::other)?;
        Ok(TcpStream::from_std(whole.into_std()?)?.into_split())
    }

    fn join(from: OwnedReadHalf, to: OwnedWriteHalf, rest: Rest) -> io::Result<Self> {
        Stream::join(from, to, rest)
    }
}
