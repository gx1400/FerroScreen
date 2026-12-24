// SPDX-License-Identifier: GPL-3.0-or-later
//! Bounds on the connections to the listener (FS-SR-11): how many are open
//! at once, and how long one may go with nothing read or written.

use std::future::Future as _;
use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use axum::serve::Listener;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::time::{Instant, Sleep};

/// A listener that accepts a connection only while one of `connections`
/// slots is free. Past that, new connections wait in the kernel's backlog
/// until one closes; the quiet limit makes sure one does.
#[derive(Debug)]
pub struct Bounded {
    listener: TcpListener,
    slots: Arc<Semaphore>,
    quiet: Duration,
}

impl Bounded {
    #[must_use]
    pub fn new(listener: TcpListener, connections: usize, quiet: Duration) -> Self {
        Self {
            listener,
            slots: Arc::new(Semaphore::new(connections)),
            quiet,
        }
    }
}

impl Listener for Bounded {
    type Io = Conn;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Conn, SocketAddr) {
        // The semaphore is never closed, so this always holds a slot.
        let slot = Arc::clone(&self.slots).acquire_owned().await.ok();
        let (io, addr) = Listener::accept(&mut self.listener).await;
        let deadline = Box::pin(tokio::time::sleep(self.quiet));
        let conn = Conn {
            io,
            quiet: self.quiet,
            deadline,
            _slot: slot,
        };
        (conn, addr)
    }

    fn local_addr(&self) -> io::Result<SocketAddr> {
        self.listener.local_addr()
    }
}

/// One accepted connection. It holds its slot until it closes, and fails
/// once nothing has been read or written for the quiet limit: an idle
/// keep-alive connection, a client that sends nothing, or a browser that
/// stopped reading.
#[derive(Debug)]
pub struct Conn {
    io: TcpStream,
    quiet: Duration,
    deadline: Pin<Box<Sleep>>,
    _slot: Option<OwnedSemaphorePermit>,
}

impl Conn {
    fn moved(&mut self) {
        let next = Instant::now() + self.quiet;
        self.deadline.as_mut().reset(next);
    }

    /// For an I/O call that is waiting: fails it once the quiet limit is up.
    fn waiting<T>(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<T>> {
        match self.deadline.as_mut().poll(cx) {
            Poll::Ready(()) => Poll::Ready(Err(io::ErrorKind::TimedOut.into())),
            Poll::Pending => Poll::Pending,
        }
    }
}

impl AsyncRead for Conn {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        let before = buf.filled().len();
        match Pin::new(&mut this.io).poll_read(cx, buf) {
            Poll::Pending => this.waiting(cx),
            Poll::Ready(done) => {
                if buf.filled().len() > before {
                    this.moved();
                }
                Poll::Ready(done)
            }
        }
    }
}

impl AsyncWrite for Conn {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        match Pin::new(&mut this.io).poll_write(cx, buf) {
            Poll::Pending => this.waiting(cx),
            Poll::Ready(done) => {
                if done.as_ref().is_ok_and(|n| *n > 0) {
                    this.moved();
                }
                Poll::Ready(done)
            }
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().io).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().io).poll_shutdown(cx)
    }
}
