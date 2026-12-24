//! A client's connection over a pipe in memory.

use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};

use pscale_relay::Line;
use tokio::io::{AsyncRead, AsyncWriteExt, DuplexStream, ReadBuf, ReadHalf, WriteHalf, split};

pub struct Pipe(pub DuplexStream);

impl AsyncRead for Pipe {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_read(cx, buf)
    }
}

impl Line for Pipe {
    type From = ReadHalf<DuplexStream>;
    type To = WriteHalf<DuplexStream>;
    type Rest = ();

    async fn say(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.0.write_all(bytes).await
    }

    fn part(self) -> io::Result<(Self::From, Self::To, ())> {
        let (from, to) = split(self.0);
        Ok((from, to, ()))
    }

    fn renew(from: Self::From, to: Self::To) -> io::Result<(Self::From, Self::To)> {
        Ok((from, to))
    }

    fn join(from: Self::From, to: Self::To, (): ()) -> io::Result<Self> {
        Ok(Pipe(from.unsplit(to)))
    }
}
